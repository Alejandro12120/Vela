//! Permission bits for the Permissions dialog: the changed-bits rule, octal and
//! symbolic forms, the tri-state draft of a multi-selection, and the recursive
//! remote walk that applies a change without following symbolic links.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use openssh_sftp_client::Sftp;

use crate::{EntryKind, Error, sftp};

/// Permission and special bits. File-type bits are never changed.
pub const ALL: u32 = 0o7777;
pub const SETUID: u32 = 0o4000;
pub const SETGID: u32 = 0o2000;
pub const STICKY: u32 = 0o1000;
/// Owner, group and others read, write and execute, from the most significant.
pub const GRID: [[u32; 3]; 3] = [
    [0o400, 0o200, 0o100],
    [0o040, 0o020, 0o010],
    [0o004, 0o002, 0o001],
];
/// The special bits in dialog order.
pub const SPECIAL: [u32; 3] = [SETUID, SETGID, STICKY];

/// Chmod requests in flight while a folder's files are changed.
const BATCH: usize = 32;

/// The bits to change and their new values. Bits outside `mask` keep each
/// item's own value: `new = (old & !mask) | (bits & mask)`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ModeChange {
    pub mask: u32,
    pub bits: u32,
}

impl ModeChange {
    pub fn new(mask: u32, bits: u32) -> Self {
        let mask = mask & ALL;
        Self {
            mask,
            bits: bits & mask,
        }
    }

    /// Every bit takes its value from `mode`.
    pub fn exact(mode: u32) -> Self {
        Self::new(ALL, mode)
    }

    pub fn is_empty(self) -> bool {
        self.mask == 0
    }

    /// The permission bits of `old` after the change, without file-type bits.
    pub fn apply(self, old: u32) -> u32 {
        (old & ALL & !self.mask) | (self.bits & self.mask)
    }
}

/// What a change reaches when the selection holds folders.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Scope {
    /// Only the selected items.
    #[default]
    Selected,
    /// The selected items and everything inside the selected folders.
    Everything,
    /// Selected files and the files inside selected folders, not the folders.
    FilesInside,
    /// Selected files and the folders inside selected folders, not the
    /// selected folders themselves.
    FoldersInside,
}

impl Scope {
    pub const ALL: [Self; 4] = [
        Self::Selected,
        Self::Everything,
        Self::FilesInside,
        Self::FoldersInside,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Selected => "Selected items only",
            Self::Everything => "Selected items and everything inside",
            Self::FilesInside => "Files inside only",
            Self::FoldersInside => "Folders inside only",
        }
    }

    fn recursive(self) -> bool {
        self != Self::Selected
    }

    fn selected_folders(self) -> bool {
        matches!(self, Self::Selected | Self::Everything)
    }

    fn inside_files(self) -> bool {
        matches!(self, Self::Everything | Self::FilesInside)
    }

    fn inside_folders(self) -> bool {
        matches!(self, Self::Everything | Self::FoldersInside)
    }
}

/// Parses 3 or 4 octal digits, such as `755` or `2775`.
pub fn parse_octal(text: &str) -> Option<u32> {
    let text = text.trim();
    if !(3..=4).contains(&text.len()) || !text.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return None;
    }
    u32::from_str_radix(text, 8).ok()
}

/// Three octal digits, or four when a special bit is set.
pub fn octal(mode: u32) -> String {
    let mode = mode & ALL;
    if mode & 0o7000 == 0 {
        format!("{mode:03o}")
    } else {
        format!("{mode:04o}")
    }
}

/// `rwxr-xr-x`, with `s`/`S` for setuid and setgid and `t`/`T` for sticky
/// (lowercase when the execute bit under them is set).
pub fn symbolic(mode: u32) -> String {
    symbolic_with(|bit| Some(mode & bit != 0))
}

/// Like [`symbolic`], with `?` for a bit whose value is unknown or mixed.
pub fn symbolic_with(state: impl Fn(u32) -> Option<bool>) -> String {
    let mut text = String::with_capacity(9);
    for (row, special) in GRID.iter().zip(SPECIAL) {
        for (column, &bit) in row.iter().enumerate() {
            let letter = ['r', 'w', 'x'][column];
            if column < 2 {
                text.push(match state(bit) {
                    Some(true) => letter,
                    Some(false) => '-',
                    None => '?',
                });
                continue;
            }
            let (on, off) = if special == STICKY {
                ('t', 'T')
            } else {
                ('s', 'S')
            };
            text.push(match (state(special), state(bit)) {
                (Some(true), Some(true)) => on,
                (Some(true), Some(false)) => off,
                (Some(false), Some(true)) => 'x',
                (Some(false), Some(false)) => '-',
                _ => '?',
            });
        }
    }
    text
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BitState {
    Set,
    Clear,
    Mixed,
}

/// The bits set on every item (`all`) and on at least one item (`any`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Summary {
    pub all: u32,
    pub any: u32,
}

impl Summary {
    /// An empty selection, or one whose modes are unknown, has every bit mixed.
    pub fn of(modes: impl IntoIterator<Item = u32>) -> Self {
        let mut summary: Option<Self> = None;
        for mode in modes {
            let mode = mode & ALL;
            let current = summary.get_or_insert(Self {
                all: mode,
                any: mode,
            });
            current.all &= mode;
            current.any |= mode;
        }
        summary.unwrap_or(Self { all: 0, any: ALL })
    }

    pub fn bit(self, bit: u32) -> BitState {
        if self.all & bit != 0 {
            BitState::Set
        } else if self.any & bit != 0 {
            BitState::Mixed
        } else {
            BitState::Clear
        }
    }

    pub fn has_special(self) -> bool {
        self.any & 0o7000 != 0
    }
}

/// The dialog's edits over the selection's initial bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Draft {
    initial: Summary,
    change: ModeChange,
    typed: bool,
}

impl Draft {
    pub fn new(initial: Summary) -> Self {
        Self {
            initial,
            change: ModeChange::default(),
            typed: false,
        }
    }

    pub fn initial(&self) -> Summary {
        self.initial
    }

    /// Only the bits the user changed, or every bit after an octal entry.
    pub fn change(&self) -> ModeChange {
        self.change
    }

    pub fn state(&self, bit: u32) -> BitState {
        if self.change.mask & bit == 0 {
            self.initial.bit(bit)
        } else if self.change.bits & bit != 0 {
            BitState::Set
        } else {
            BitState::Clear
        }
    }

    /// Set becomes clear, and clear or mixed becomes set. A bit that started
    /// mixed returns to mixed after clear, leaving each item's value alone.
    /// Before an octal entry, a bit back at its initial value is unchanged.
    pub fn toggle(&mut self, bit: u32) {
        let initial = self.initial.bit(bit);
        let next = match (self.state(bit), initial) {
            (BitState::Set, _) => BitState::Clear,
            (BitState::Clear, BitState::Mixed) if !self.typed => BitState::Mixed,
            (BitState::Clear | BitState::Mixed, _) => BitState::Set,
        };
        let mut mask = self.change.mask | bit;
        let mut bits = self.change.bits & !bit;
        if next == BitState::Set {
            bits |= bit;
        }
        if !self.typed && next == initial {
            mask &= !bit;
        }
        self.change = ModeChange::new(mask, bits);
    }

    /// An octal entry makes every bit explicit.
    pub fn set_mode(&mut self, mode: u32) {
        self.change = ModeChange::exact(mode);
        self.typed = true;
    }

    pub fn has_mixed(&self) -> bool {
        (0..12).any(|shift| self.state(1 << shift) == BitState::Mixed)
    }

    /// The resulting mode when no bit is mixed.
    pub fn mode(&self) -> Option<u32> {
        (!self.has_mixed()).then(|| self.change.apply(self.initial.all))
    }

    pub fn symbolic(&self) -> String {
        symbolic_with(|bit| match self.state(bit) {
            BitState::Set => Some(true),
            BitState::Clear => Some(false),
            BitState::Mixed => None,
        })
    }
}

/// The result of a permission change over a selection.
#[derive(Debug, Default)]
pub struct ChmodOutcome {
    /// Items examined, changed or already matching.
    pub items: usize,
    /// Symbolic links left alone, selected or found inside.
    pub skipped_symlinks: usize,
    /// Items that could not be changed or folders that could not be listed.
    pub errors: Vec<(PathBuf, String)>,
    pub cancelled: bool,
}

enum Frame {
    Enter {
        path: PathBuf,
        mode: Option<u32>,
        apply: bool,
    },
    Exit {
        path: PathBuf,
        mode: Option<u32>,
    },
}

/// Applies `change` to `paths` and, with a recursive `scope`, inside the
/// selected folders. Symbolic links are never changed or followed, since
/// SETSTAT changes the target. Errors are collected per item and the walk goes
/// on. `cancel` stops it between items.
pub(crate) async fn chmod_tree(
    sftp: &Sftp,
    mut paths: Vec<PathBuf>,
    change: ModeChange,
    scope: Scope,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize) + Send + Sync),
) -> ChmodOutcome {
    let mut outcome = ChmodOutcome::default();
    if scope == Scope::Everything {
        // Paths sort by components, so descendants follow their folder.
        paths.sort();
        paths.dedup_by(|path, parent| path.starts_with(parent));
    }
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            outcome.cancelled = true;
            break;
        }
        let entry = match sftp::stat(sftp, &path).await {
            Ok(entry) => entry,
            Err(error) => {
                outcome.errors.push((path, describe(&error)));
                continue;
            }
        };
        match entry.kind {
            EntryKind::Symlink => outcome.skipped_symlinks += 1,
            EntryKind::Directory if scope.recursive() => {
                walk(
                    sftp,
                    path,
                    entry.mode,
                    change,
                    scope,
                    cancel,
                    progress,
                    &mut outcome,
                )
                .await;
            }
            _ => {
                if let Err(error) = apply(sftp, &path, entry.mode, change).await {
                    outcome.errors.push((path, describe(&error)));
                }
                outcome.items += 1;
                progress(outcome.items);
            }
        }
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn walk(
    sftp: &Sftp,
    root: PathBuf,
    mode: Option<u32>,
    change: ModeChange,
    scope: Scope,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize) + Send + Sync),
    outcome: &mut ChmodOutcome,
) {
    let mut stack = vec![Frame::Enter {
        path: root,
        mode,
        apply: scope.selected_folders(),
    }];
    while let Some(frame) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            outcome.cancelled = true;
            return;
        }
        let (path, mode, mut apply_folder) = match frame {
            Frame::Exit { path, mode } => {
                // A folder changes after its contents, so removing read or
                // execute from folders does not stop the walk.
                if let Err(error) = apply(sftp, &path, mode, change).await {
                    outcome.errors.push((path, describe(&error)));
                }
                outcome.items += 1;
                progress(outcome.items);
                continue;
            }
            Frame::Enter { path, mode, apply } => (path, mode, apply),
        };
        let mut listing = sftp::read_dir(sftp, &path).await;
        if listing.is_err() && apply_folder {
            // The change may be what makes the folder readable.
            let applied = apply(sftp, &path, mode, change).await;
            outcome.items += 1;
            progress(outcome.items);
            match applied {
                Ok(()) => listing = sftp::read_dir(sftp, &path).await,
                Err(error) => {
                    outcome.errors.push((path, describe(&error)));
                    continue;
                }
            }
            apply_folder = false;
        }
        let entries = match listing {
            Ok(entries) => entries,
            Err(error) => {
                outcome.errors.push((path, describe(&error)));
                continue;
            }
        };
        if apply_folder {
            stack.push(Frame::Exit {
                path: path.clone(),
                mode,
            });
        }
        let mut files = Vec::new();
        for entry in entries {
            let child = crate::path::join_remote(&path, &entry.name);
            match entry.kind {
                EntryKind::Symlink => outcome.skipped_symlinks += 1,
                EntryKind::Directory => stack.push(Frame::Enter {
                    path: child,
                    mode: entry.mode,
                    apply: scope.inside_folders(),
                }),
                _ if scope.inside_files() => files.push((child, entry.mode)),
                _ => {}
            }
        }
        for batch in files.chunks(BATCH) {
            if cancel.load(Ordering::Relaxed) {
                outcome.cancelled = true;
                return;
            }
            let results = sftp::join_batch(
                batch
                    .iter()
                    .map(|(path, mode)| apply(sftp, path, *mode, change)),
            )
            .await;
            for ((path, _), result) in batch.iter().zip(results) {
                if let Err(error) = result {
                    outcome.errors.push((path.clone(), describe(&error)));
                }
            }
            outcome.items += batch.len();
            progress(outcome.items);
        }
    }
}

/// Changes one item. Without a known mode, a partial change stats it first;
/// an unchanged mode sends nothing.
async fn apply(
    sftp: &Sftp,
    path: &Path,
    mode: Option<u32>,
    change: ModeChange,
) -> Result<(), Error> {
    let old =
        match mode {
            Some(mode) => mode & ALL,
            None if change.mask == ALL => !change.bits & ALL,
            None => {
                sftp::stat(sftp, path).await?.mode.ok_or_else(|| {
                    Error::Sftp("The server did not report the permissions".into())
                })? & ALL
            }
        };
    let new = change.apply(old);
    if new == old {
        return Ok(());
    }
    sftp::chmod(sftp, path, new).await
}

fn describe(error: &Error) -> String {
    match error {
        Error::Io(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            "Operation not permitted".into()
        }
        Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "No such file or folder".into()
        }
        error => error.to_string().replace('\n', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_keeps_bits_outside_its_mask() {
        let clear_others_write = ModeChange::new(0o002, 0);
        assert_eq!(clear_others_write.apply(0o40777), 0o775);
        assert_eq!(clear_others_write.apply(0o100666), 0o664);
        assert_eq!(clear_others_write.apply(0o755), 0o755);
        let set_group_write = ModeChange::new(0o020, 0o020);
        assert_eq!(set_group_write.apply(0o644), 0o664);
        assert_eq!(set_group_write.apply(0o2755), 0o2775);
        assert_eq!(ModeChange::exact(0o750).apply(0o4777), 0o750);
        assert_eq!(ModeChange::new(0o070, 0o777).bits, 0o070);
        assert!(ModeChange::default().is_empty());
    }

    #[test]
    fn parses_three_or_four_octal_digits() {
        assert_eq!(parse_octal("755"), Some(0o755));
        assert_eq!(parse_octal(" 644 "), Some(0o644));
        assert_eq!(parse_octal("0755"), Some(0o755));
        assert_eq!(parse_octal("2775"), Some(0o2775));
        assert_eq!(parse_octal("7777"), Some(0o7777));
        for invalid in [
            "", "7", "75", "75a", "758", "12345", "-755", "+755", "0o755",
        ] {
            assert_eq!(parse_octal(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn formats_octal_with_a_fourth_digit_only_for_special_bits() {
        assert_eq!(octal(0o100644), "644");
        assert_eq!(octal(0o7), "007");
        assert_eq!(octal(0o41777), "1777");
        assert_eq!(octal(0o4755), "4755");
    }

    #[test]
    fn renders_symbolic_modes_with_special_bits() {
        assert_eq!(symbolic(0o755), "rwxr-xr-x");
        assert_eq!(symbolic(0o640), "rw-r-----");
        assert_eq!(symbolic(0o4755), "rwsr-xr-x");
        assert_eq!(symbolic(0o4644), "rwSr--r--");
        assert_eq!(symbolic(0o2775), "rwxrwsr-x");
        assert_eq!(symbolic(0o2764), "rwxrwSr--");
        assert_eq!(symbolic(0o1777), "rwxrwxrwt");
        assert_eq!(symbolic(0o1776), "rwxrwxrwT");
        assert_eq!(symbolic(0o7000), "--S--S--T");
    }

    #[test]
    fn summarises_mixed_bits() {
        let summary = Summary::of([0o755, 0o644]);
        assert_eq!(summary.bit(0o400), BitState::Set);
        assert_eq!(summary.bit(0o100), BitState::Mixed);
        assert_eq!(summary.bit(0o002), BitState::Clear);
        assert!(!summary.has_special());
        assert!(Summary::of([0o644, 0o1777]).has_special());
        assert_eq!(Summary::of([]).bit(0o400), BitState::Mixed);
    }

    #[test]
    fn toggles_only_change_bits_the_user_touched() {
        let mut draft = Draft::new(Summary::of([0o755, 0o644]));
        assert!(draft.has_mixed());
        assert_eq!(draft.mode(), None);
        assert_eq!(draft.symbolic(), "rw?r-?r-?");
        draft.toggle(0o002);
        assert_eq!(draft.state(0o002), BitState::Set);
        assert_eq!(draft.change(), ModeChange::new(0o002, 0o002));
        draft.toggle(0o002);
        assert_eq!(draft.state(0o002), BitState::Clear);
        assert!(draft.change().is_empty(), "back at its initial value");

        // A mixed bit cycles through set and clear back to mixed.
        draft.toggle(0o100);
        assert_eq!(draft.state(0o100), BitState::Set);
        draft.toggle(0o100);
        assert_eq!(draft.state(0o100), BitState::Clear);
        assert_eq!(draft.change(), ModeChange::new(0o100, 0));
        draft.toggle(0o100);
        assert_eq!(draft.state(0o100), BitState::Mixed);
        assert!(draft.change().is_empty());

        // Each item keeps its own value for the bits nobody touched.
        draft.toggle(0o020);
        let change = draft.change();
        assert_eq!(change.apply(0o755), 0o775);
        assert_eq!(change.apply(0o644), 0o664);
    }

    #[test]
    fn an_octal_entry_makes_every_bit_explicit() {
        let mut draft = Draft::new(Summary::of([0o755, 0o644]));
        draft.set_mode(0o750);
        assert!(!draft.has_mixed());
        assert_eq!(draft.mode(), Some(0o750));
        assert_eq!(draft.change(), ModeChange::exact(0o750));
        assert_eq!(draft.symbolic(), "rwxr-x---");
        // Toggling after typing keeps every bit explicit, even at its start value.
        draft.toggle(0o400);
        draft.toggle(0o400);
        assert_eq!(draft.change(), ModeChange::exact(0o750));
        draft.toggle(0o100);
        draft.toggle(0o100);
        assert_eq!(draft.state(0o100), BitState::Set);
    }

    #[test]
    fn a_single_item_draft_reports_its_mode() {
        let mut draft = Draft::new(Summary::of([0o100644]));
        assert_eq!(draft.mode(), Some(0o644));
        draft.toggle(SETGID);
        assert_eq!(draft.mode(), Some(0o2644));
        assert_eq!(draft.symbolic(), "rw-r-Sr--");
    }
}
