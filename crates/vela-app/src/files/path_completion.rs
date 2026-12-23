//! Pure path-bar completion rules, shared by local and SFTP panes.
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub parent: PathBuf,
    pub head: String,
    pub prefix: String,
}

pub fn resolve(root: &Path, text: &str, remote: bool) -> PathBuf {
    let path = Path::new(text);
    if remote {
        vela_core::path::remote(&if vela_core::path::is_remote_absolute(path) {
            path.to_owned()
        } else {
            root.join(path)
        })
        .into_owned()
    } else {
        root.join(path)
    }
}

pub fn parse(root: &Path, text: &str, remote: bool) -> Option<Query> {
    if text.is_empty() {
        return None;
    }
    let split = text
        .rfind(|ch| ch == '/' || (!remote && cfg!(windows) && ch == '\\'))
        .map_or(0, |index| index + 1);
    let (head, prefix) = text.split_at(split);
    Some(Query {
        parent: resolve(root, head, remote),
        head: head.into(),
        prefix: prefix.into(),
    })
}

pub fn matches(query: &Query, entries: &[(String, bool)], hidden: bool) -> Vec<String> {
    let prefix = query.prefix.to_lowercase();
    let mut names: Vec<_> = entries
        .iter()
        .filter(|(name, directory)| {
            *directory
                && (hidden || query.prefix.starts_with('.') || !name.starts_with('.'))
                && name.to_lowercase().starts_with(&prefix)
                && name != &query.prefix
        })
        .map(|(name, _)| name.clone())
        .collect();
    names.sort_by_key(|name| {
        (
            !name.starts_with(&query.prefix),
            name.to_lowercase(),
            name.clone(),
        )
    });
    names
}

pub fn highlight(current: Option<usize>, len: usize, down: bool) -> Option<usize> {
    if len == 0 {
        None
    } else {
        Some(match current {
            None => {
                if down {
                    0
                } else {
                    len - 1
                }
            }
            Some(index) => {
                if down {
                    (index + 1) % len
                } else {
                    (index + len - 1) % len
                }
            }
        })
    }
}

pub fn accept(query: &Query, name: &str) -> String {
    format!("{}{name}/", query.head)
}

pub fn complete(query: &Query, names: &[String]) -> Option<String> {
    let first = names.first()?;
    if names.len() == 1 {
        return Some(accept(query, first));
    }
    let common: String = first
        .chars()
        .enumerate()
        .take_while(|(index, ch)| {
            names.iter().all(|name| {
                name.chars()
                    .nth(*index)
                    .is_some_and(|other| other.to_lowercase().eq(ch.to_lowercase()))
            })
        })
        .map(|(_, ch)| ch)
        .collect();
    if common.chars().count() <= query.prefix.chars().count() {
        return None;
    }
    Some(format!("{}{common}", query.head))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_local_and_remote() {
        for remote in [false, true] {
            let root = Path::new("/home/user");
            assert_eq!(parse(root, "", remote), None);
            let q = parse(root, "docs/Ch", remote).unwrap();
            assert_eq!(q.parent, Path::new("/home/user/docs/"));
            assert_eq!(q.prefix, "Ch");
            assert_eq!(
                parse(root, "/etc/", remote).unwrap().parent,
                Path::new("/etc")
            );
            assert_eq!(parse(root, "~", remote).unwrap().prefix, "~");
            assert_eq!(accept(&q, "Chapter"), "docs/Chapter/");
        }
    }
    #[test]
    fn directory_hidden_order_and_exact_rules() {
        let q = parse(Path::new("/"), "d", true).unwrap();
        let entries = ["Documents", "docs", "data", "d", ".dot"].map(|s| (s.into(), true));
        assert_eq!(matches(&q, &entries, false), ["data", "docs", "Documents"]);
        let q = parse(Path::new("/"), "/", true).unwrap();
        assert_eq!(
            matches(&q, &[("file".into(), false), (".dot".into(), true)], false).len(),
            0
        );
        assert_eq!(matches(&q, &entries, true).len(), 5);
        let q = parse(Path::new("/"), ".", true).unwrap();
        assert_eq!(matches(&q, &entries, false), [".dot"]);
    }
    #[test]
    fn completion_and_selection() {
        let q = parse(Path::new("/"), "do", true).unwrap();
        assert_eq!(
            complete(&q, &["Documents".into(), "documentary".into()]),
            Some("Document".into())
        );
        assert_eq!(complete(&q, &["docs".into()]), Some("docs/".into()));
        assert_eq!(complete(&q, &[]), None);
        assert_eq!(highlight(None, 3, true), Some(0));
        assert_eq!(highlight(None, 3, false), Some(2));
        assert_eq!(highlight(Some(2), 3, true), Some(0));
        assert_eq!(highlight(Some(0), 3, false), Some(2));
        assert_eq!(highlight(None, 0, true), None);
    }
}
