//! Read local directory entries without following symbolic links for their own metadata.

use std::{
    ffi::OsString,
    fs::{self, FileType},
    io::{self, Read},
    path::Path,
};

#[cfg(feature = "desktop")]
use std::path::PathBuf;

#[cfg(all(feature = "desktop", unix, not(target_os = "macos")))]
use std::os::unix::fs::MetadataExt;

#[cfg(all(feature = "desktop", unix, not(target_os = "macos")))]
use std::{
    ffi::OsStr,
    fs::{DirBuilder, OpenOptions},
    io::Write,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::DirBuilderExt,
    },
};

use crate::{Entry, EntryKind};

/// Read a directory, skipping individual entries that disappeared or cannot be read.
pub fn list_dir(path: &Path) -> io::Result<Vec<Entry>> {
    Ok(fs::read_dir(path)?
        .filter_map(|item| {
            let item = item.ok()?;
            Some(entry(item.file_name(), item.metadata().ok()?, || {
                item.path()
            }))
        })
        .collect())
}

/// A transfer must report directory stream failures and retry an entry whose
/// metadata failed, so its per-item error can include the affected path.
pub(crate) fn transfer_entries(
    path: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    mut visit: impl FnMut(&Entry) -> Result<(), crate::Error>,
) -> Result<Vec<Entry>, crate::Error> {
    fs::read_dir(path)?
        .map(|item| {
            let item = item?;
            crate::sftp::check_cancel(cancel)?;
            let name = item.file_name();
            let entry = match item.metadata() {
                Ok(metadata) => {
                    let mut entry = metadata_entry(name, metadata);
                    entry.mode = entry.mode.map(|mode| mode & 0o7777);
                    entry
                }
                Err(_) => Entry {
                    name,
                    kind: EntryKind::Other,
                    symlink_target_kind: None,
                    size: None,
                    mtime: None,
                    mode: None,
                    uid: None,
                    gid: None,
                    owner_name: None,
                    group_name: None,
                },
            };
            visit(&entry)?;
            Ok(entry)
        })
        .collect()
}

pub fn stat(path: &Path) -> io::Result<Entry> {
    Ok(entry(
        path.file_name().unwrap_or(path.as_os_str()).to_owned(),
        fs::symlink_metadata(path)?,
        || path,
    ))
}

fn entry<P: AsRef<Path>>(
    name: OsString,
    metadata: fs::Metadata,
    path: impl FnOnce() -> P,
) -> Entry {
    let mut entry = metadata_entry(name, metadata);
    if entry.kind == EntryKind::Symlink {
        entry.symlink_target_kind = fs::metadata(path()).ok().map(|m| entry_kind(m.file_type()));
    }
    entry
}

fn metadata_entry(name: OsString, metadata: fs::Metadata) -> Entry {
    let (uid, gid) = crate::platform::owner(&metadata);
    Entry {
        name,
        kind: entry_kind(metadata.file_type()),
        symlink_target_kind: None,
        size: Some(metadata.len()),
        mtime: metadata.modified().ok(),
        mode: crate::platform::mode(&metadata),
        uid,
        gid,
        owner_name: None,
        group_name: None,
    }
}

const SNIFF_BYTES: usize = 8 * 1024;

/// Whether the extension alone marks the file as text. Performs no I/O.
pub fn has_text_extension(path: &Path) -> bool {
    let Some(extension) = path.extension() else {
        return false;
    };
    let bytes = extension.as_encoded_bytes();
    if !(1..=8).contains(&bytes.len()) {
        return false;
    }
    let mut lower = [0; 8];
    for (out, byte) in lower.iter_mut().zip(bytes) {
        *out = byte.to_ascii_lowercase();
    }
    matches!(
        &lower[..bytes.len()],
        b"sh"
            | b"bash"
            | b"zsh"
            | b"fish"
            | b"txt"
            | b"md"
            | b"markdown"
            | b"rst"
            | b"log"
            | b"csv"
            | b"tsv"
            | b"json"
            | b"jsonc"
            | b"yaml"
            | b"yml"
            | b"toml"
            | b"ini"
            | b"cfg"
            | b"conf"
            | b"env"
            | b"xml"
            | b"html"
            | b"htm"
            | b"css"
            | b"scss"
            | b"js"
            | b"mjs"
            | b"cjs"
            | b"ts"
            | b"tsx"
            | b"jsx"
            | b"py"
            | b"rb"
            | b"pl"
            | b"php"
            | b"go"
            | b"rs"
            | b"c"
            | b"h"
            | b"cc"
            | b"cpp"
            | b"hpp"
            | b"java"
            | b"kt"
            | b"swift"
            | b"sql"
            | b"lua"
            | b"vim"
            | b"service"
            | b"socket"
            | b"timer"
    )
}

/// Whether a file is text that an editor should open. Known extensions answer
/// without reading. Other files are text when their first 8 KiB hold no NUL
/// byte and are valid UTF-8.
pub fn is_text(path: &Path) -> io::Result<bool> {
    if has_text_extension(path) {
        return Ok(true);
    }
    let mut buffer = Vec::with_capacity(SNIFF_BYTES);
    fs::File::open(path)?
        .take(SNIFF_BYTES as u64)
        .read_to_end(&mut buffer)?;
    Ok(looks_like_text(&buffer))
}

fn looks_like_text(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        // The sample may end inside a multi-byte sequence: up to 3 bytes.
        Err(error) => error.error_len().is_none() && bytes.len() - error.valid_up_to() <= 3,
    }
}

fn entry_kind(kind: FileType) -> EntryKind {
    if kind.is_dir() {
        EntryKind::Directory
    } else if kind.is_file() {
        EntryKind::File
    } else if kind.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    }
}

/// Rename without replacing an existing item.
#[cfg(target_os = "macos")]
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};

    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // Both pointers remain valid and NUL-terminated for the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::rename(from, to),
        Err(error) => Err(error),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

/// Rename without replacing an existing item. `MoveFileExW` without
/// `MOVEFILE_REPLACE_EXISTING` fails when the destination exists.
#[cfg(windows)]
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from = windows::wide(from)?;
    let to = windows::wide(to)?;
    // Both buffers are NUL-terminated and outlive the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Move the item to the system Trash and return its new path, when supplied by macOS.
#[cfg(target_os = "macos")]
#[cfg(feature = "desktop")]
pub fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    use objc2_foundation::{NSFileManager, NSURL};
    use std::{
        ffi::{CStr, CString, OsStr},
        os::unix::ffi::OsStrExt,
    };

    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An absolute path is required",
        ));
    }
    let is_directory = fs::symlink_metadata(path)?.is_dir();
    let path = CString::new(path.as_os_str().as_bytes())?;
    objc2::rc::autoreleasepool(|_| {
        // NSURL copies the NUL-terminated filesystem representation.
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                std::ptr::NonNull::from(path.as_c_str()).cast(),
                is_directory,
                None,
            )
        };
        let mut result = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut result))
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(result.map(|url| {
            // The string is owned by the URL and is copied before it goes out of scope.
            let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
            Path::new(OsStr::from_bytes(bytes.to_bytes())).to_path_buf()
        }))
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
pub fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    TrashBatch::default().trash(path)
}

/// Move the item to the Recycle Bin of its drive. Explorer doesn't report the
/// recycled path. A drive without a Recycle Bin asks before deleting for good.
#[cfg(windows)]
#[cfg(feature = "desktop")]
pub fn trash(path: &Path) -> io::Result<Option<PathBuf>> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An absolute path is required",
        ));
    }
    // Report a missing item like the other platforms instead of a shell code.
    fs::symlink_metadata(path)?;
    windows::recycle(path)?;
    Ok(None)
}

#[cfg(windows)]
mod windows {
    #[cfg(feature = "desktop")]
    use std::ffi::c_void;
    use std::{io, os::windows::ffi::OsStrExt, path::Path};

    /// A NUL-terminated UTF-16 copy of `path`.
    pub(super) fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The path contains NUL",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    // shellapi.h only packs this structure on 32-bit Windows.
    #[cfg(feature = "desktop")]
    #[repr(C)]
    struct FileOperation {
        window: *mut c_void,
        function: u32,
        from: *const u16,
        to: *const u16,
        flags: u16,
        aborted: i32,
        name_mappings: *mut c_void,
        progress_title: *const u16,
    }

    #[cfg(feature = "desktop")]
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHFileOperationW(operation: *mut FileOperation) -> i32;
    }

    #[cfg(feature = "desktop")]
    const FO_DELETE: u32 = 3;
    #[cfg(feature = "desktop")]
    const FOF_SILENT: u16 = 0x0004;
    #[cfg(feature = "desktop")]
    const FOF_NOCONFIRMATION: u16 = 0x0010;
    #[cfg(feature = "desktop")]
    const FOF_ALLOWUNDO: u16 = 0x0040;
    #[cfg(feature = "desktop")]
    const FOF_NOERRORUI: u16 = 0x0400;
    #[cfg(feature = "desktop")]
    const FOF_WANTNUKEWARNING: u16 = 0x4000;

    #[cfg(feature = "desktop")]
    pub(super) fn recycle(path: &Path) -> io::Result<()> {
        // The source list ends with an empty string: two NULs.
        let mut from = wide(path)?;
        from.push(0);
        let mut operation = FileOperation {
            window: std::ptr::null_mut(),
            function: FO_DELETE,
            from: from.as_ptr(),
            to: std::ptr::null(),
            flags: FOF_ALLOWUNDO
                | FOF_NOCONFIRMATION
                | FOF_SILENT
                | FOF_NOERRORUI
                | FOF_WANTNUKEWARNING,
            aborted: 0,
            name_mappings: std::ptr::null_mut(),
            progress_title: std::ptr::null(),
        };
        // `from` outlives the call and the structure matches SHFILEOPSTRUCTW.
        let result = unsafe { SHFileOperationW(&mut operation) };
        if result != 0 {
            return Err(io::Error::other(format!(
                "Couldn't move the item to the Recycle Bin (error {result:#x})"
            )));
        }
        if operation.aborted != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The item stayed in place",
            ));
        }
        Ok(())
    }
}

/// Resolve a disk's Trash once while processing a selection.
#[derive(Default)]
#[cfg(feature = "desktop")]
pub struct TrashBatch {
    #[cfg(all(unix, not(target_os = "macos")))]
    locations: std::collections::HashMap<u64, TrashLocation>,
}

#[cfg(feature = "desktop")]
impl TrashBatch {
    pub fn trash(&mut self, path: &Path) -> io::Result<Option<PathBuf>> {
        #[cfg(any(target_os = "macos", windows))]
        {
            trash(path)
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            trash_in(
                path,
                &home_trash_dir()?,
                unsafe { libc::getuid() },
                &mut self.locations,
            )
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn home_trash_dir() -> io::Result<PathBuf> {
    if let Some(base) = std::env::var_os("XDG_DATA_HOME")
        && !base.is_empty()
    {
        let base = PathBuf::from(base);
        if base.is_absolute() {
            return Ok(base.join("Trash"));
        }
    }
    let home = std::env::var_os("HOME")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME isn't set"))?;
    Ok(PathBuf::from(home).join(".local/share/Trash"))
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
struct TrashLocation {
    root: PathBuf,
    relative_to: Option<PathBuf>,
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn trash_in(
    path: &Path,
    home_trash: &Path,
    uid: u32,
    locations: &mut std::collections::HashMap<u64, TrashLocation>,
) -> io::Result<Option<PathBuf>> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An absolute path is required",
        ));
    }
    let dev = fs::symlink_metadata(path)?.dev();

    if let Some(parent) = home_trash.parent() {
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(parent)?;
    }
    // Desktop file managers may have created a readable home trash. Its
    // directories still need to belong to us and exclude writes by other users.
    if !prepare_trash_dirs(home_trash, uid, 0o022) {
        return Err(trash_unavailable());
    }

    let home = || TrashLocation {
        root: home_trash.to_owned(),
        relative_to: None,
    };
    // Like KIO, a disk other than the home one keeps its own trash only when
    // it is a block device. Memory and virtual filesystems such as tmpfs, and
    // a trash that cannot be prepared, fall back to the home trash, which
    // file managers always list.
    let location = match locations.entry(dev) {
        std::collections::hash_map::Entry::Occupied(entry)
            if entry
                .get()
                .relative_to
                .as_ref()
                .is_none_or(|base| path.starts_with(base)) =>
        {
            entry.into_mut()
        }
        entry => {
            let location = if fs::symlink_metadata(home_trash)?.dev() == dev {
                home()
            } else if mount_source_is_block_device(dev) {
                volume_trash(&mount_topdir(path, dev)?, uid).unwrap_or_else(|_| home())
            } else {
                home()
            };
            entry.insert_entry(location).into_mut()
        }
    };

    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "A name is required"))?
        .to_owned();
    let files = location.root.join("files");
    let info = location.root.join("info");

    let stored_path = match &location.relative_to {
        None => path.as_os_str().as_bytes().to_vec(),
        Some(base) => path
            .strip_prefix(base)
            .map(|relative| relative.as_os_str().as_bytes().to_vec())
            .unwrap_or_else(|_| path.as_os_str().as_bytes().to_vec()),
    };
    let contents = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode(&stored_path),
        deletion_date()?
    );

    let mut number = 1u32;
    let (chosen, info_path, mut info_file) = loop {
        let candidate = if number == 1 {
            name.clone()
        } else {
            numbered_name(&name, number)
        };
        let mut info_name = candidate.clone();
        info_name.push(".trashinfo");
        let info_path = info.join(info_name);
        let file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                number = number.checked_add(1).ok_or_else(|| {
                    io::Error::other("Too many items with this name in the Trash")
                })?;
                continue;
            }
            Err(error) => return Err(error),
        };
        match fs::symlink_metadata(files.join(&candidate)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                drop(file);
                let _ = fs::remove_file(&info_path);
                number = number.checked_add(1).ok_or_else(|| {
                    io::Error::other("Too many items with this name in the Trash")
                })?;
                continue;
            }
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&info_path);
                return Err(error);
            }
        }
        break (candidate, info_path, file);
    };

    let written = (|| -> io::Result<()> {
        info_file.write_all(contents.as_bytes())?;
        info_file.flush()
    })();
    if let Err(error) = written {
        drop(info_file);
        let _ = fs::remove_file(&info_path);
        return Err(error);
    }
    drop(info_file);

    let destination = files.join(&chosen);
    match fs::rename(path, &destination) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            if let Err(error) = fs::symlink_metadata(path)
                .and_then(|metadata| copy_tree(path, &destination, metadata))
            {
                let _ = remove_tree(&destination);
                let _ = fs::remove_file(&info_path);
                return Err(error);
            }
            // The copy is safe in the trash, so a failed removal keeps both.
            remove_tree(path)?;
        }
        Err(error) => {
            let _ = fs::remove_file(&info_path);
            return Err(error);
        }
    }
    Ok(Some(destination))
}

/// Copy a file, folder or symlink across disks, keeping permissions and
/// never following symlinks.
#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn copy_tree(from: &Path, to: &Path, meta: fs::Metadata) -> io::Result<()> {
    let kind = meta.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else if kind.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &to.join(entry.file_name()),
                entry.metadata()?,
            )?;
        }
        // Set last, so a read-only folder still receives its children.
        fs::set_permissions(to, meta.permissions())
    } else if kind.is_file() {
        fs::copy(from, to).map(drop)
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Can't move this type of item to the Trash",
        ))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn remove_tree(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Whether the filesystem with device number `dev` is mounted from a block
/// device (`/dev/...`), read from `/proc/self/mountinfo`. Unknown devices,
/// such as tmpfs, overlays or btrfs subvolumes that are not mount points,
/// count as not being one.
#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn mount_source_is_block_device(dev: u64) -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .is_ok_and(|mountinfo| mountinfo_source_is_block_device(&mountinfo, dev))
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn mountinfo_source_is_block_device(mountinfo: &str, dev: u64) -> bool {
    // glibc's encoding of `major:minor` in `st_dev`.
    let major = ((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0fff);
    let minor = ((dev >> 12) & 0xffff_ff00) | (dev & 0xff);
    let wanted = format!("{major}:{minor}");
    // Later lines win: they are mounted over earlier ones.
    mountinfo
        .lines()
        .filter(|line| line.split(' ').nth(2) == Some(wanted.as_str()))
        .filter_map(|line| {
            let (_, after) = line.split_once(" - ")?;
            after.split(' ').nth(1)
        })
        .next_back()
        .is_some_and(|source| source.starts_with("/dev/"))
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn mount_topdir(path: &Path, dev: u64) -> io::Result<PathBuf> {
    let mut top = path.parent().unwrap_or(path).to_owned();
    while let Some(parent) = top.parent() {
        if fs::metadata(parent)?.dev() != dev {
            break;
        }
        top = parent.to_owned();
    }
    Ok(top)
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn volume_trash(topdir: &Path, uid: u32) -> io::Result<TrashLocation> {
    let dot_trash = topdir.join(".Trash");
    if let Ok(meta) = fs::symlink_metadata(&dot_trash)
        && meta.file_type().is_dir()
        && meta.mode() & 0o1000 != 0
    {
        let user_dir = dot_trash.join(uid.to_string());
        if prepare_trash_root(&user_dir, uid) {
            return Ok(TrashLocation {
                root: user_dir,
                relative_to: Some(topdir.to_owned()),
            });
        }
    }

    let user_dir = topdir.join(format!(".Trash-{uid}"));
    if !prepare_trash_root(&user_dir, uid) {
        return Err(trash_unavailable());
    }
    Ok(TrashLocation {
        root: user_dir,
        relative_to: Some(topdir.to_owned()),
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn prepare_trash_root(root: &Path, uid: u32) -> bool {
    prepare_trash_dirs(root, uid, 0o077)
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn prepare_trash_dirs(root: &Path, uid: u32, forbidden_bits: u32) -> bool {
    [root.to_owned(), root.join("files"), root.join("info")]
        .iter()
        .all(|path| {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return false,
            }
            fs::symlink_metadata(path).is_ok_and(|meta| {
                meta.file_type().is_dir() && meta.uid() == uid && meta.mode() & forbidden_bits == 0
            })
        })
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn trash_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Can't move to the Trash on this disk",
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn numbered_name(original: &OsStr, number: u32) -> OsString {
    let bytes = original.as_bytes();
    let split = bytes
        .iter()
        .rposition(|&byte| byte == b'.')
        .filter(|&dot| dot > 0);
    let mut result = match split {
        Some(dot) => bytes[..dot].to_vec(),
        None => bytes.to_vec(),
    };
    result.push(b'.');
    result.extend_from_slice(number.to_string().as_bytes());
    if let Some(dot) = split {
        result.push(b'.');
        result.extend_from_slice(&bytes[dot + 1..]);
    }
    OsString::from_vec(result)
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    const KEEP: &[u8] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.~/!$&'()*+,;=:@";
    let mut encoded = String::with_capacity(bytes.len());
    for &byte in bytes {
        if KEEP.contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push(HEX[(byte >> 4) as usize] as char);
            encoded.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    encoded
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg(feature = "desktop")]
fn deletion_date() -> io::Result<String> {
    let mut seconds: libc::time_t = 0;
    if unsafe { libc::time(&mut seconds) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let mut broken_down = std::mem::MaybeUninit::<libc::tm>::uninit();
    if unsafe { libc::localtime_r(&seconds, broken_down.as_mut_ptr()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    let time = unsafe { broken_down.assume_init() };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        time.tm_year + 1900,
        time.tm_mon + 1,
        time.tm_mday,
        time.tm_hour,
        time.tm_min,
        time.tm_sec
    ))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
#[cfg(feature = "desktop")]
fn sends_a_test_file_to_trash() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory
        .path()
        .join(format!("Vela Trash test {}", std::process::id()));
    fs::write(&file, b"Vela test").unwrap();
    let trashed = trash(&file).unwrap().expect("macOS Trash path");
    eprintln!("Trashed test item: {}", trashed.display());
    let result = fs::read(&trashed);
    fs::remove_file(&trashed).unwrap();
    assert!(!file.exists());
    assert_eq!(result.unwrap(), b"Vela test");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_extensions_are_text_without_reading() {
        let dir = tempfile::tempdir().unwrap();
        // Not even created: a known extension is not read.
        assert!(is_text(&dir.path().join("run.SH")).unwrap());
        assert!(is_text(&dir.path().join("a.service")).unwrap());
        assert!(is_text(&dir.path().join("notas.md")).unwrap());
    }

    #[test]
    fn other_files_are_classified_by_content() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        };
        assert!(is_text(&write("Makefile", "all:\n\techo ñ\n".as_bytes())).unwrap());
        assert!(is_text(&write("vacío", b"")).unwrap());
        assert!(!is_text(&write("imagen.png", b"\x89PNG\r\n\x1a\n\0\0")).unwrap());
        assert!(!is_text(&write("binario", b"abc\0def")).unwrap());
        assert!(!is_text(&write("latin1", b"caf\xe9 au lait")).unwrap());
        assert!(is_text(&write("sin-extension", "hola ñandú".as_bytes())).unwrap());
        assert!(is_text(&dir.path().join("fantasma.txt")).unwrap());
        assert!(is_text(&dir.path().join("inexistente")).is_err());
    }

    #[test]
    fn a_cut_multibyte_sequence_at_the_sample_end_is_text() {
        let mut bytes = vec![b'a'; SNIFF_BYTES - 1];
        bytes.extend("ñ".as_bytes());
        // Only the first byte of "ñ" fits in the sample.
        assert!(looks_like_text(&bytes[..SNIFF_BYTES]));
        // Four stray continuation-leading bytes are not a cut sequence.
        assert!(!looks_like_text(&[b'a', 0xc3, 0xc3, 0xc3, 0xc3]));
        let emoji = "😀".as_bytes();
        assert!(looks_like_text(&emoji[..3]));
    }

    #[cfg(unix)]
    #[test]
    fn lists_metadata_and_symbolic_links() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        fs::write(path.join("espa cio # ñ"), b"abc").unwrap();
        fs::create_dir(path.join("folder")).unwrap();
        symlink("folder", path.join("link")).unwrap();
        symlink("missing", path.join("broken")).unwrap();
        let entries = list_dir(path).unwrap();
        assert_eq!(entries.len(), 4);
        let find = |name: &str| entries.iter().find(|entry| entry.name == name).unwrap();
        let file = find("espa cio # ñ");
        assert_eq!(file.kind, EntryKind::File);
        assert_eq!(file.size, Some(3));
        assert!(file.mode.is_some() && file.mtime.is_some());
        assert_eq!(find("folder").kind, EntryKind::Directory);
        let link = find("link");
        assert_eq!(link.kind, EntryKind::Symlink);
        assert_eq!(link.symlink_target_kind, Some(EntryKind::Directory));
        assert_eq!(find("broken").kind, EntryKind::Symlink);
        assert_eq!(find("broken").symlink_target_kind, None);
        assert_eq!(
            stat(&path.join("link")).unwrap().symlink_target_kind,
            link.symlink_target_kind
        );
        assert!(list_dir(&path.join("broken")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn lists_metadata_without_posix_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        fs::write(path.join("espa cio # ñ"), b"abc").unwrap();
        fs::create_dir(path.join("folder")).unwrap();
        let entries = list_dir(path).unwrap();
        let find = |name: &str| entries.iter().find(|entry| entry.name == name).unwrap();
        let file = find("espa cio # ñ");
        assert_eq!(
            (file.kind, file.size, file.mode),
            (EntryKind::File, Some(3), None)
        );
        assert!(file.mtime.is_some());
        assert_eq!(find("folder").kind, EntryKind::Directory);
    }

    #[test]
    fn rename_never_replaces_an_existing_item() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("origen ñ"), dir.path().join("destino"));
        fs::write(&from, b"nuevo").unwrap();
        fs::write(&to, b"viejo").unwrap();
        assert_eq!(
            rename(&from, &to).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&to).unwrap(), b"viejo");
        fs::remove_file(&to).unwrap();
        rename(&from, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"nuevo");
        assert!(!from.exists());
    }

    #[cfg(windows)]
    #[test]
    #[cfg(feature = "desktop")]
    fn recycling_requires_an_existing_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            trash(Path::new("relativo.txt")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            trash(&dir.path().join("fantasma.txt")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    /// Leaves one small file in the real Recycle Bin.
    #[cfg(windows)]
    #[test]
    #[ignore = "writes to the user's Recycle Bin"]
    #[cfg(feature = "desktop")]
    fn sends_a_test_file_to_the_recycle_bin() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join(format!("Vela Trash test {}", std::process::id()));
        fs::write(&file, b"Vela test").unwrap();
        assert_eq!(trash(&file).unwrap(), None);
        assert!(!file.exists());
    }
}

#[cfg(all(test, feature = "desktop", unix, not(target_os = "macos")))]
mod trash_tests {
    use super::*;
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn trash_in(path: &Path, home: &Path, uid: u32) -> io::Result<Option<PathBuf>> {
        super::trash_in(path, home, uid, &mut std::collections::HashMap::new())
    }

    fn uid() -> u32 {
        unsafe { libc::getuid() }
    }

    fn assert_date(value: &str) {
        assert_eq!(value.len(), 19, "{value}");
        for (position, byte) in value.bytes().enumerate() {
            match position {
                4 | 7 => assert_eq!(byte, b'-'),
                10 => assert_eq!(byte, b'T'),
                13 | 16 => assert_eq!(byte, b':'),
                _ => assert!(byte.is_ascii_digit(), "{value}"),
            }
        }
    }

    #[test]
    fn moves_a_file_and_writes_trashinfo() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        let file = dir.path().join("notas.txt");
        fs::write(&file, b"contenido").unwrap();

        let trashed = trash_in(&file, &home, uid()).unwrap().unwrap();

        assert_eq!(trashed, home.join("files/notas.txt"));
        assert!(!file.exists());
        assert_eq!(fs::read(&trashed).unwrap(), b"contenido");
        let info = fs::read_to_string(home.join("info/notas.txt.trashinfo")).unwrap();
        let lines: Vec<&str> = info.lines().collect();
        assert_eq!(lines.len(), 3, "{info:?}");
        assert_eq!(lines[0], "[Trash Info]");
        assert_eq!(
            lines[1],
            format!("Path={}", percent_encode(file.as_os_str().as_bytes()))
        );
        assert_date(lines[2].strip_prefix("DeletionDate=").unwrap());
    }

    #[test]
    fn moves_a_directory_with_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        let source = dir.path().join("carpeta");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("hijo.txt"), b"dentro").unwrap();

        let trashed = trash_in(&source, &home, uid()).unwrap().unwrap();

        assert_eq!(trashed, home.join("files/carpeta"));
        assert!(!source.exists());
        assert_eq!(fs::read(trashed.join("hijo.txt")).unwrap(), b"dentro");
    }

    #[test]
    fn numbered_names_keep_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        let mut trashed = Vec::new();
        for _ in 0..3 {
            let file = dir.path().join("notas.txt");
            fs::write(&file, b"x").unwrap();
            trashed.push(trash_in(&file, &home, uid()).unwrap().unwrap());
        }
        let names: Vec<_> = trashed
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["notas.txt", "notas.2.txt", "notas.3.txt"]);
        assert!(home.join("info/notas.3.txt.trashinfo").is_file());

        for name in ["name", "name"] {
            let file = dir.path().join(name);
            fs::write(&file, b"x").unwrap();
            trashed.push(trash_in(&file, &home, uid()).unwrap().unwrap());
        }
        assert_eq!(trashed[4].file_name().unwrap(), "name.2");
        assert!(home.join("info/name.2.trashinfo").is_file());
    }

    #[test]
    fn encodes_the_original_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        let file = dir.path().join("espacio ñ%#.txt");
        fs::write(&file, b"x").unwrap();

        trash_in(&file, &home, uid()).unwrap().unwrap();

        let info = fs::read_to_string(home.join("info/espacio ñ%#.txt.trashinfo")).unwrap();
        let expected = format!(
            "Path={}/espacio%20%C3%B1%25%23.txt",
            percent_encode(dir.path().as_os_str().as_bytes())
        );
        assert!(info.contains(&expected), "{info:?}");
    }

    #[test]
    fn trashes_a_symlink_without_following_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        let target = dir.path().join("target");
        fs::write(&target, b"seguir").unwrap();
        let link = dir.path().join("link");
        symlink("target", &link).unwrap();

        let trashed = trash_in(&link, &home, uid()).unwrap().unwrap();

        assert_eq!(fs::read_link(&trashed).unwrap(), Path::new("target"));
        assert!(!link.exists());
        assert_eq!(fs::read(&target).unwrap(), b"seguir");
    }

    #[test]
    fn rejects_relative_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");

        let error = trash_in(Path::new("relativo.txt"), &home, uid()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);

        let missing = dir.path().join("fantasma.txt");
        let error = trash_in(&missing, &home, uid()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!home.join("info/fantasma.txt.trashinfo").exists());
    }

    #[test]
    fn a_failed_move_leaves_no_info_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("trash");
        assert!(prepare_trash_root(&home, uid()));
        let file = dir.path().join("notas.txt");
        fs::write(&file, b"x").unwrap();

        fs::set_permissions(home.join("files"), Permissions::from_mode(0o500)).unwrap();
        let result = trash_in(&file, &home, uid());
        fs::set_permissions(home.join("files"), Permissions::from_mode(0o700)).unwrap();

        assert!(result.is_err());
        assert_eq!(fs::read_dir(home.join("info")).unwrap().count(), 0);
        assert!(file.exists());
    }

    #[test]
    fn home_trash_accepts_directories_created_by_the_file_manager() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Trash");
        assert!(prepare_trash_root(&root, uid()));
        for path in [root.clone(), root.join("files"), root.join("info")] {
            fs::set_permissions(path, Permissions::from_mode(0o755)).unwrap();
        }
        let file = dir.path().join("note");
        fs::write(&file, "trash me").unwrap();
        assert_eq!(
            trash_in(&file, &root, uid()).unwrap(),
            Some(root.join("files/note")),
        );
    }

    #[test]
    fn trash_rejects_nonprivate_roots_and_symlinked_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("trash");
        DirBuilder::new().mode(0o700).create(&root).unwrap();
        fs::set_permissions(&root, Permissions::from_mode(0o755)).unwrap();
        assert!(!prepare_trash_root(&root, uid()));
        fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        assert!(!prepare_trash_root(&root, uid() ^ 1));

        let outside = tempfile::tempdir().unwrap();
        for name in ["files", "info"] {
            let child = root.join(name);
            symlink(outside.path(), &child).unwrap();
            assert!(!prepare_trash_root(&root, uid()));
            fs::remove_file(child).unwrap();
        }
        assert!(prepare_trash_root(&root, uid()));
    }

    #[test]
    fn only_block_devices_keep_their_own_trash() {
        let mountinfo = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
30 22 0:35 / /tmp rw,nosuid,nodev shared:5 - tmpfs tmpfs rw
31 22 8:17 / /run/media/usb rw,relatime shared:9 - vfat /dev/sdb1 rw
40 30 8:17 / /tmp/usb rw,relatime shared:9 - vfat /dev/sdb1 rw
41 22 0:50 / /mnt/over rw - overlay overlay rw
";
        assert!(mountinfo_source_is_block_device(mountinfo, (259 << 8) | 2));
        assert!(mountinfo_source_is_block_device(mountinfo, (8 << 8) | 17));
        assert!(!mountinfo_source_is_block_device(mountinfo, 35));
        assert!(!mountinfo_source_is_block_device(mountinfo, 50));
        assert!(!mountinfo_source_is_block_device(mountinfo, 99));
    }

    /// `/dev/shm` and the temporary directory are usually separate memory
    /// disks, so the item goes to the home trash by copying.
    #[test]
    fn a_memory_disk_falls_back_to_the_home_trash() {
        let shm = Path::new("/dev/shm");
        let dir = tempfile::tempdir().unwrap();
        if !shm.is_dir()
            || fs::metadata(shm).unwrap().dev() == fs::metadata(dir.path()).unwrap().dev()
        {
            eprintln!("skipped: /dev/shm is missing or on the same disk");
            return;
        }
        let home = dir.path().join("trash");
        let outside = tempfile::tempdir_in(shm).unwrap();
        let source = outside.path().join("carpeta");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("hijo.txt"), b"dentro").unwrap();
        fs::set_permissions(source.join("hijo.txt"), Permissions::from_mode(0o640)).unwrap();
        symlink("hijo.txt", source.join("enlace")).unwrap();

        let trashed = trash_in(&source, &home, uid()).unwrap().unwrap();

        assert_eq!(trashed, home.join("files/carpeta"));
        assert!(!source.exists());
        assert_eq!(fs::read(trashed.join("hijo.txt")).unwrap(), b"dentro");
        let mode = fs::metadata(trashed.join("hijo.txt")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o640);
        assert_eq!(
            fs::read_link(trashed.join("enlace")).unwrap(),
            Path::new("hijo.txt")
        );
        let info = fs::read_to_string(home.join("info/carpeta.trashinfo")).unwrap();
        assert!(
            info.contains(&format!(
                "Path={}",
                percent_encode(source.as_os_str().as_bytes())
            )),
            "{info:?}"
        );
    }
}
