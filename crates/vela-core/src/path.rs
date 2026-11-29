use std::{
    borrow::Cow,
    path::{MAIN_SEPARATOR_STR, Path},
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
