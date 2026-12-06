//! `/proc` reader. Children come from `/proc/<pid>/task/*/children`; kernels
//! without `CONFIG_PROC_CHILDREN` fall back to one scan of `/proc/*/stat`.
//! Resident memory comes from `statm`, as in `top` and `ps`: the RSS field of
//! `stat` can trail it by a few hundred kilobytes.

use std::{collections::HashMap, fs, io, path::Path};

use super::Raw;

pub(crate) struct Probe {
    pid: u32,
    ticks_per_second: u64,
    page_size: u64,
    /// Parent of each process from the last scan, when the children files
    /// are missing.
    scan: Option<HashMap<u32, u32>>,
}

impl Probe {
    pub(crate) fn new() -> Self {
        // SAFETY: sysconf and getpid have no preconditions.
        let (ticks, page, pid) = unsafe {
            (
                libc::sysconf(libc::_SC_CLK_TCK),
                libc::sysconf(libc::_SC_PAGESIZE),
                libc::getpid(),
            )
        };
        let pid = pid as u32;
        let has_children = Path::new(&format!("/proc/{pid}/task/{pid}/children")).exists();
        Self {
            pid,
            ticks_per_second: u64::try_from(ticks)
                .ok()
                .filter(|ticks| *ticks > 0)
                .unwrap_or(100),
            page_size: u64::try_from(page)
                .ok()
                .filter(|page| *page > 0)
                .unwrap_or(4096),
            scan: (!has_children).then(HashMap::new),
        }
    }

    fn raw(&self, stat: &Stat, resident_pages: u64) -> Raw {
        Raw {
            name: stat.name.clone(),
            cpu_ns: (stat.utime + stat.stime).saturating_mul(1_000_000_000) / self.ticks_per_second,
            memory: resident_pages.saturating_mul(self.page_size),
            start: stat.start,
        }
    }
}

impl super::Probe for Probe {
    fn refresh(&mut self) -> io::Result<()> {
        let Some(scan) = &mut self.scan else {
            return Ok(());
        };
        scan.clear();
        for entry in fs::read_dir("/proc")? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            if let Some(stat) = read_stat(pid) {
                scan.insert(pid, stat.ppid);
            }
        }
        Ok(())
    }

    fn current_pid(&self) -> u32 {
        self.pid
    }

    fn read(&self, pid: u32) -> Option<Raw> {
        let stat = read_stat(pid)?;
        let resident = fs::read_to_string(format!("/proc/{pid}/statm"))
            .ok()
            .and_then(|text| parse_statm(&text))
            .unwrap_or(stat.rss_pages);
        Some(self.raw(&stat, resident))
    }

    fn children(&self, pid: u32) -> Vec<u32> {
        if let Some(scan) = &self.scan {
            let mut children: Vec<_> = scan
                .iter()
                .filter(|(_, parent)| **parent == pid)
                .map(|(child, _)| *child)
                .collect();
            children.sort_unstable();
            return children;
        }
        let mut children = Vec::new();
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            return children;
        };
        for task in tasks.flatten() {
            if let Ok(text) = fs::read_to_string(task.path().join("children")) {
                children.extend(parse_children(&text));
            }
        }
        children
    }
}

fn read_stat(pid: u32) -> Option<Stat> {
    parse_stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stat {
    pub(crate) name: String,
    pub(crate) ppid: u32,
    pub(crate) utime: u64,
    pub(crate) stime: u64,
    pub(crate) start: u64,
    pub(crate) rss_pages: u64,
}

/// Parses `/proc/<pid>/stat`. The command name sits in parentheses and may
/// itself hold spaces and parentheses, so fields count from the last `)`.
pub(crate) fn parse_stat(text: &str) -> Option<Stat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    // Fields after the name, starting with field 3 (state).
    let fields: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    let field = |number: usize| fields.get(number - 3)?.parse::<u64>().ok();
    Some(Stat {
        name,
        ppid: u32::try_from(field(4)?).ok()?,
        utime: field(14)?,
        stime: field(15)?,
        start: field(22)?,
        rss_pages: field(24)?,
    })
}

/// Resident pages, the second field of `/proc/<pid>/statm`.
pub(crate) fn parse_statm(text: &str) -> Option<u64> {
    text.split_whitespace().nth(1)?.parse().ok()
}

fn parse_children(text: &str) -> impl Iterator<Item = u32> + '_ {
    text.split_whitespace().filter_map(|pid| pid.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::{super::Probe as _, *};

    const STAT: &str = "4242 (ssh) S 4100 4242 4242 0 -1 4194560 1201 0 3 0 \
        57 23 0 0 20 0 1 0 987654 12345678 2048 18446744073709551615 1 1 0 0 0 0 0 \
        4096 0 0 0 0 17 3 0 0 0 0 0";

    #[test]
    fn parses_the_fields_a_sample_needs() {
        assert_eq!(
            parse_stat(STAT),
            Some(Stat {
                name: "ssh".into(),
                ppid: 4100,
                utime: 57,
                stime: 23,
                start: 987654,
                rss_pages: 2048,
            })
        );
    }

    #[test]
    fn names_may_hold_spaces_and_parentheses() {
        let line = STAT.replacen("(ssh)", "(a (b) c)", 1);
        let stat = parse_stat(&line).unwrap();
        assert_eq!(stat.name, "a (b) c");
        assert_eq!(stat.ppid, 4100);
        assert_eq!(stat.rss_pages, 2048);
    }

    #[test]
    fn truncated_lines_are_rejected() {
        assert_eq!(parse_stat("4242 (ssh) S 4100 1 2"), None);
        assert_eq!(parse_stat(""), None);
    }

    #[test]
    fn statm_gives_resident_pages() {
        assert_eq!(parse_statm("3857 2627 2201 222 0 410 0\n"), Some(2627));
        assert_eq!(parse_statm("3857"), None);
    }

    #[test]
    fn children_lists_split_on_whitespace() {
        assert_eq!(parse_children("12 345 \n").collect::<Vec<_>>(), [12, 345]);
        assert_eq!(parse_children("").count(), 0);
    }

    #[test]
    fn ticks_and_pages_become_nanoseconds_and_bytes() {
        let probe = Probe {
            pid: 1,
            ticks_per_second: 100,
            page_size: 4096,
            scan: None,
        };
        let raw = probe.raw(&parse_stat(STAT).unwrap(), 2050);
        assert_eq!(raw.cpu_ns, 800_000_000);
        assert_eq!(raw.memory, 2050 * 4096);
        assert_eq!(raw.start, 987654);
    }

    #[test]
    fn a_spawned_child_is_listed() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let mut probe = Probe::new();
        probe.refresh().unwrap();
        let listed = probe.children(probe.pid).contains(&child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(listed);
        // The scan fallback finds it the same way.
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        probe.scan = Some(HashMap::new());
        probe.refresh().unwrap();
        let listed = probe.children(probe.pid).contains(&child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(listed);
    }
}
