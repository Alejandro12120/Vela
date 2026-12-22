//! The text of the live views: elided values, times, warnings and the activity
//! filter.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::broker::{Activity, Status};

/// Which rows of the activity list are shown.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Approved,
    Blocked,
    Rollback,
}

impl Filter {
    pub fn matches(self, row: &Activity) -> bool {
        match self {
            Self::All => true,
            Self::Approved => matches!(
                row.status,
                Status::Auto | Status::Approved | Status::Reverted
            ),
            Self::Blocked => matches!(row.status, Status::Blocked | Status::Denied),
            Self::Rollback => row.backup_id.is_some(),
        }
    }
}

/// The short label of a policy warning.
pub fn warning_label(warning: &str) -> String {
    let label = if warning.starts_with("OutOfScopePath") {
        let reason = warning
            .rsplit_once(r#", reason: ""#)
            .and_then(|(_, reason)| reason.strip_suffix(r#"" }"#));
        match reason {
            Some(vela_mcp::path::EMPTY_REMOTE_SCOPE_REASON) => "No allowed folders on this server",
            Some(vela_mcp::path::EMPTY_LOCAL_SCOPE_REASON) => "No allowed local folders",
            _ => "Path outside allowed folders",
        }
    } else if warning.contains("ContainsSudo") {
        "Uses sudo"
    } else if warning.contains("ShellChaining") {
        "Chains shell commands"
    } else if warning.contains("Redirection") {
        "Redirects input or output"
    } else if warning.contains("Subshell") {
        "Subshell"
    } else if warning.starts_with("FileExceedsRollbackLimit") {
        "Exceeds the backup limit"
    } else {
        warning
    };
    short(label, 48)
}

pub fn countdown(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub fn local_time(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as libc::time_t;
    let mut time = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: localtime_r writes a tm to a valid out pointer on success.
    unsafe {
        #[cfg(unix)]
        let failed = libc::localtime_r(&seconds, time.as_mut_ptr()).is_null();
        #[cfg(windows)]
        let failed = libc::localtime_s(time.as_mut_ptr(), &seconds) != 0;
        if failed {
            return "—".into();
        }
        let time = time.assume_init();
        format!("{:02}:{:02}:{:02}", time.tm_hour, time.tm_min, time.tm_sec)
    }
}

/// Keeps the start and the end of a long path, where the destination and the
/// file name are, and elides the middle.
pub fn middle(value: &str, max: usize) -> String {
    let count = value.chars().count();
    if count <= max {
        return value.to_owned();
    }
    let tail = max * 11 / 20;
    let head = max - tail - 1;
    let start: String = value.chars().take(head).collect();
    let end: String = value.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

pub fn short(value: &str, max: usize) -> String {
    let mut chars = value.chars();
    let mut output: String = chars
        .by_ref()
        .take(max)
        .map(|character| {
            if character.is_control()
                || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                ' '
            } else {
                character
            }
        })
        .collect();
    if chars.next().is_some() {
        output.push('…');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_keep_their_start_and_end() {
        assert_eq!(middle("/srv/short", 64), "/srv/short");
        let path = format!("/home/{}final-name.tar.gz", "directory/".repeat(30));
        let shown = middle(&path, 64);
        assert_eq!(shown.chars().count(), 64);
        assert!(shown.starts_with("/home/directory/"));
        assert!(shown.ends_with("final-name.tar.gz"));
        assert!(shown.contains('…'));
    }

    #[test]
    fn out_of_scope_warning_explains_an_empty_folder_scope() {
        use vela_mcp::path::{PathAccess, check_local_path, check_remote_path};

        let path = "/home/ContainsSudo";
        let local_path = if cfg!(windows) {
            r"C:\Users\ContainsSudo"
        } else {
            path
        };
        let warning = |access| {
            let PathAccess::OutsideScope { reason } = access else {
                panic!("expected an out of scope path");
            };
            format!(
                "{:?}",
                vela_mcp::PolicyWarning::OutOfScopePath {
                    path: path.into(),
                    reason,
                }
            )
        };
        assert_eq!(
            warning_label(&warning(check_remote_path(path, None, &[], &[]))),
            "No allowed folders on this server"
        );
        assert_eq!(
            warning_label(&warning(check_local_path(
                local_path,
                None,
                None,
                None,
                &[]
            ))),
            "No allowed local folders"
        );
        assert_eq!(
            warning_label(&warning(check_remote_path(
                path,
                None,
                &["/srv/**".into()],
                &[]
            ))),
            "Path outside allowed folders"
        );
    }
}
