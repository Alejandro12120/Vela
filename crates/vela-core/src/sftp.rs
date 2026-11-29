use std::{
    ffi::OsString,
    future::{Future, poll_fn},
    io,
    path::Component,
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    task::Poll,
    time::{Duration, SystemTime},
};

use futures_lite::StreamExt;
use openssh_sftp_client::{Sftp, SftpOptions, error::SftpErrorKind, metadata::MetaData};
use sha2::{Digest, Sha256};
use tokio::{
    fs,
    io::{AsyncSeekExt, AsyncWriteExt},
    task::JoinSet,
    time::timeout,
};

use crate::{
    Error,
    path::remote,
    ssh::{self, Master, Process},
};

mod pipeline;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use pipeline::{read_staged, relay_file, write_file};

pub(crate) const CHUNK_SIZE: usize = 64 * 1024;
const BULK_CHUNK_SIZE: usize = 3 * CHUNK_SIZE;
pub(crate) const PIPELINE_THRESHOLD: u64 = 512 * 1024;
pub(crate) const METADATA_CONCURRENCY: usize = 32;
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
const PIPE_SIZE: libc::c_int = 1024 * 1024;

#[cfg(target_os = "linux")]
fn enlarge_pipe(pipe: &impl std::os::fd::AsRawFd) {
    // SAFETY: `pipe` owns a valid descriptor for the duration of the call. A
    // refusal only leaves the pipe at its default size.
    unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE_SIZE) };
}

/// Opens the session's only connection: `ssh.exe -s sftp`, whose prompts
/// (host key, password, passphrase) reach the user through askpass. The
/// readiness budget pauses while a prompt waits for an answer.
#[cfg(windows)]
pub(crate) async fn open(master: &Master) -> Result<(Sftp, Process), Error> {
    let mut command = ssh::command(&master.spec, &master.control_dir, &["-s"], &["sftp"]);
    master.askpass.configure(&mut command)?;
    let mut process = Process::spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()))?;
    let stdin = process.child.stdin.take().expect("piped stdin");
    let stdout = process.child.stdout.take().expect("piped stdout");
    let timer = master.askpass.readiness_timer(master.readiness_timeout);
    let err = tokio::select! {
        result = Sftp::new(
            stdin,
            stdout,
            SftpOptions::default().flush_interval(Duration::ZERO),
        ) => match result {
            Ok(sftp) => return Ok((sftp, process)),
            Err(err) => err.to_string(),
        },
        _ = timer => "Timed out starting the SFTP subsystem".into(),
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
pub(crate) async fn open(master: &Master) -> Result<(Sftp, Process), Error> {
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

pub(crate) async fn close(sftp: Option<Sftp>, mut process: Process) -> io::Result<()> {
    if let Some(sftp) = sftp {
        let _ = timeout(CLOSE_TIMEOUT, sftp.close()).await;
    }
    process.stop().await?;
    Ok(())
}

fn listing_error(error: openssh_sftp_client::Error) -> Error {
    match error {
        openssh_sftp_client::Error::SftpError(_, message) if !message.get().0.is_empty() => {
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
    let dir = sftp
        .fs()
        .open_dir(remote(path))
        .await
        .map_err(listing_error)?;
    let mut reader = std::pin::pin!(dir.read_dir());
    let mut entries = Vec::new();
    while let Some(item) = reader.next().await {
        let item = item.map_err(listing_error)?;
        let name = item.filename();
        if name != Path::new(".") && name != Path::new("..") {
            if !matches!(name.components().next(), Some(Component::Normal(_)))
                || name.file_name() != Some(name.as_os_str())
            {
                return Err(Error::Sftp("Invalid filename in the remote listing".into()));
            }
            let entry = entry(name.as_os_str().to_owned(), item.metadata());
            visit(&entry)?;
            entries.push(entry);
        }
    }
    Ok(entries)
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
