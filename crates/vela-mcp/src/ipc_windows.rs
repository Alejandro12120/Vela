//! Same-user local named pipes. Both peers authenticate the other's process SID.
use super::*;
use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, RawHandle},
    ptr,
};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree},
    Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    },
    Security::{
        EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
    System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

// Aligned storage keeps TOKEN_USER and the SID it points into alive together.
struct User(Vec<usize>);
impl User {
    fn of_process(process: HANDLE) -> io::Result<Self> {
        unsafe {
            let mut token = ptr::null_mut();
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = Handle(token);
            let mut size = 0;
            GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut size);
            if size == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut bytes = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
            if GetTokenInformation(
                token.0,
                TokenUser,
                bytes.as_mut_ptr().cast(),
                size,
                &mut size,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(bytes))
        }
    }
    fn current() -> io::Result<Self> {
        Self::of_process(unsafe { GetCurrentProcess() })
    }
    fn sid(&self) -> *mut c_void {
        unsafe { (*(self.0.as_ptr().cast::<TOKEN_USER>())).User.Sid }
    }
    fn text(&self) -> io::Result<String> {
        unsafe {
            let mut text = ptr::null_mut();
            if ConvertSidToStringSidW(self.sid(), &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let _text = Local(text.cast());
            let mut len = 0;
            while *text.add(len) != 0 {
                len += 1;
            }
            Ok(String::from_utf16_lossy(std::slice::from_raw_parts(
                text, len,
            )))
        }
    }
}

pub(super) fn default_path() -> io::Result<PathBuf> {
    Ok(PathBuf::from(format!(
        r"\\.\pipe\vela-mcp-{}",
        User::current()?.text()?
    )))
}
pub(super) fn validate(path: &Path) -> io::Result<()> {
    let value = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let name = value
        .strip_prefix(r"\\.\pipe\")
        .ok_or(io::ErrorKind::InvalidInput)?;
    if name.is_empty() || name.contains(['\0', '\\', '/']) || name.contains("..") {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(())
}

fn verify_process(handle: RawHandle, server_peer: bool) -> io::Result<()> {
    let mut pid = 0;
    unsafe {
        let ok = if server_peer {
            GetNamedPipeServerProcessId(handle.cast(), &mut pid)
        } else {
            GetNamedPipeClientProcessId(handle.cast(), &mut pid)
        };
        if ok == 0 || pid == 0 {
            return Err(permission_denied("Cannot identify the MCP peer."));
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(permission_denied("Cannot inspect the MCP peer."));
        }
        let process = Handle(process);
        let peer = User::of_process(process.0)?;
        if EqualSid(peer.sid(), User::current()?.sid()) == 0 {
            return Err(permission_denied("The MCP peer belongs to another user."));
        }
    }
    Ok(())
}

fn listener(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    validate(path)?;
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", User::current()?.text()?)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut descriptor = ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _descriptor = Local(descriptor);
        let mut attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(
                path,
                (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
            )
            .map_err(|error| {
                if first && error.raw_os_error() == Some(5) {
                    in_use()
                } else {
                    error
                }
            })
    }
}

pub(super) struct Listener {
    path: PathBuf,
    pipe: NamedPipeServer,
}
impl Listener {
    pub(super) fn bind(path: PathBuf) -> io::Result<Self> {
        let pipe = listener(&path, true)?;
        Ok(Self { path, pipe })
    }
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    pub(super) async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        loop {
            self.pipe.connect().await?;
            // Never leave a gap with no listening instance.
            let replacement = listener(&self.path, false)?;
            let connected = std::mem::replace(&mut self.pipe, replacement);
            if verify_process(connected.as_raw_handle(), false).is_ok() {
                return Ok(connected);
            }
        }
    }
}

pub(super) async fn connect(path: &Path) -> io::Result<NamedPipeClient> {
    validate(path)?;
    let pipe = timeout(IO_TIMEOUT, async {
        loop {
            // SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION: no impersonation.
            match ClientOptions::new()
                .security_qos_flags(0x0010_0000 | 0x0001_0000)
                .open(path)
            {
                Ok(pipe) => return Ok(pipe),
                Err(error) if error.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(10)).await
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await??;
    verify_process(pipe.as_raw_handle(), true)
        .map_err(|_| permission_denied("Cannot verify the MCP server user."))?;
    Ok(pipe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_instance_is_exclusive_and_drop_removes_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let path = test_socket_path(dir.path());
        let server = IpcServer::bind(path.clone()).await.unwrap();
        assert_eq!(
            IpcServer::bind(path.clone()).await.err().unwrap().kind(),
            io::ErrorKind::AddrInUse
        );
        drop(server);
        let error = ClientOptions::new().open(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(
            IpcClient::connect(
                Path::new(r"\\remote\pipe\bad"),
                &ClientInfo {
                    name: "test".into(),
                    version: "1".into()
                }
            )
            .await
            .err()
            .unwrap()
            .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn endpoint_validation_and_current_sid() {
        assert!(verify_process(ptr::null_mut(), false).is_err());
        assert!(verify_process(ptr::null_mut(), true).is_err());
        assert!(
            default_path()
                .unwrap()
                .to_string_lossy()
                .starts_with(r"\\.\pipe\vela-mcp-S-1-")
        );
        for bad in [
            r"\\host\pipe\foo",
            r"C:\tmp\mcp.sock",
            r"\\.\pipe\",
            r"\\.\pipe\a/b",
            r"\\.\pipe\..",
            r"\\.\pipe\a\b",
        ] {
            assert!(validate(Path::new(bad)).is_err(), "{bad}");
        }
    }
}
