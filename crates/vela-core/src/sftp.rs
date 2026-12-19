use std::{
    ffi::OsString,
    future::{Future, poll_fn},
    io,
    path::Component,
    path::Path,
    sync::Arc,
    sync::atomic::{AtomicBool, Ordering},
    task::Poll,
    time::{Duration, SystemTime},
};

#[cfg(feature = "desktop")]
use std::{path::PathBuf, process::Stdio};

use futures_lite::StreamExt;
#[cfg(any(feature = "desktop", test))]
use openssh_sftp_client::SftpOptions;
use openssh_sftp_client::{Sftp, error::SftpErrorKind, metadata::MetaData};
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::{AsyncSeekExt, AsyncWriteExt},
    task::JoinSet,
    time::timeout,
};
#[cfg(feature = "desktop")]
use tokio::{
    io::{self as tokio_io, AsyncRead, AsyncReadExt, AsyncWrite},
    process::Command,
};

#[cfg(feature = "desktop")]
use crate::ssh::{self, ConnectionSpec, Master, Process};
use crate::{Error, path::remote};

mod pipeline;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use pipeline::{read_staged, relay_file, write_file};

pub(crate) const CHUNK_SIZE: usize = 64 * 1024;
const BULK_CHUNK_SIZE: usize = 3 * CHUNK_SIZE;
pub(crate) const PIPELINE_THRESHOLD: u64 = 512 * 1024;
pub(crate) const METADATA_CONCURRENCY: usize = 64;
// Keep each batch bounded and collect results in input order.
pub(crate) async fn join_batch<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = futures
        .into_iter()
        .map(|future| (Box::pin(future), None))
        .collect();
    poll_fn(|cx| {
        let mut ready = true;
        for (future, result) in &mut pending {
            if result.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *result = Some(value),
                    Poll::Pending => ready = false,
                }
            }
        }
        if ready {
            Poll::Ready(
                pending
                    .iter_mut()
                    .map(|(_, result)| result.take().unwrap())
                    .collect(),
            )
        } else {
            Poll::Pending
        }
    })
    .await
}

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Debug)]
pub struct Entry {
    pub name: OsString,
    pub kind: EntryKind,
    pub symlink_target_kind: Option<EntryKind>,
    pub size: Option<u64>,
    pub mtime: Option<SystemTime>,
    pub mode: Option<u32>,
    /// Numeric owner and group from the attributes.
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Owner and group names, when a listing's `ls -l` style longname gave them.
    pub owner_name: Option<Arc<str>>,
    pub group_name: Option<Arc<str>>,
}

fn kind(meta: &MetaData) -> EntryKind {
    match meta.file_type() {
        Some(kind) if kind.is_file() => EntryKind::File,
        Some(kind) if kind.is_dir() => EntryKind::Directory,
        Some(kind) if kind.is_symlink() => EntryKind::Symlink,
        _ => EntryKind::Other,
    }
}

pub(crate) fn entry(name: OsString, meta: MetaData) -> Entry {
    Entry {
        name,
        kind: kind(&meta),
        symlink_target_kind: None,
        size: meta.len(),
        mtime: meta.modified().map(|time| time.as_system_time()),
        mode: meta.permissions().map(|mode| mode.as_raw().bits()),
        uid: meta.uid(),
        gid: meta.gid(),
        owner_name: None,
        group_name: None,
    }
}

/// The owner and group names in an OpenSSH-style READDIR longname, such as
/// `-rw-r--r--    1 alice    staff        123 Dec 18 10:00 notes.txt`.
/// Numeric fields (no name known on the server) and anything that does not
/// match the expected shape, including a size that disagrees with the
/// attributes, give None so the caller falls back to the numeric ids.
pub(crate) fn longname_owner(longname: &[u8], size: Option<u64>) -> Option<(&str, &str)> {
    let text = std::str::from_utf8(longname).ok()?;
    let mut fields = text.split_ascii_whitespace();
    let mode = fields.next()?;
    let links = fields.next()?;
    let owner = fields.next()?;
    let group = fields.next()?;
    let length = fields.next()?;
    let mode = mode.as_bytes();
    let mode_ok = mode.len() >= 10
        && b"-dlcbps".contains(&mode[0])
        && mode[1..10].iter().all(|byte| b"rwxsStTlL-".contains(byte));
    let numeric =
        |field: &str| !field.is_empty() && field.bytes().all(|byte| byte.is_ascii_digit());
    if !mode_ok || !numeric(links) || !numeric(length) {
        return None;
    }
    if size.is_some_and(|size| length.parse::<u64>().ok() != Some(size)) {
        return None;
    }
    let name = |field: &str| !numeric(field) && !field.bytes().any(|byte| byte.is_ascii_control());
    (name(owner) && name(group)).then_some((owner, group))
}

/// Shares one allocation per distinct name across a listing.
#[derive(Default)]
struct Names(Vec<Arc<str>>);

impl Names {
    fn get(&mut self, name: &str) -> Arc<str> {
        if let Some(shared) = self.0.iter().find(|shared| &***shared == name) {
            return shared.clone();
        }
        let shared: Arc<str> = Arc::from(name);
        // Bounded, so a listing with many owners does not scan forever.
        if self.0.len() < 64 {
            self.0.push(shared.clone());
        }
        shared
    }
}

impl Entry {
    pub fn is_directory(&self) -> bool {
        self.kind == EntryKind::Directory || self.symlink_target_kind == Some(EntryKind::Directory)
    }
}

/// Size of the pipes to the `ssh` child. The default 64 KiB makes `ssh` and
/// this process wait for each other every few packets; 1 MiB (the usual
/// unprivileged maximum) lets them run apart. Measured at 15-45 % more
/// throughput on loopback.
#[cfg(target_os = "linux")]
#[cfg(feature = "desktop")]
const PIPE_SIZE: libc::c_int = 1024 * 1024;

#[cfg(target_os = "linux")]
#[cfg(feature = "desktop")]
fn enlarge_pipe(pipe: &impl std::os::fd::AsRawFd) {
    // SAFETY: `pipe` owns a valid descriptor for the duration of the call. A
    // refusal only leaves the pipe at its default size.
    unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE_SIZE) };
}

/// Opens the session's only connection: `ssh.exe -s sftp`, whose prompts
/// (host key, password, passphrase) reach the user through askpass. The
/// readiness budget pauses while a prompt waits for an answer.
#[cfg(windows)]
#[cfg(feature = "desktop")]
pub(crate) async fn open(master: &mut Master) -> Result<(Sftp, Process), Error> {
    let log_kex = crate::kex::log_verbose_supported().await;
    let mut mode = vec!["-s"];
    if log_kex {
        mode.extend(["-o", crate::kex::LOG_VERBOSE]);
    }
    let mut command = ssh::command(&master.spec, &master.control_dir, &mode, &["sftp"]);
    master.askpass.configure(&mut command)?;
    let mut process = Process::spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
    let stdin = process.child.stdin.take().expect("piped stdin");
    let stdout = process.child.stdout.take().expect("piped stdout");
    let timer = master.askpass.readiness_timer(master.readiness_timeout);
    let opened = tokio::select! {
        result = Sftp::new(
            stdin,
            stdout,
            SftpOptions::default().flush_interval(Duration::ZERO),
        ) => result.map_err(|err| err.to_string()),
        _ = timer => Err("Timed out starting the SFTP subsystem".into()),
    };
    let err = match opened {
        Ok(sftp) => {
            // This `ssh.exe` negotiated the connection, and its report
            // preceded authentication. Terminals open their own connections,
            // so the session's report describes file transfers.
            if log_kex {
                master.kex = process.kex().await;
            }
            return Ok((sftp, process));
        }
        Err(err) => err,
    };
    // A failed login ends ssh.exe. Report it like a failed master on Unix.
    let exited = timeout(CLOSE_TIMEOUT, process.child.wait()).await;
    if let Ok(Ok(status)) = exited
        && !status.success()
    {
        return Err(Error::ssh(status, process.stderr().await));
    }
    process.stop().await?;
    let stderr = process.stderr().await;
    Err(Error::Sftp(format!("{err}\n{stderr}")))
}

#[cfg(unix)]
#[cfg(feature = "desktop")]
pub(crate) async fn open(master: &mut Master) -> Result<(Sftp, Process), Error> {
    let mut process = Process::spawn(
        ssh::command(
            &master.spec,
            &master.control_dir,
            &["-o", "ControlMaster=no", "-o", "BatchMode=yes", "-s"],
            &["sftp"],
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped()),
    )?;
    let stdin = process.child.stdin.take().expect("piped stdin");
    let stdout = process.child.stdout.take().expect("piped stdout");
    #[cfg(target_os = "linux")]
    {
        enlarge_pipe(&stdin);
        enlarge_pipe(&stdout);
    }
    let err = match timeout(
        ssh::CONNECT_TIMEOUT,
        // Flush lone requests promptly and allow concurrent requests to share
        // the outgoing buffer.
        Sftp::new(
            stdin,
            stdout,
            SftpOptions::default().flush_interval(Duration::ZERO),
        ),
    )
    .await
    {
        Ok(Ok(sftp)) => return Ok((sftp, process)),
        Ok(Err(err)) => err.to_string(),
        Err(_) => "Timed out starting the SFTP subsystem".into(),
    };
    process.stop().await?;
    let stderr = process.stderr().await;
    Err(Error::Sftp(format!("{err}\n{stderr}")))
}

#[cfg(feature = "desktop")]
pub(crate) async fn close(sftp: Option<Sftp>, mut process: Process) -> io::Result<()> {
    close_stream(sftp).await;
    process.stop().await?;
    Ok(())
}

pub(crate) async fn close_stream(sftp: Option<Sftp>) {
    if let Some(sftp) = sftp {
        let _ = timeout(CLOSE_TIMEOUT, sftp.close()).await;
    }
}

fn listing_error(error: openssh_sftp_client::Error) -> Error {
    match error {
        openssh_sftp_client::Error::SftpError(SftpErrorKind::Failure, message)
            if !message.get().0.is_empty() =>
        {
            Error::Sftp(message.get().0.to_owned())
        }
        other => other.into(),
    }
}

pub(crate) async fn read_dir(sftp: &Sftp, path: &Path) -> Result<Vec<Entry>, Error> {
    read_dir_with(sftp, path, |_| Ok(())).await
}

pub(crate) async fn read_dir_with(
    sftp: &Sftp,
    path: &Path,
    mut visit: impl FnMut(&Entry) -> Result<(), Error>,
) -> Result<Vec<Entry>, Error> {
    let mut fs = sftp.fs();
    let dir = match fs.open_dir(remote(path)).await {
        Ok(dir) => dir,
        Err(error) => {
            if ambiguous_path_error(&error)
                && fs
                    .metadata(remote(path))
                    .await
                    .is_ok_and(|info| info.file_type().is_some_and(|kind| !kind.is_dir()))
            {
                return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
            }
            return Err(listing_error(error));
        }
    };
    let mut reader = std::pin::pin!(dir.read_dir());
    let mut entries = Vec::new();
    let mut names = Names::default();
    while let Some(item) = reader.next().await {
        let item = item.map_err(listing_error)?;
        let name = item.filename();
        if name != Path::new(".") && name != Path::new("..") {
            if !matches!(name.components().next(), Some(Component::Normal(_)))
                || name.file_name() != Some(name.as_os_str())
            {
                return Err(Error::Sftp("Invalid filename in the remote listing".into()));
            }
            let mut entry = entry(name.as_os_str().to_owned(), item.metadata());
            if let Some((owner, group)) = longname_owner(item.longname(), entry.size) {
                entry.owner_name = Some(names.get(owner));
                entry.group_name = Some(names.get(group));
            }
            visit(&entry)?;
            entries.push(entry);
        }
    }
    Ok(entries)
}

fn ambiguous_path_error(error: &openssh_sftp_client::Error) -> bool {
    matches!(
        error,
        openssh_sftp_client::Error::SftpError(
            SftpErrorKind::Failure | SftpErrorKind::NoSuchFile,
            _,
        )
    )
}

pub(crate) async fn remove_dir(sftp: &Sftp, path: &Path) -> Result<(), Error> {
    let mut fs = sftp.fs();
    let Err(error) = fs.remove_dir(remote(path)).await else {
        return Ok(());
    };
    // SFTP v3 has no DirectoryNotEmpty status. Check the failed RMDIR's
    // target without sending any unlink requests.
    if ambiguous_path_error(&error) {
        if let Ok(dir) = fs.open_dir(remote(path)).await {
            let mut entries = std::pin::pin!(dir.read_dir());
            while let Some(Ok(entry)) = entries.next().await {
                if !matches!(entry.filename().to_str(), Some("." | "..")) {
                    return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty).into());
                }
            }
        } else if fs
            .symlink_metadata(remote(path))
            .await
            .is_ok_and(|info| info.file_type().is_some_and(|kind| !kind.is_dir()))
        {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
    }
    Err(error.into())
}

#[cfg(feature = "desktop")]
pub(crate) async fn rename_exclusive(
    sftp: &Sftp,
    spec: &ConnectionSpec,
    control_dir: &Path,
    from: PathBuf,
    to: PathBuf,
    #[cfg(windows)] channels: &crate::askpass::Channels,
) -> Result<(), Error> {
    crate::transfer::ensure_remote_free(sftp, &to).await?;
    // The library picks the overwriting POSIX extension whenever advertised.
    // Open a channel that negotiates plain SFTP v3 for this operation only.
    let result = if sftp.support_posix_rename() {
        rename_v3(
            spec,
            control_dir,
            &from,
            &to,
            #[cfg(windows)]
            channels,
        )
        .await
    } else {
        sftp.fs()
            .rename(remote(&from), remote(&to))
            .await
            .map_err(Error::from)
    };
    if matches!(result, Err(Error::Sftp(_)))
        && matches!(
            crate::transfer::remote_existing(sftp, &to).await,
            Ok(Some(_))
        )
    {
        // A competing writer can claim the destination between LSTAT and RENAME.
        return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
    }
    result
}

#[cfg(feature = "desktop")]
async fn rename_v3(
    spec: &ConnectionSpec,
    control_dir: &Path,
    from: &Path,
    to: &Path,
    #[cfg(windows)] channels: &crate::askpass::Channels,
) -> Result<(), Error> {
    let mut command = Command::new(ssh::ssh_program());
    command
        .arg("-s")
        .args(spec.exec_command(control_dir, "sftp"))
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    for key in crate::ssh::ASKPASS_ENV {
        command.env_remove(key);
    }
    #[cfg(unix)]
    command.env_remove("SSH_AUTH_SOCK");
    #[cfg(windows)]
    {
        command.creation_flags(crate::platform::CREATE_NO_WINDOW);
        command.envs(channels.env_cached_only()?);
    }
    let mut process = Process::spawn(&mut command)?;
    let stdin = process.child.stdin.take().expect("piped stdin");
    let stdout = process.child.stdout.take().expect("piped stdout");
    let (reader, mut writer) = tokio_io::simplex(4096);
    let relay = async {
        relay_without_extensions(stdout, &mut writer).await?;
        writer.shutdown().await
    };
    let rename = async {
        let client = Sftp::new(stdin, reader, SftpOptions::default()).await?;
        let result = client.fs().rename(remote(from), remote(to)).await;
        drop(client);
        result.map_err(Error::from)
    };
    timeout(ssh::CONNECT_TIMEOUT, async {
        tokio::pin!(rename);
        tokio::select! {
            biased;
            result = &mut rename => result,
            result = relay => {
                result?;
                rename.await
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SFTP rename timed out"))?
}

#[cfg(feature = "desktop")]
async fn relay_without_extensions(
    mut server: impl AsyncRead + Unpin,
    mut client: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    const VERSION: u8 = 2;
    let packet_len = server.read_u32().await? as usize;
    if !(5..=4096).contains(&packet_len) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut version = [0; 5];
    server.read_exact(&mut version).await?;
    if version[0] != VERSION {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut extensions = [0; 4091];
    server.read_exact(&mut extensions[..packet_len - 5]).await?;
    client.write_u32(5).await?;
    client.write_all(&version).await?;
    tokio_io::copy(&mut server, &mut client).await?;
    Ok(())
}

pub(crate) async fn list_dir(sftp: &Sftp, path: &Path) -> Result<Vec<Entry>, Error> {
    let mut entries = read_dir(sftp, path).await?;
    // READDIR supplies link metadata. Follow just the links to determine whether
    // they can be expanded, keeping broken or inaccessible links in the result.
    let mut requests = JoinSet::new();
    for index in 0..entries.len() {
        let entry = &entries[index];
        if entry.kind != EntryKind::Symlink {
            continue;
        }
        if requests.len() == METADATA_CONCURRENCY {
            read_link_result(&mut requests, &mut entries).await?;
        }
        let remote = self::remote(&path.join(&entries[index].name)).into_owned();
        let mut fs = sftp.fs();
        requests.spawn(async move {
            (
                index,
                fs.metadata(remote).await.ok().map(|meta| kind(&meta)),
            )
        });
    }
    while !requests.is_empty() {
        read_link_result(&mut requests, &mut entries).await?;
    }
    Ok(entries)
}

async fn read_link_result(
    requests: &mut JoinSet<(usize, Option<EntryKind>)>,
    entries: &mut [Entry],
) -> Result<(), Error> {
    if let Some(result) = requests.join_next().await {
        let (index, kind) = result.map_err(io::Error::other)?;
        entries[index].symlink_target_kind = kind;
    }
    Ok(())
}

pub(crate) async fn stat(sftp: &Sftp, path: &Path) -> Result<Entry, Error> {
    let mut fs = sftp.fs();
    let mut entry = entry(
        path.file_name().unwrap_or(path.as_os_str()).to_owned(),
        fs.symlink_metadata(remote(path)).await?,
    );
    if entry.kind == EntryKind::Symlink {
        entry.symlink_target_kind = fs.metadata(remote(path)).await.ok().map(|meta| kind(&meta));
    }
    Ok(entry)
}

pub(crate) async fn mkdir(sftp: &Sftp, path: &Path) -> Result<(), Error> {
    let mut fs = sftp.fs();
    let Err(error) = fs.create_dir(remote(path)).await else {
        return Ok(());
    };
    if ambiguous_path_error(&error) && fs.symlink_metadata(remote(path)).await.is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
    }
    Err(error.into())
}

pub(crate) async fn create_file(sftp: &Sftp, path: &Path) -> Result<(), Error> {
    match sftp
        .options()
        .write(true)
        .create_new(true)
        .open(remote(path))
        .await
    {
        Ok(file) => Ok(file.close().await?),
        Err(error) => {
            // SFTP v3 reports EEXIST as a generic Failure. LSTAT also detects
            // occupied names that are dangling symlinks.
            if matches!(
                error,
                openssh_sftp_client::Error::SftpError(SftpErrorKind::Failure, _)
            ) && sftp.fs().symlink_metadata(remote(path)).await.is_ok()
            {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
            }
            Err(error.into())
        }
    }
}

pub(crate) async fn chmod(sftp: &Sftp, path: &Path, mode: u32) -> Result<(), Error> {
    use openssh_sftp_client::metadata::Permissions;

    let mut fs = sftp.fs();
    fs.set_permissions(remote(path), Permissions::from((mode & 0o7777) as u16))
        .await?;
    Ok(())
}

/// Lee hasta `max_bytes`, sin cargar el archivo completo en memoria. El segundo
/// valor indica que quedaban más bytes después del límite.
async fn is_dir(sftp: &Sftp, path: &Path) -> bool {
    sftp.fs()
        .metadata(remote(path))
        .await
        .is_ok_and(|info| info.file_type().is_some_and(|kind| kind.is_dir()))
}

pub(crate) async fn read_bytes_limited(
    sftp: &Sftp,
    path: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, bool), Error> {
    if is_dir(sftp, path).await {
        return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
    }
    let source = sftp.open(remote(path)).await?;
    let mut source = source;
    let mut result = Vec::new();
    let mut buffer = Default::default();
    loop {
        let remaining = max_bytes.saturating_sub(result.len() as u64);
        if remaining == 0 {
            // Comprobar si queda algo para informar de truncamiento sin acumularlo.
            let probe = source.read(1, buffer).await?;
            let truncated = probe.is_some();
            let _ = source.close().await;
            return Ok((result, truncated));
        }
        let wanted = remaining.min(CHUNK_SIZE as u64) as u32;
        let Some(chunk) = source.read(wanted, buffer).await? else {
            let _ = source.close().await;
            return Ok((result, false));
        };
        result.extend_from_slice(&chunk);
        buffer = chunk;
        buffer.clear();
    }
}

/// Escribe todos los bytes y cierra el handle antes de devolver el control.
pub(crate) async fn write_bytes(sftp: &Sftp, path: &Path, bytes: Vec<u8>) -> Result<(), Error> {
    let opened = sftp
        .options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(remote(path))
        .await;
    let mut destination = match opened {
        Err(error) if ambiguous_path_error(&error) && is_dir(sftp, path).await => {
            return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
        }
        other => other?,
    };
    let result = destination.write_all(&bytes).await;
    let closed = destination.close().await;
    result?;
    closed?;
    Ok(())
}

pub(crate) fn check_cancel(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

pub(crate) async fn download(
    sftp: &Sftp,
    remote: &Path,
    local: &Path,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let source = sftp.open(self::remote(remote)).await?;
    check_cancel(cancel)?;
    let mut destination = fs::File::create(local).await?;
    let result = read_file(source, &mut destination, progress, cancel, None, None).await;
    drop(destination);
    if result.is_err() {
        fs::remove_file(local).await?;
    }
    result
}

pub(crate) async fn upload(
    sftp: &Sftp,
    local: &Path,
    remote: &Path,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let mut source = fs::File::open(local).await?;
    check_cancel(cancel)?;
    let mut destination = sftp
        .options()
        .write(true)
        .create(true)
        .truncate(true)
        .open(self::remote(remote))
        .await?;
    let result = write_file(&mut source, &mut destination, progress, cancel).await;
    let closed = destination.close().await;
    result?;
    Ok(closed?)
}

pub(crate) async fn read_file(
    mut source: openssh_sftp_client::file::File,
    destination: &mut fs::File,
    progress: &(dyn Fn(u64) + Send + Sync),
    cancel: &AtomicBool,
    budget: Option<(u64, u64)>,
    mut hash: Option<&mut Sha256>,
) -> Result<(), Error> {
    check_cancel(cancel)?;
    let mut done = 0u64;
    let mut spare = Default::default();
    let mut offset = source.offset();
    let mut chunk = source.read(CHUNK_SIZE as u32, Default::default()).await?;
    while let Some(mut current) = chunk {
        if current.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "SFTP server returned an empty data packet",
            )
            .into());
        }
        // SFTP servers may return a short read before EOF. The client
        // advances by the request length, so resume at the last received byte.
        offset = offset.saturating_add(current.len() as u64);
        if source.offset() != offset {
            source.seek(io::SeekFrom::Start(offset)).await?;
        }
        let prefetch = current.len() >= CHUNK_SIZE
            && !cancel.load(Ordering::Relaxed)
            && budget.is_none_or(|(start, limit)| {
                start
                    .saturating_add(done)
                    .saturating_add(current.len() as u64)
                    <= limit
            });
        let write = async {
            let allowed = budget.map_or(current.len(), |(start, limit)| {
                limit
                    .saturating_sub(start.saturating_add(done))
                    .min(current.len() as u64) as usize
            });
            if allowed != 0 {
                let bytes = &current[..allowed];
                destination.write_all(bytes).await?;
                if let Some(hash) = hash.as_deref_mut() {
                    hash.update(bytes);
                }
                done = done.saturating_add(allowed as u64);
                progress(done);
            }
            if let Some((start, limit)) = budget
                && allowed != current.len()
            {
                crate::transfer::check_size(
                    start
                        .saturating_add(done)
                        .saturating_add((current.len() - allowed) as u64),
                    limit,
                )?;
            }
            Ok::<_, Error>(())
        };
        if !prefetch {
            write.await?;
            check_cancel(cancel)?;
            current.clear();
            chunk = source.read(CHUNK_SIZE as u32, current).await?;
        } else {
            let (written, next) = tokio::join!(write, source.read(BULK_CHUNK_SIZE as u32, spare));
            written?;
            check_cancel(cancel)?;
            chunk = next?;
            current.clear();
            spare = current;
        }
    }
    destination.flush().await?;
    source.close().await?;
    check_cancel(cancel)
}
