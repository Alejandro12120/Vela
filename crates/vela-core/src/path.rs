use std::{
    borrow::Cow,
    ffi::OsStr,
    path::{MAIN_SEPARATOR_STR, Path, PathBuf},
};

/// A remote path as the SFTP server expects it. Remote paths are POSIX, but
/// `Path::join` on Windows inserts `\`, so Windows sends `/` instead. Unix
/// paths are passed through unchanged, as `\` is an ordinary filename byte.
pub fn remote(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && text.contains('\\')
    {
        return Cow::Owned(std::path::PathBuf::from(text.replace('\\', "/")));
    }
    Cow::Borrowed(path)
}

/// `base` plus `name` as a remote POSIX path. `Path::join` inserts `\` on
/// Windows, which would reach the user's remote shell, so every remote path is
/// built here. Unix behaves exactly like `Path::join`.
pub fn join_remote(base: &Path, name: impl AsRef<Path>) -> PathBuf {
    remote(&base.join(name)).into_owned()
}

/// `path` with its last component replaced, as a remote POSIX path.
pub fn with_file_name_remote(path: &Path, name: impl AsRef<OsStr>) -> PathBuf {
    remote(&path.with_file_name(name)).into_owned()
}

/// A remote path as text for display, the clipboard and shell commands:
/// always `/`-separated on Windows, untouched on Unix.
pub fn remote_text(path: &Path) -> Cow<'_, str> {
    #[cfg(windows)]
    if let Some(text) = path.to_str()
        && text.contains('\\')
    {
        return Cow::Owned(text.replace('\\', "/"));
    }
    path.to_string_lossy()
}

/// Like `remote_text`, but `None` when the path isn't valid UTF-8, for text
/// that must reach a shell unchanged.
pub fn remote_str(path: &Path) -> Option<Cow<'_, str>> {
    path.to_str().map(|text| {
        #[cfg(windows)]
        if text.contains('\\') {
            return Cow::Owned(text.replace('\\', "/"));
        }
        Cow::Borrowed(text)
    })
}

/// Whether a remote POSIX path starts at `/`. On Windows `is_absolute` also
/// wants a drive letter, which a remote path never has.
pub fn is_remote_absolute(path: &Path) -> bool {
    path.has_root()
}

/// Separators recognized in displayed paths. Windows also accepts `/`.
fn is_separator(ch: char) -> bool {
    ch == '/' || (cfg!(windows) && ch == '\\')
}

/// A path shortened for a settings row: `$HOME` becomes `~`, and an overlong
/// path keeps its leading components and its file name with `…` in between.
pub fn abbreviate_path(path: &Path, max_chars: usize) -> String {
    let sep = MAIN_SEPARATOR_STR;
    let mut text = path.to_string_lossy().into_owned();
    if let Some(home) = std::env::home_dir() {
        let home = home.to_string_lossy();
        if let Some(rest) = text.strip_prefix(home.as_ref())
            && (rest.is_empty() || rest.starts_with(is_separator))
        {
            text = format!("~{rest}");
        }
    }
    if text.chars().count() <= max_chars {
        return text;
    }
    let parts: Vec<&str> = text
        .split(is_separator)
        .filter(|part| !part.is_empty())
        .collect();
    let Some(file) = parts.last() else {
        return text;
    };
    // A UNC or device path such as `\\.\pipe\name` keeps both leading separators.
    let root = if cfg!(windows) {
        &text[..text.len() - text.trim_start_matches(is_separator).len()]
    } else if text.starts_with('/') {
        "/"
    } else {
        ""
    };
    let head = format!(
        "{root}{}",
        parts.iter().take(3).copied().collect::<Vec<_>>().join(sep)
    );
    let shortened = format!("{head}{sep}…{sep}{file}");
    if shortened.chars().count() <= max_chars {
        return shortened;
    }
    let head = format!("{root}{}", parts.first().copied().unwrap_or("~"));
    let ellipsis = format!("{sep}…{sep}");
    let budget = max_chars.saturating_sub(ellipsis.chars().count());
    let head_budget = budget / 2;
    let tail_budget = budget - head_budget;
    let head: String = head.chars().take(head_budget).collect();
    let tail: String = file.chars().take(tail_budget).collect();
    format!("{head}{ellipsis}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_paths_are_untouched() {
        let path = Path::new("/tmp/corta");
        assert_eq!(abbreviate_path(path, 52), "/tmp/corta");
    }

    #[test]
    fn remote_join_uses_posix_separators() {
        assert_eq!(
            join_remote(Path::new("/home/user"), "project"),
            Path::new("/home/user/project")
        );
        assert_eq!(join_remote(Path::new("/"), "etc"), Path::new("/etc"));
        assert_eq!(
            join_remote(Path::new("/home/user/"), "a/b"),
            Path::new("/home/user/a/b")
        );
        assert_eq!(
            join_remote(Path::new("/home/user"), "/etc"),
            Path::new("/etc")
        );
        assert_eq!(
            with_file_name_remote(Path::new("/home/user/a.txt"), "a (1).txt"),
            Path::new("/home/user/a (1).txt")
        );
        assert_eq!(
            remote_text(&join_remote(Path::new("/home/user"), "project")),
            "/home/user/project"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unix_remote_paths_keep_backslashes() {
        let path = Path::new(r"/home/we\ird/na\me");
        assert_eq!(remote(path), path);
        assert_eq!(remote_text(path), r"/home/we\ird/na\me");
        assert_eq!(
            join_remote(Path::new("/tmp"), r"a\b"),
            Path::new(r"/tmp/a\b")
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_remote_paths_never_contain_backslashes() {
        // The bug: `Path::join` produces `/home\user\project` on Windows.
        assert_eq!(
            Path::new("/home").join("user").to_str(),
            Some(r"/home\user")
        );
        let joined = join_remote(Path::new("/home"), "user");
        assert_eq!(joined.to_str(), Some("/home/user"));
        let nested = join_remote(&joined, r"project\src");
        assert_eq!(nested.to_str(), Some("/home/user/project/src"));
        assert_eq!(
            with_file_name_remote(&nested, "lib").to_str(),
            Some("/home/user/project/lib")
        );
        assert_eq!(
            remote_text(Path::new(r"/home\user\project")),
            "/home/user/project"
        );
        assert_eq!(join_remote(Path::new("/"), "etc").to_str(), Some("/etc"));
        assert_eq!(
            remote_str(Path::new(r"/home\user")).as_deref(),
            Some("/home/user")
        );
        assert!(is_remote_absolute(&joined));
    }

    #[cfg(unix)]
    #[test]
    fn home_is_replaced_before_shortening() {
        let home = std::env::home_dir().unwrap();
        let path = home.join("carpeta/archivo.txt");
        assert_eq!(abbreviate_path(&path, 52), "~/carpeta/archivo.txt");
    }

    #[cfg(unix)]
    #[test]
    fn long_paths_keep_the_head_and_the_file_name() {
        let path = Path::new("/var/Library/Containers/grupo/.bitwarden-ssh-agent.sock");
        let result = abbreviate_path(path, 52);
        assert!(result.starts_with("/var/Library/Containers/…"), "{result}");
        assert!(result.ends_with("/.bitwarden-ssh-agent.sock"), "{result}");
        assert!(result.chars().count() <= 52);
    }

    #[test]
    fn non_home_paths_still_fit_the_limit() {
        let path = Path::new("/var/lib/una/carpeta/muy/larga/con/un/archivo.txt");
        let result = abbreviate_path(path, 20);
        assert!(result.contains('…'));
        assert!(result.chars().count() <= 20, "{result}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_split_on_both_separators() {
        let home = std::env::home_dir().unwrap();
        assert_eq!(
            abbreviate_path(&home.join(r"carpeta\archivo.txt"), 52),
            r"~\carpeta\archivo.txt"
        );
        let result = abbreviate_path(
            Path::new(r"C:\Users\alguien\AppData/Roaming/muy/larga/agente.sock"),
            40,
        );
        assert_eq!(result, r"C:\Users\alguien\…\agente.sock");
        let pipe = abbreviate_path(
            Path::new(r"\\.\pipe\openssh-ssh-agent-con-un-nombre-largo"),
            30,
        );
        assert!(pipe.starts_with(r"\\."), "{pipe}");
        assert!(pipe.chars().count() <= 30, "{pipe}");
    }
}
