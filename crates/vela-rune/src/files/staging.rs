use std::{
    fs::{self, DirBuilder, File},
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

pub const BYTE_LIMIT: u64 = 2_000_000_000;
const PREFIX: &str = "handoff-";

pub fn root() -> io::Result<PathBuf> {
    if let Some(path) = crate::dev::staging_root() {
        return Ok(path);
    }
    #[cfg(target_os = "linux")]
    return std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache")))
        .map(|cache| cache.join("vela/staging"))
        .ok_or_else(|| io::Error::other("Cache folder not found"));
    #[cfg(windows)]
    return std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join("AppData/Local")))
        .map(|cache| cache.join("Vela").join("staging"))
        .ok_or_else(|| io::Error::other("Cache folder not found"));
    #[cfg(not(any(target_os = "linux", windows)))]
    std::env::home_dir()
        .map(|home| home.join("Library/Caches/Vela/staging"))
        .ok_or_else(|| io::Error::other("Cache folder not found"))
}

pub struct Directory {
    // Held only to keep the lock until drop, so the name starts with `_`.
    // Dropped before `temp`: Windows can't delete a folder that holds an
    // open file. `remove` releases it early there for the same reason.
    _lock: std::sync::Mutex<Option<File>>,
    temp: tempfile::TempDir,
    keep: std::sync::atomic::AtomicBool,
}

impl Directory {
    pub fn path(&self) -> &Path {
        self.temp.path()
    }

    pub fn keep(&self) {
        self.keep.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn remove(&self) -> io::Result<()> {
        // Windows can't delete the folder while its lock file is open.
        #[cfg(windows)]
        drop(self._lock.lock().unwrap().take());
        remove_directory(self.path())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        // Unlock explicitly so a child forked by another thread cannot hold the lock until execve.
        if let Some(lock) = self._lock.lock().unwrap().take() {
            let _ = lock.unlock();
        }
        self.temp
            .disable_cleanup(self.keep.load(std::sync::atomic::Ordering::Relaxed));
    }
}

/// The file that carries a folder's advisory lock: the folder itself on Unix.
/// Windows can't lock a folder, so it locks a `.lock` file inside it.
fn lock_file(directory: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        File::open(directory)
    }
    #[cfg(windows)]
    {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(".lock"))
    }
}

/// Waits for an exclusive lock, held while the returned file stays open.
fn lock(directory: &Path) -> io::Result<File> {
    let file = lock_file(directory)?;
    file.lock()?;
    Ok(file)
}

/// Takes an exclusive lock, or fails with `WouldBlock` when it is held.
fn try_lock(directory: &Path) -> io::Result<File> {
    let file = lock_file(directory)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}

pub fn create(root: &Path) -> io::Result<Directory> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(root)?;
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other("The cache path isn't a folder"));
    }
    let _root_lock = lock(root)?;
    let mut temp = tempfile::Builder::new();
    temp.prefix(PREFIX);
    #[cfg(unix)]
    temp.permissions(fs::Permissions::from_mode(0o700));
    let temp = temp.tempdir_in(root)?;
    let stage_lock = lock(temp.path())?;
    Ok(Directory {
        _lock: std::sync::Mutex::new(Some(stage_lock)),
        temp,
        keep: std::sync::atomic::AtomicBool::new(false),
    })
}

pub fn referenced(directory: &Path, paths: &[PathBuf]) -> bool {
    paths.iter().any(|path| path.starts_with(directory))
}

fn remove_directory(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn cleanup(root: &Path, paths: &[PathBuf]) -> io::Result<()> {
    cleanup_matching(root, paths, |_| true)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn cleanup_before(
    root: &Path,
    paths: &[PathBuf],
    cutoff: std::time::SystemTime,
) -> io::Result<()> {
    // The clipboard snapshot predates any cache directories created during
    // startup. Leave those to the normal clipboard and quit cleanup paths.
    cleanup_matching(root, paths, |entry| {
        entry
            .metadata()
            .and_then(|info| info.modified())
            .is_ok_and(|modified| modified < cutoff)
    })
}

fn cleanup_matching(
    root: &Path,
    paths: &[PathBuf],
    eligible: impl Fn(&fs::DirEntry) -> bool,
) -> io::Result<()> {
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(io::Error::other("The cache path isn't a folder")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let _root_lock = match lock(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    let entries = match fs::read_dir(root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
            && entry.file_type()?.is_dir()
            && eligible(&entry)
            && !referenced(&entry.path(), paths)
        {
            let path = entry.path();
            match try_lock(&path) {
                Ok(guard) => {
                    // Windows keeps the folder while its lock file is open.
                    #[cfg(windows)]
                    drop(guard);
                    remove_directory(&path)?;
                    #[cfg(unix)]
                    drop(guard);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::NotFound
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_stage_removes_its_partial_files_unless_kept() {
        let cache = tempfile::tempdir().unwrap();
        let root = cache.path().join("staging");
        let discarded = create(&root).unwrap();
        let discarded_path = discarded.path().to_owned();
        fs::write(discarded_path.join("partial.bin"), [0; 64]).unwrap();
        drop(discarded);
        assert!(!discarded_path.exists());

        let kept = create(&root).unwrap();
        let kept_path = kept.path().to_owned();
        kept.keep();
        drop(kept);
        assert!(kept_path.exists());
    }

    #[test]
    fn creates_unique_private_directories() {
        let cache = tempfile::tempdir().unwrap();
        let root = cache.path().join("staging");
        let first = create(&root).unwrap();
        let second = create(&root).unwrap();
        assert_ne!(first.path(), second.path());
        #[cfg(unix)]
        for path in [&root, first.path(), second.path()] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn a_locked_directory_survives_cleanup_until_it_is_released() {
        let cache = tempfile::tempdir().unwrap();
        let live = create(cache.path()).unwrap();
        let path = live.path().to_owned();
        fs::write(path.join("copia ñ.txt"), b"x").unwrap();
        assert_eq!(
            try_lock(&path).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        cleanup(cache.path(), &[]).unwrap();
        assert!(path.join("copia ñ.txt").exists());
        live.remove().unwrap();
        assert!(!path.exists());
        drop(live);

        let dropped = create(cache.path()).unwrap();
        let path = dropped.path().to_owned();
        drop(dropped);
        assert!(!path.exists(), "an unkept directory is removed on drop");
    }

    #[test]
    fn retains_only_referenced_staging_at_startup() {
        let cache = tempfile::tempdir().unwrap();
        let root = cache.path();
        let retained = || {
            let directory = create(root).unwrap();
            directory.keep();
            directory.path().to_owned()
        };
        let referenced = retained();
        let expired = retained();
        let live = create(root).unwrap();
        let unrelated = root.join("unrelated");
        fs::create_dir(&unrelated).unwrap();
        cleanup(root, &[referenced.join("niño #.txt")]).unwrap();
        assert!(referenced.exists());
        assert!(!expired.exists());
        assert!(unrelated.exists());
        assert!(live.path().exists());
        cleanup(root, &[]).unwrap();
        assert!(!referenced.exists());
    }

    #[test]
    fn replacing_staging_removes_the_previous_copy() {
        let cache = tempfile::tempdir().unwrap();
        let mut current = create(cache.path()).unwrap();
        let previous = current.path().to_owned();
        current = create(cache.path()).unwrap();
        assert!(!previous.exists());
        assert!(current.path().exists());
    }
}
