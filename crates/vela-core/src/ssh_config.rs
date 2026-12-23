//! The hosts of the user's OpenSSH configuration, to offer them as servers.
//!
//! It only reads files. `ssh -G` would resolve every option, but it runs the
//! commands of `Match exec`, so the few values shown are parsed here instead,
//! and `Match` blocks are skipped. The connection itself goes through the
//! alias, for `ssh` to apply the whole configuration.

use std::{
    collections::HashSet,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{Auth, config::Server};

const MAX_FILE: u64 = 1 << 20;
const MAX_TOTAL: u64 = 4 << 20;
const MAX_FILES: usize = 256;
/// OpenSSH's own limit for nested includes.
const MAX_DEPTH: usize = 16;
/// Entries read from one folder to expand an `Include`.
const MAX_FOLDER: usize = 4096;
const MAX_HOSTS: usize = 500;
/// Pattern comparisons spent on resolving the hosts.
const MAX_WORK: usize = 20_000_000;

/// A `Host` name without wildcards, and what the configuration sets for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub alias: String,
    pub host_name: Option<String>,
    /// The local user name when the configuration sets none, as `ssh` does.
    pub user: String,
    pub port: u16,
}

impl Host {
    /// Where the host really is, for display.
    pub fn address(&self) -> String {
        let host = self.host_name.as_deref().unwrap_or(&self.alias);
        format!("{}@{host}", self.user)
    }

    /// A server that connects through the alias, so that `ssh` applies the
    /// host's keys, jumps and everything else. It has no id yet.
    pub fn server(&self) -> Server {
        Server {
            id: String::new(),
            name: self.alias.clone(),
            host: self.alias.clone(),
            port: self.port,
            user: self.user.clone(),
            auth: Auth::SshConfig {
                user: self.user.clone(),
                port: self.port,
            },
            initial_remote_path: None,
            pinned: false,
            icon: None,
        }
    }
}

/// `~/.ssh/config`.
pub fn default_path() -> Option<PathBuf> {
    env::home_dir().map(|home| home.join(".ssh").join("config"))
}

/// The hosts of `config` in the order they appear. `home` is what `~` means
/// in an `Include`; a relative one starts at the folder of `config`. What
/// can't be read is left out.
pub fn hosts(config: &Path, home: &Path) -> Vec<Host> {
    let mut reader = Reader {
        base: config.parent().unwrap_or(Path::new("")),
        home,
        blocks: Vec::new(),
        open: Vec::new(),
        files: 0,
        bytes: 0,
    };
    reader.file(config, &Scope::default());
    resolve(&reader.blocks, &local_user())
}

fn local_user() -> String {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .filter_map(|key| env::var(key).ok())
        .find(|user| valid_user(user))
        .unwrap_or_else(|| "root".into())
}

/// The names of the `Host` lines a setting is under: one, or several inside
/// an included file. All of them have to match.
type Scope = Vec<Rc<[String]>>;

#[derive(Default)]
struct Block {
    scope: Scope,
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
}

struct Reader<'a> {
    base: &'a Path,
    home: &'a Path,
    blocks: Vec<Block>,
    /// The files being read, to stop an include that leads back to one.
    open: Vec<PathBuf>,
    files: usize,
    bytes: u64,
}

impl Reader<'_> {
    fn file(&mut self, path: &Path, outer: &Scope) {
        if self.open.len() > MAX_DEPTH || self.files >= MAX_FILES {
            return;
        }
        let Ok(path) = path.canonicalize() else {
            return;
        };
        if self.open.contains(&path) {
            return;
        }
        self.files += 1;
        let Some(text) = self.read(&path) else {
            return;
        };
        self.open.push(path);
        self.parse(&text, outer);
        self.open.pop();
    }

    fn read(&mut self, path: &Path) -> Option<String> {
        // Opening a pipe would wait for its other end.
        if !fs::metadata(path).ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_FILE + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        let size = bytes.len() as u64;
        if size > MAX_FILE || self.bytes + size > MAX_TOTAL {
            return None;
        }
        self.bytes += size;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn parse(&mut self, text: &str, outer: &Scope) {
        let start = |scope: &Scope| Block {
            scope: scope.clone(),
            ..Block::default()
        };
        // None inside a `Match` block.
        let mut block = Some(start(outer));
        for line in text.lines() {
            let Some((keyword, words)) = split(line) else {
                continue;
            };
            match keyword.as_str() {
                "host" => {
                    self.blocks.extend(block.take());
                    let mut scope = outer.clone();
                    scope.push(words.into());
                    block = Some(start(&scope));
                }
                "match" => self.blocks.extend(block.take()),
                "include" => {
                    let Some(current) = &mut block else {
                        continue;
                    };
                    // The first value counts, so what the file sets comes
                    // between what is above and below the line.
                    let scope = current.scope.clone();
                    let above = std::mem::replace(current, start(&scope));
                    self.blocks.push(above);
                    for word in words {
                        for path in self.included(&word) {
                            self.file(&path, &scope);
                        }
                    }
                }
                _ => {
                    let (Some(block), Some(word)) = (&mut block, words.into_iter().next()) else {
                        continue;
                    };
                    match keyword.as_str() {
                        "hostname" => {
                            block.host_name.get_or_insert(word);
                        }
                        "user" => {
                            block.user.get_or_insert(word);
                        }
                        "port" if block.port.is_none() => block.port = word.parse().ok(),
                        _ => {}
                    }
                }
            }
        }
        self.blocks.extend(block);
    }

    /// The files an `Include` names, in order.
    fn included(&self, pattern: &str) -> Vec<PathBuf> {
        let path = match pattern.strip_prefix('~') {
            Some(rest) => match rest.strip_prefix(std::path::is_separator) {
                Some(rest) => self.home.join(rest),
                // Another user's home.
                None => return Vec::new(),
            },
            None => self.base.join(pattern),
        };
        let mut found = vec![PathBuf::new()];
        for part in path.components() {
            let name = part.as_os_str();
            let glob = name.to_str().filter(|name| name.contains(['*', '?', '[']));
            let Some(glob) = glob else {
                for path in &mut found {
                    path.push(name);
                }
                continue;
            };
            found = found
                .iter()
                .flat_map(|folder| entries(folder, glob))
                .collect();
            found.truncate(MAX_FILES);
        }
        found
    }
}

/// What is in `folder` with a name that matches `glob`, sorted. A leading dot
/// has to be written.
fn entries(folder: &Path, glob: &str) -> Vec<PathBuf> {
    let Ok(listing) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = listing
        .take(MAX_FOLDER)
        .flatten()
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name.starts_with('.') == glob.starts_with('.') && matches(glob, name, true)
            })
        })
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

/// A line's keyword in lower case and its arguments, or None for a blank line,
/// a comment or a line without arguments.
fn split(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let end = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let (keyword, rest) = line.split_at(end);
    let rest = rest.trim_start();
    let words = words(rest.strip_prefix('=').unwrap_or(rest));
    (!words.is_empty()).then(|| (keyword.to_ascii_lowercase(), words))
}

/// Splits arguments as OpenSSH does: single or double quotes, a backslash
/// before a quote, a backslash or a space, and a comment after them.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = text.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        if matches!(chars.peek(), None | Some('#')) {
            return words;
        }
        let mut word = String::new();
        let mut quote = None;
        while let Some(c) = chars.next_if(|c| quote.is_some() || !c.is_whitespace()) {
            match c {
                '\\' if chars.peek().is_some_and(|&next| {
                    matches!(next, '"' | '\'' | '\\') || (next == ' ' && quote.is_none())
                }) =>
                {
                    word.extend(chars.next());
                }
                '"' | '\'' if quote.is_none() => quote = Some(c),
                c if quote == Some(c) => quote = None,
                c => word.push(c),
            }
        }
        words.push(word);
    }
}

/// Whether `text` is `pattern`, where `*` stands for any characters and `?`
/// for one. With `sets`, also `[a-z]` and `[!a-z]`, as in file names.
fn matches(pattern: &str, text: &str, sets: bool) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Where to go on from when what follows the last `*` doesn't match.
    let mut star = None;
    while t < text.len() {
        let step = match pattern.get(p) {
            Some('*') => {
                star = Some((p + 1, t));
                p += 1;
                continue;
            }
            Some('?') => Some(1),
            Some('[') if sets => set(&pattern[p..], text[t]),
            Some(&c) => (c == text[t]).then_some(1),
            None => None,
        };
        if let Some(step) = step {
            (p, t) = (p + step, t + 1);
        } else if let Some((after, from)) = star {
            (p, t) = (after, from + 1);
            star = Some((after, t));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// The length of the set that `pattern` starts with when `c` is in it. An
/// unclosed one is a plain bracket.
fn set(pattern: &[char], c: char) -> Option<usize> {
    let negated = matches!(pattern.get(1), Some('!' | '^'));
    let first = 1 + usize::from(negated);
    // A `]` in the first place is one of the characters.
    let Some(close) = (first + 1..pattern.len()).find(|&at| pattern[at] == ']') else {
        return (c == '[').then_some(1);
    };
    let mut rest = &pattern[first..close];
    let mut found = false;
    while let [low, tail @ ..] = rest {
        if let ['-', high, after @ ..] = tail {
            found |= (*low..=*high).contains(&c);
            rest = after;
        } else {
            found |= *low == c;
            rest = tail;
        }
    }
    (found != negated).then_some(close + 1)
}

/// Whether a `Host` line takes `alias`: one of its patterns does and none of
/// the negated ones.
fn takes(patterns: &[String], alias: &str) -> bool {
    let mut found = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if matches(negated, alias, false) {
                return false;
            }
        } else {
            found |= matches(pattern, alias, false);
        }
    }
    found
}

/// A name that can be a server's host. `ssh` would take a leading dash as an
/// option, and an `@` or a slash as parts of an address.
fn valid_alias(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '!'])
        && !name.contains(|c: char| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '*' | '?' | '@' | '/' | '\\' | char::REPLACEMENT_CHARACTER
                )
        })
}

/// A user name as it is. One with tokens such as `%u` depends on the
/// connection.
fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && !user.contains(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '@' | '%' | '$' | '\\')
        })
}

/// A `HostName` with `%h` and `%%` replaced, unless it has other tokens.
fn host_name(value: &str, alias: &str) -> Option<String> {
    let mut name = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '%' => match chars.next()? {
                'h' => name.push_str(alias),
                '%' => name.push('%'),
                _ => return None,
            },
            c if c.is_control() => return None,
            c => name.push(c),
        }
    }
    (!name.is_empty()).then_some(name)
}

fn resolve(blocks: &[Block], local_user: &str) -> Vec<Host> {
    let mut seen = HashSet::new();
    let mut hosts = Vec::new();
    let mut work = 0;
    let names = blocks.iter().filter_map(|block| block.scope.last());
    for alias in names.flat_map(|names| names.iter()) {
        if hosts.len() == MAX_HOSTS || work > MAX_WORK {
            break;
        }
        if !valid_alias(alias) || !seen.insert(alias) {
            continue;
        }
        let mut host = Block::default();
        let mut reached = false;
        for block in blocks {
            work += 1 + block.scope.iter().map(|names| names.len()).sum::<usize>();
            if !block.scope.iter().all(|names| takes(names, alias)) {
                continue;
            }
            // A pattern alone doesn't make a host of a name excluded elsewhere.
            reached |= block
                .scope
                .last()
                .is_some_and(|names| names.contains(alias));
            host.host_name = host.host_name.or_else(|| block.host_name.clone());
            host.user = host.user.or_else(|| block.user.clone());
            host.port = host.port.or(block.port);
        }
        if !reached {
            continue;
        }
        hosts.push(Host {
            alias: alias.clone(),
            host_name: host.host_name.and_then(|name| host_name(&name, alias)),
            user: host
                .user
                .filter(|user| valid_user(user))
                .unwrap_or_else(|| local_user.to_owned()),
            port: host.port.filter(|port| *port > 0).unwrap_or(22),
        });
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the files under a temporary `.ssh` and lists `config`.
    fn list(files: &[(&str, &str)]) -> Vec<Host> {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        for (name, text) in files {
            let path = ssh.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        hosts(&ssh.join("config"), home.path())
    }

    fn lines(files: &[(&str, &str)]) -> Vec<String> {
        let me = format!(" {}@", local_user());
        list(files)
            .iter()
            .map(|host| format!("{} {}:{}", host.alias, host.address(), host.port))
            .map(|line| line.replace(&me, " me@"))
            .collect()
    }

    #[test]
    fn lists_the_names_without_patterns_and_the_first_value_of_each_option() {
        let config = r#"
# Host commented
User ana
Host web-1 "web-2"   # both
    HostName %h.example.com
    Port=2222
	hostname ignored.example.com
Host = db !old *.lan
    USER "postgres"
Host web-? !web-2
    User late
    Port 99
Host -oProxyCommand=x a@b ba*d '' web-1 !x
Match host db exec "touch /tmp/never"
    HostName wrong
    Port 1
Host *
    HostName last-%h
    User never
"#;
        assert_eq!(
            lines(&[("config", config)]),
            [
                "web-1 ana@web-1.example.com:2222",
                "web-2 ana@web-2.example.com:2222",
                "db ana@last-db:22",
            ]
        );
    }

    #[test]
    fn a_name_its_own_line_excludes_is_not_a_host() {
        assert_eq!(
            lines(&[(
                "config",
                "Host a b !a\nUser %u\nHost b\nHostName %n\nHost *\nPort 23"
            )]),
            ["b me@b:23"]
        );
    }

    #[test]
    fn includes_follow_globs_and_conditions_and_stop_at_cycles() {
        let files = [
            (
                "config",
                "Include conf.d/*.conf missing \"with space\"\nInclude ~/.ssh/tilde\n\
                 Host work\nInclude work/[0-9]*\nUser outer\nHost after\nPort 23\n\
                 Match all\nInclude skipped",
            ),
            ("conf.d/20.conf", "Host twenty\nInclude config"),
            (
                "conf.d/10.conf",
                "Host ten\nHostName 10.0.0.10\nMatch all\nUser x",
            ),
            ("conf.d/.hidden.conf", "Host hidden"),
            ("conf.d/other", "Host other"),
            ("with space", "Host spaced"),
            ("tilde", "Host tilde"),
            // Only `work` gets this far inside its own block.
            (
                "work/1",
                "Host work inner\nHostName work.example.com\nUser first",
            ),
            ("skipped", "Host skipped"),
        ];
        assert_eq!(
            lines(&files),
            [
                "ten me@10.0.0.10:22",
                "twenty me@twenty:22",
                "spaced me@spaced:22",
                "tilde me@tilde:22",
                "work first@work.example.com:22",
                "after me@after:23",
            ]
        );
    }

    #[test]
    fn oversized_unreadable_and_deep_files_are_left_out() {
        assert!(lines(&[]).is_empty());
        let huge = format!("Host huge\n{}", "#".repeat(MAX_FILE as usize));
        let deep: Vec<_> = (0..MAX_DEPTH + 5)
            .map(|level| {
                (
                    format!("level-{level}"),
                    format!("Host h{level}\nHost *\nInclude level-{}", level + 1),
                )
            })
            .collect();
        let mut files = vec![
            ("config", "Include huge . level-0\nHost \u{1}bad ok"),
            ("huge", huge.as_str()),
        ];
        files.extend(
            deep.iter()
                .map(|(name, text)| (name.as_str(), text.as_str())),
        );
        let aliases: Vec<_> = list(&files).into_iter().map(|host| host.alias).collect();
        assert_eq!(aliases.first().map(String::as_str), Some("h0"));
        assert_eq!(aliases.last().map(String::as_str), Some("ok"));
        assert_eq!(aliases.len(), MAX_DEPTH + 1);
        let many: String = (0..MAX_HOSTS + 9).map(|n| format!("Host n{n}\n")).collect();
        assert_eq!(lines(&[("config", &many)]).len(), MAX_HOSTS);
    }

    #[test]
    fn patterns_match_as_in_ssh() {
        for (pattern, text, sets, expected) in [
            ("*", "", false, true),
            ("a*b*c", "axxbybc", false, true),
            ("a*b*c", "axxbyb", false, false),
            ("web-?", "web-10", false, false),
            ("[ab]", "a", false, false),
            ("[ab]*", "bird", true, true),
            ("[!a-c]x", "dx", true, true),
            ("[!a-c]x", "bx", true, false),
            ("[]x]", "]", true, true),
            ("[a", "[a", true, true),
        ] {
            assert_eq!(matches(pattern, text, sets), expected, "{pattern} {text}");
        }
    }
}
