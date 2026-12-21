//! Where a pane's files live: this computer or a server connection. GPUI's
//! `pane::Source` with its listing and file operations. Jobs run on worker
//! threads, so local filesystem calls run in place instead of on an
//! executor.

use std::{
    borrow::Cow,
    io,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use vela_core::{Error, Session, local};

use super::{
    rename,
    tree::{self, Child, Listing},
};
use crate::dev;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Local,
    Remote,
}

#[derive(Clone)]
pub enum Source {
    Local,
    Remote(Session),
}

impl Source {
    pub fn side(&self) -> Side {
        match self {
            Self::Local => Side::Local,
            Self::Remote(_) => Side::Remote,
        }
    }

    pub fn session(&self) -> Option<&Session> {
        match self {
            Self::Local => None,
            Self::Remote(session) => Some(session),
        }
    }

    /// Whether both sources reach the same files: this computer, or the same
    /// server connection, whichever pane or view shows it.
    pub fn same_filesystem(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::Remote(a), Self::Remote(b)) => a.same_connection(b),
            _ => false,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Remote(_) => "Remote",
        }
    }

    /// A path as text for the path bar. Remote paths stay POSIX on Windows.
    pub fn path_text<'a>(&self, path: &'a Path) -> Cow<'a, str> {
        match self {
            Self::Local => path.to_string_lossy(),
            Self::Remote(_) => vela_core::path::remote_text(path),
        }
    }

    pub fn with_file_name(&self, path: &Path, name: impl AsRef<std::ffi::OsStr>) -> PathBuf {
        match self {
            Self::Local => path.with_file_name(name),
            Self::Remote(_) => vela_core::path::with_file_name_remote(path, name),
        }
    }

    pub fn join(&self, base: &Path, name: impl AsRef<Path>) -> PathBuf {
        match self {
            Self::Local => base.join(name),
            Self::Remote(_) => vela_core::path::join_remote(base, name),
        }
    }

    pub async fn resolve_parent_components(&self, path: PathBuf) -> Result<PathBuf, String> {
        if !path
            .components()
            .any(|component| component == Component::ParentDir)
        {
            return Ok(path);
        }
        // The filesystem decides how ".." traverses a symlink and whether the
        // preceding component exists.
        match self {
            Self::Local => path.canonicalize().map_err(|error| error.to_string()),
            Self::Remote(session) => session
                .realpath(path)
                .await
                .map_err(|error| error.to_string()),
        }
    }

    pub async fn list(&self, path: &Path) -> Result<Vec<Child>, String> {
        let start = Instant::now();
        let result = match self {
            Self::Local => local::list_dir(path)
                .map(|entries| tree::prepare(path, entries))
                .map_err(|error| error.to_string()),
            Self::Remote(session) => {
                let delay = dev::remote_delay();
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                match session.list_dir(path.to_owned()).await {
                    Ok(entries) => Ok(tree::prepare_remote(path, entries)),
                    Err(error) if error.io_kind() == Some(io::ErrorKind::PermissionDenied) => {
                        Err("Permission denied".into())
                    }
                    Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => {
                        Err("Path not found".into())
                    }
                    Err(Error::Sftp(message)) => Err(message),
                    Err(error) => Err(error.to_string()),
                }
            }
        };
        match &result {
            Ok(children) => dev::log(format_args!(
                "{} list: {:.2} ms, {} entries at {}",
                self.label(),
                start.elapsed().as_secs_f64() * 1000.,
                children.len(),
                self.path_text(path)
            )),
            Err(error) => dev::log(format_args!(
                "{} list error: {:.2} ms at {}: {error}",
                self.label(),
                start.elapsed().as_secs_f64() * 1000.,
                self.path_text(path)
            )),
        }
        result.map_err(|error| error.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// Lists `paths`, 16 at a time.
    pub fn list_branches(&self, paths: impl IntoIterator<Item = Arc<Path>>) -> Vec<Listing> {
        const CONCURRENT_LISTINGS: usize = 16;
        let mut paths = paths.into_iter();
        let mut listings = Vec::new();
        loop {
            let level: Vec<_> = paths.by_ref().take(CONCURRENT_LISTINGS).collect();
            if level.is_empty() {
                return listings;
            }
            std::thread::scope(|scope| {
                let tasks: Vec<_> = level
                    .into_iter()
                    .map(|path| {
                        scope.spawn(move || {
                            let result = crate::worker::block_on(self.list(&path));
                            (path, result)
                        })
                    })
                    .collect();
                for task in tasks {
                    listings.push(task.join().expect("listing thread"));
                }
            });
        }
    }

    pub async fn rename(&self, from: PathBuf, to: PathBuf) -> Result<(), Error> {
        match self {
            Self::Local => local::rename(&from, &to).map_err(Error::Io),
            Self::Remote(session) => session.rename(from, to).await,
        }
    }

    pub async fn create_folder(&self, parent: PathBuf) -> Result<PathBuf, Error> {
        for index in 1.. {
            let path = self.join(&parent, rename::folder_name(index));
            match self {
                Self::Local => match std::fs::create_dir(&path) {
                    Ok(()) => return Ok(path),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                },
                Self::Remote(session) => {
                    if let Err(error) = session.mkdir(path.clone()).await {
                        if session.stat(path.clone()).await.is_err() {
                            return Err(error);
                        }
                    } else {
                        return Ok(path);
                    }
                }
            }
        }
        unreachable!()
    }

    pub async fn create_file(&self, parent: PathBuf) -> Result<PathBuf, Error> {
        for index in 1.. {
            let path = self.join(&parent, rename::file_name(index));
            let result = match self {
                Self::Local => std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map(|_| ())
                    .map_err(Error::Io),
                Self::Remote(session) => session.create_file(path.clone()).await,
            };
            match result {
                Ok(()) => return Ok(path),
                Err(Error::Io(error)) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!()
    }

    pub async fn delete(&self, path: PathBuf) -> Result<(), Error> {
        match self {
            Self::Local => local::trash(&path).map(|_| ()).map_err(Error::Io),
            Self::Remote(session) => session.remove_tree(path).await,
        }
    }
}
