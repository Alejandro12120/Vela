//! File permission, link and process helpers with one Unix and one Windows
//! implementation. Unix keeps POSIX modes and `O_NOFOLLOW`; Windows relies on
//! the per-user profile ACLs and opens reparse points instead of following them.

use std::{
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io,
    path::Path,
};

#[cfg(all(feature = "desktop", windows))]
use std::path::PathBuf;

/// `CREATE_NO_WINDOW`: a console child starts without flashing a console window.
#[cfg(all(feature = "desktop", windows))]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A directory builder whose directories only the owner can enter on Unix.
#[cfg(unix)]
pub fn private_dir_builder() -> DirBuilder {
    let mut builder = DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
}

/// A directory builder. New folders inherit the profile's per-user ACL.
#[cfg(windows)]
pub fn private_dir_builder() -> DirBuilder {
    DirBuilder::new()
}

/// Creation mode for a new file on Unix. Windows inherits the parent's ACL.
pub fn create_mode(options: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, mode);
    #[cfg(windows)]
    let _ = mode;
    options
}

/// Opens a symbolic link itself instead of its target. Unix fails with
/// `ELOOP`; Windows opens the reparse point, which then isn't a regular file.
pub fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, libc::O_NOFOLLOW);
    #[cfg(windows)]
    {
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(options, FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}

/// Applies POSIX permission bits on Unix. Windows has no equivalent mode.
pub fn set_mode(path: impl AsRef<Path>, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = (path.as_ref(), mode);
        Ok(())
    }
}

/// Applies POSIX permission bits to an open file on Unix.
pub fn set_file_mode(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode))
    }
    #[cfg(windows)]
    {
        let _ = (file, mode);
        Ok(())
    }
}

/// The POSIX permission and type bits, or None where the platform has none.
pub fn mode(metadata: &Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        Some(std::os::unix::fs::MetadataExt::mode(metadata))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        None
    }
}

/// The numeric owner and group, or None where the platform has none.
pub fn owner(metadata: &Metadata) -> (Option<u32>, Option<u32>) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (Some(metadata.uid()), Some(metadata.gid()))
    }
    #[cfg(windows)]
    {
        let _ = metadata;
        (None, None)
    }
}

/// Creates `link` pointing at `target`. Windows needs to know whether the
/// target is a folder, and may refuse without Developer Mode or elevation.
pub fn symlink(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        let resolved = link
            .parent()
            .map_or_else(|| target.to_owned(), |parent| parent.join(target));
        if fs::metadata(resolved).is_ok_and(|metadata| metadata.is_dir()) {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
}

/// A tool shipped with Windows under `System32`, such as `OpenSSH\ssh.exe`.
/// The absolute path keeps a Git for Windows or MSYS2 copy earlier in `PATH`
/// from replacing it. Without `SystemRoot`, the bare file name uses `PATH`.
#[cfg(all(feature = "desktop", windows))]
pub fn system_tool(relative: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| Path::new(&root).join("System32").join(relative))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| {
            PathBuf::from(
                Path::new(relative)
                    .file_name()
                    .expect("tool names have a file name"),
            )
        })
}

/// Keeps a console child from opening its own window.
#[cfg(feature = "desktop")]
pub fn hide_console(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, CREATE_NO_WINDOW);
    command
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "desktop")]
    fn system_tools_prefer_system32() {
        let ssh = system_tool(r"OpenSSH\ssh.exe");
        if let Some(root) = std::env::var_os("SystemRoot")
            && Path::new(&root).join(r"System32\OpenSSH\ssh.exe").is_file()
        {
            assert!(ssh.is_absolute());
            assert!(ssh.ends_with(r"System32\OpenSSH\ssh.exe"));
        } else {
            assert_eq!(ssh, Path::new("ssh.exe"));
        }
        assert_eq!(
            system_tool(r"Missing\vela-test.exe"),
            Path::new("vela-test.exe")
        );
    }

    #[test]
    fn no_follow_opens_a_file_link_as_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, "x").unwrap();
        let link = dir.path().join("link.txt");
        if symlink(Path::new("target.txt"), &link).is_err() {
            // Creating links needs Developer Mode or elevation.
            return;
        }
        let file = no_follow(OpenOptions::new().read(true))
            .open(&link)
            .unwrap();
        assert!(!file.metadata().unwrap().is_file());
        let file = no_follow(OpenOptions::new().read(true))
            .open(&target)
            .unwrap();
        assert!(file.metadata().unwrap().is_file());
    }
}
