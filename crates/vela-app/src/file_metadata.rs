use std::{
    borrow::Cow,
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::SharedString;
use vela_core::{Entry, EntryKind};

const EMPTY: &str = "—";

pub fn size(entry: &Entry) -> Cow<'static, str> {
    let Some(bytes) = entry.size.filter(|_| !entry.is_directory()) else {
        return EMPTY.into();
    };
    format_size(bytes).into()
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    for unit in ["kB", "MB", "GB", "TB", "PB", "EB"] {
        value /= 1000.;
        if value < 999.95 || unit == "EB" {
            let number = format!("{value:.1}");
            return format!("{} {unit}", number.strip_suffix(".0").unwrap_or(&number));
        }
    }
    unreachable!()
}

fn local_time(time: SystemTime) -> Option<libc::tm> {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_secs()).ok()?,
        Err(error) => {
            let duration = error.duration();
            -i64::try_from(duration.as_secs()).ok()? - i64::from(duration.subsec_nanos() != 0)
        }
    };
    let mut local = std::mem::MaybeUninit::uninit();
    // localtime_r writes the complete tm when it returns a non-null pointer.
    #[cfg(unix)]
    unsafe {
        (!libc::localtime_r(&seconds, local.as_mut_ptr()).is_null()).then(|| local.assume_init())
    }
    // The CRT's _localtime64_s writes the complete tm when it returns 0.
    #[cfg(windows)]
    unsafe {
        (libc::localtime_s(local.as_mut_ptr(), &seconds) == 0).then(|| local.assume_init())
    }
}

pub fn clock(time: SystemTime) -> String {
    local_time(time).map_or_else(
        || EMPTY.into(),
        |time| format!("{:02}:{:02}", time.tm_hour, time.tm_min),
    )
}

#[derive(Clone, Copy)]
pub struct CalendarDay {
    today: Option<(i32, i32)>,
    yesterday: Option<(i32, i32)>,
}

impl From<SystemTime> for CalendarDay {
    fn from(now: SystemTime) -> Self {
        let today = local_time(now).map(|time| (time.tm_year, time.tm_yday));
        let yesterday = today.map(|(year, day)| {
            if day == 0 {
                let previous = year + 1899;
                let leap = previous % 4 == 0 && (previous % 100 != 0 || previous % 400 == 0);
                (year - 1, 364 + i32::from(leap))
            } else {
                (year, day - 1)
            }
        });
        Self { today, yesterday }
    }
}

#[derive(Clone)]
pub struct Modified {
    day: (i32, i32),
    full: SharedString,
    labels: std::sync::Arc<ModifiedLabels>,
}

struct ModifiedLabels {
    today: SharedString,
    yesterday: SharedString,
}

impl Modified {
    pub fn new(time: SystemTime) -> Option<Self> {
        let time = local_time(time)?;
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let clock = format!("{:02}:{:02}", time.tm_hour, time.tm_min);
        Some(Self {
            day: (time.tm_year, time.tm_yday),
            full: format!(
                "{day} {month} {year}, {clock}",
                day = time.tm_mday,
                month = months[time.tm_mon as usize],
                year = time.tm_year + 1900
            )
            .into(),
            labels: std::sync::Arc::new(ModifiedLabels {
                today: format!("Today, {clock}").into(),
                yesterday: format!("Yesterday, {clock}").into(),
            }),
        })
    }

    pub fn text(&self, today: CalendarDay) -> SharedString {
        if today.today == Some(self.day) {
            self.labels.today.clone()
        } else if today.yesterday == Some(self.day) {
            self.labels.yesterday.clone()
        } else {
            self.full.clone()
        }
    }
}

pub fn modified(time: Option<SystemTime>, today: CalendarDay) -> SharedString {
    time.and_then(Modified::new)
        .map_or_else(|| EMPTY.into(), |time| time.text(today))
}

#[cfg_attr(not(test), allow(dead_code))] // Retained formatter API; prepared rows use the shared variant.
pub fn permissions(entry: &Entry) -> Cow<'static, str> {
    let Some(mode) = entry.mode else {
        return EMPTY.into();
    };
    let prefix = match entry.kind {
        EntryKind::Directory => 'd',
        EntryKind::Symlink => 'l',
        EntryKind::File => '-',
        EntryKind::Other => match mode & 0o170000 {
            0o010000 => 'p',
            0o140000 => 's',
            0o020000 => 'c',
            0o060000 => 'b',
            _ => '?',
        },
    };
    let mut text = String::with_capacity(10);
    text.push(prefix);
    for (shift, special, marker) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let flags = mode >> shift;
        text.push(if flags & 4 != 0 { 'r' } else { '-' });
        text.push(if flags & 2 != 0 { 'w' } else { '-' });
        text.push(match (mode & special != 0, flags & 1 != 0) {
            (true, true) => marker,
            (true, false) => marker.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    }
    text.into()
}

// Format small metadata labels on the stack, then allocate only their shared storage.
struct Label {
    bytes: [u8; 32],
    len: usize,
}

impl std::fmt::Write for Label {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.len + text.len();
        let destination = self.bytes.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        destination.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl Label {
    fn new() -> Self {
        Self {
            bytes: [0; 32],
            len: 0,
        }
    }
    fn shared(&self) -> SharedString {
        SharedString::new(std::str::from_utf8(&self.bytes[..self.len]).expect("formatted UTF-8"))
    }
}

pub fn size_shared(entry: &Entry) -> SharedString {
    use std::fmt::Write;
    let Some(bytes) = entry.size.filter(|_| !entry.is_directory()) else {
        return EMPTY.into();
    };
    if bytes == 0 {
        return SharedString::new_static("0 B");
    }
    let mut label = Label::new();
    if bytes < 1000 {
        write!(label, "{bytes} B").expect("size fits label");
    } else {
        let mut value = bytes as f64;
        for unit in ["kB", "MB", "GB", "TB", "PB", "EB"] {
            value /= 1000.;
            if value < 999.95 || unit == "EB" {
                write!(label, "{value:.1}").expect("size fits label");
                if label.bytes[..label.len].ends_with(b".0") {
                    label.len -= 2;
                }
                write!(label, " {unit}").expect("size fits label");
                break;
            }
        }
    }
    label.shared()
}

/// `owner:group` for the Owner column: names when the listing gave them,
/// otherwise numeric ids, `?` for a missing half and `—` when both are missing.
pub fn owner_shared(entry: &Entry) -> SharedString {
    fn part(name: Option<&str>, id: Option<u32>) -> Option<Cow<'_, str>> {
        name.map(Cow::Borrowed)
            .or_else(|| id.map(|id| id.to_string().into()))
    }
    let owner = part(entry.owner_name.as_deref(), entry.uid);
    let group = part(entry.group_name.as_deref(), entry.gid);
    if owner.is_none() && group.is_none() {
        return EMPTY.into();
    }
    format!(
        "{}:{}",
        owner.as_deref().unwrap_or("?"),
        group.as_deref().unwrap_or("?")
    )
    .into()
}

pub fn permissions_shared(entry: &Entry) -> SharedString {
    let Some(mode) = entry.mode else {
        return EMPTY.into();
    };
    let common = match (entry.kind, mode & 0o7777) {
        (EntryKind::File, 0o644) => Some("-rw-r--r--"),
        (EntryKind::File, 0o755) => Some("-rwxr-xr-x"),
        (EntryKind::Directory, 0o755) => Some("drwxr-xr-x"),
        (EntryKind::File, 0o600) => Some("-rw-------"),
        (EntryKind::Directory, 0o700) => Some("drwx------"),
        (EntryKind::File, 0o664) => Some("-rw-rw-r--"),
        (EntryKind::Directory, 0o775) => Some("drwxrwxr-x"),
        _ => None,
    };
    if let Some(text) = common {
        return SharedString::new_static(text);
    }
    let mut text = [b'-'; 10];
    text[0] = match entry.kind {
        EntryKind::Directory => b'd',
        EntryKind::Symlink => b'l',
        EntryKind::File => b'-',
        EntryKind::Other => match mode & 0o170000 {
            0o010000 => b'p',
            0o140000 => b's',
            0o020000 => b'c',
            0o060000 => b'b',
            _ => b'?',
        },
    };
    for (index, (shift, special, marker)) in
        [(6, 0o4000, b's'), (3, 0o2000, b's'), (0, 0o1000, b't')]
            .into_iter()
            .enumerate()
    {
        let flags = mode >> shift;
        text[1 + index * 3] = if flags & 4 != 0 { b'r' } else { b'-' };
        text[2 + index * 3] = if flags & 2 != 0 { b'w' } else { b'-' };
        text[3 + index * 3] = match (mode & special != 0, flags & 1 != 0) {
            (true, true) => marker,
            (true, false) => marker.to_ascii_uppercase(),
            (false, true) => b'x',
            (false, false) => b'-',
        };
    }
    SharedString::new(std::str::from_utf8(&text).expect("ASCII permissions"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_labels_match_existing_formatters() {
        let mut entry = Entry {
            name: "file".into(),
            kind: EntryKind::File,
            symlink_target_kind: None,
            size: None,
            mode: None,
            uid: None,
            gid: None,
            owner_name: None,
            group_name: None,
            mtime: None,
        };
        for bytes in [0, 1, 999, 1000, 1050, 999_949, 999_950, 1_000_000, u64::MAX] {
            entry.size = Some(bytes);
            assert_eq!(size_shared(&entry).as_str(), size(&entry));
        }
        for kind in [
            EntryKind::File,
            EntryKind::Directory,
            EntryKind::Symlink,
            EntryKind::Other,
        ] {
            entry.kind = kind;
            for mode in 0..=0o7777 {
                entry.mode = Some(mode);
                assert_eq!(permissions_shared(&entry).as_str(), permissions(&entry));
            }
        }
    }

    #[test]
    fn formats_decimal_size_missing_values_and_directory_modes() {
        let mut entry = Entry {
            name: "archivo".into(),
            kind: EntryKind::File,
            symlink_target_kind: None,
            size: Some(1_200_000),
            mtime: None,
            mode: Some(0o4644),
            uid: None,
            gid: None,
            owner_name: None,
            group_name: None,
        };
        assert_eq!(size(&entry), "1.2 MB");
        assert_eq!(permissions(&entry), "-rwSr--r--");
        entry.kind = EntryKind::Directory;
        entry.mode = Some(0o1755);
        assert_eq!(size(&entry), "—");
        assert_eq!(permissions(&entry), "drwxr-xr-t");
    }

    #[test]
    fn uses_calendar_days_for_today_and_yesterday() {
        use std::time::Duration;

        // January 1 at noon, far from a DST change. Test with the machine's
        // configured local time, including zones where midnight falls on UTC.
        let start = UNIX_EPOCH + Duration::from_secs(1_767_268_800);
        let today = Modified::new(start).unwrap().text(start.into());
        let previous = start - Duration::from_secs(86_400);
        assert!(today.starts_with("Today, "));
        assert!(
            Modified::new(previous)
                .unwrap()
                .text(start.into())
                .starts_with("Yesterday, ")
        );
    }
}
