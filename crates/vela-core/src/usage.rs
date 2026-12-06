//! CPU and memory use of Vela and the `ssh` processes it starts.
//!
//! A sample reads Vela's own process and each direct child named `ssh`
//! (`ssh.exe` on Windows), together with everything below that child, such as
//! the askpass helper or a `ProxyCommand`. Other children, such as an editor or
//! an external terminal, and unrelated `ssh` processes are not counted.
//!
//! CPU is a percentage of one logical core, so 100 % means one fully used core
//! and several busy threads can exceed 100 %, as in `top` and Activity
//! Monitor. Memory is [`MEMORY_KIND`]: resident memory on Linux, the memory
//! footprint on macOS and the working set on Windows.

use std::{
    collections::{HashMap, HashSet},
    io,
    time::Instant,
};

#[cfg(target_os = "linux")]
#[path = "usage/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "usage/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "usage/windows.rs"]
mod platform;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[path = "usage/unsupported.rs"]
mod platform;

/// What the memory figures measure on this platform.
#[cfg(target_os = "linux")]
pub const MEMORY_KIND: &str = "resident memory (RSS)";
#[cfg(target_os = "macos")]
pub const MEMORY_KIND: &str = "memory footprint, as in Activity Monitor";
#[cfg(windows)]
pub const MEMORY_KIND: &str = "working set";
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub const MEMORY_KIND: &str = "resident memory";

/// Processes below one `ssh` child that a sample follows at most. It only
/// guards against a malformed process table.
const MAX_DESCENDANTS: usize = 256;

/// One process as the platform reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Raw {
    pub(crate) name: String,
    /// User plus system CPU time, in nanoseconds.
    pub(crate) cpu_ns: u64,
    /// Bytes of [`MEMORY_KIND`].
    pub(crate) memory: u64,
    /// Start time in the platform's own monotonic units. It tells a reused PID
    /// apart and rules out children that are older than their parent.
    pub(crate) start: u64,
}

/// The process table operations a sample needs.
pub(crate) trait Probe {
    /// Prepares a consistent view of the process table, if the platform needs one.
    fn refresh(&mut self) -> io::Result<()>;
    fn current_pid(&self) -> u32;
    fn read(&self, pid: u32) -> Option<Raw>;
    fn children(&self, pid: u32) -> Vec<u32>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Percentage of one logical core over the last interval.
    pub cpu: f32,
    /// Bytes of [`MEMORY_KIND`].
    pub memory: u64,
}

impl Usage {
    fn add(&mut self, other: Self) {
        self.cpu += other.cpu;
        self.memory += other.memory;
    }
}

/// A direct `ssh` child of Vela and the processes below it.
#[derive(Clone, Debug, PartialEq)]
pub struct SshProcess {
    pub pid: u32,
    /// The `ssh` process itself plus its descendants.
    pub processes: usize,
    pub usage: Usage,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Vela's own process.
    pub app: Usage,
    pub ssh: Vec<SshProcess>,
    /// False for the first sample, whose CPU figures have no interval yet.
    pub cpu_ready: bool,
}

impl Snapshot {
    pub fn ssh_usage(&self) -> Usage {
        let mut total = Usage::default();
        for process in &self.ssh {
            total.add(process.usage);
        }
        total
    }

    pub fn ssh_processes(&self) -> usize {
        self.ssh.iter().map(|process| process.processes).sum()
    }

    pub fn total(&self) -> Usage {
        let mut total = self.app;
        total.add(self.ssh_usage());
        total
    }
}

/// Keeps the previous CPU times so each sample reports the use since the last.
pub struct Sampler {
    probe: Box<dyn Probe + Send>,
    previous: HashMap<u32, (u64, u64)>,
    previous_at: Option<Instant>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        Self::with_probe(Box::new(platform::Probe::new()))
    }

    pub(crate) fn with_probe(probe: Box<dyn Probe + Send>) -> Self {
        Self {
            probe,
            previous: HashMap::new(),
            previous_at: None,
        }
    }

    /// Reads the process tree. It blocks for a few file reads or system calls,
    /// so callers keep it off the UI thread.
    pub fn sample(&mut self) -> io::Result<Snapshot> {
        let now = Instant::now();
        self.probe.refresh()?;
        let probe = &*self.probe;
        let pid = probe.current_pid();
        let app = probe
            .read(pid)
            .ok_or_else(|| io::Error::other("Vela's own process could not be read"))?;
        let groups = ssh_groups(probe, pid, &app);
        let elapsed = self
            .previous_at
            .map(|previous| now.saturating_duration_since(previous).as_nanos() as u64);
        let mut current = HashMap::with_capacity(1 + groups.len());
        let mut usage = |pid: u32, raw: &Raw| {
            current.insert(pid, (raw.start, raw.cpu_ns));
            let previous = self
                .previous
                .get(&pid)
                .filter(|(start, _)| *start == raw.start)
                .map(|(_, cpu)| *cpu);
            Usage {
                cpu: cpu_percent(previous, raw.cpu_ns, elapsed),
                memory: raw.memory,
            }
        };
        let app = usage(pid, &app);
        let ssh = groups
            .iter()
            .map(|group| {
                let mut total = Usage::default();
                for (pid, raw) in group {
                    total.add(usage(*pid, raw));
                }
                SshProcess {
                    pid: group[0].0,
                    processes: group.len(),
                    usage: total,
                }
            })
            .collect();
        self.previous = current;
        self.previous_at = Some(now);
        Ok(Snapshot {
            app,
            ssh,
            cpu_ready: elapsed.is_some(),
        })
    }
}

/// CPU use between two readings as a percentage of one core. A process seen
/// for the first time, or with no earlier sample, reports 0 %.
pub(crate) fn cpu_percent(
    previous_ns: Option<u64>,
    current_ns: u64,
    elapsed_ns: Option<u64>,
) -> f32 {
    match (previous_ns, elapsed_ns) {
        (Some(previous), Some(elapsed)) if elapsed > 0 => {
            (current_ns.saturating_sub(previous) as f64 / elapsed as f64 * 100.) as f32
        }
        _ => 0.,
    }
}

pub(crate) fn is_ssh(name: &str) -> bool {
    name.eq_ignore_ascii_case("ssh") || name.eq_ignore_ascii_case("ssh.exe")
}

/// Each direct `ssh` child of `root`, first, with all its descendants. A child
/// that started before its parent is a stale parent PID and is skipped.
pub(crate) fn ssh_groups(probe: &dyn Probe, root: u32, root_raw: &Raw) -> Vec<Vec<(u32, Raw)>> {
    let mut seen = HashSet::from([root]);
    let mut groups = Vec::new();
    for child in probe.children(root) {
        if !seen.insert(child) {
            continue;
        }
        let Some(raw) = probe.read(child) else {
            continue;
        };
        if !is_ssh(&raw.name) || raw.start < root_raw.start {
            continue;
        }
        let mut group = vec![(child, raw)];
        let mut next = 0;
        while next < group.len() && group.len() <= MAX_DESCENDANTS {
            let (parent, parent_start) = (group[next].0, group[next].1.start);
            next += 1;
            for pid in probe.children(parent) {
                if !seen.insert(pid) {
                    continue;
                }
                if let Some(raw) = probe.read(pid).filter(|raw| raw.start >= parent_start) {
                    group.push((pid, raw));
                }
            }
        }
        groups.push(group);
    }
    groups
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Table(Arc<Mutex<HashMap<u32, (u32, Raw)>>>);

    impl Table {
        fn insert(&self, pid: u32, parent: u32, name: &str, cpu_ns: u64, memory: u64, start: u64) {
            self.0.lock().unwrap().insert(
                pid,
                (
                    parent,
                    Raw {
                        name: name.into(),
                        cpu_ns,
                        memory,
                        start,
                    },
                ),
            );
        }
    }

    impl Probe for Table {
        fn refresh(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn current_pid(&self) -> u32 {
            1
        }

        fn read(&self, pid: u32) -> Option<Raw> {
            self.0.lock().unwrap().get(&pid).map(|(_, raw)| raw.clone())
        }

        fn children(&self, pid: u32) -> Vec<u32> {
            let mut children: Vec<_> = self
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, (parent, _))| *parent == pid)
                .map(|(pid, _)| *pid)
                .collect();
            children.sort_unstable();
            children
        }
    }

    fn table() -> Table {
        let table = Table::default();
        table.insert(1, 0, "vela", 0, 100, 10);
        table.insert(2, 1, "ssh", 0, 10, 20);
        table.insert(3, 2, "vela", 0, 5, 21);
        table.insert(4, 1, "code", 0, 500, 22);
        table.insert(5, 4, "ssh", 0, 7, 23);
        table.insert(6, 1, "SSH.EXE", 0, 3, 24);
        table.insert(9, 0, "ssh", 0, 1, 1);
        table
    }

    #[test]
    fn groups_follow_ssh_children_and_their_descendants_only() {
        let table = table();
        let root = table.read(1).unwrap();
        let groups: Vec<Vec<u32>> = ssh_groups(&table, 1, &root)
            .into_iter()
            .map(|group| group.into_iter().map(|(pid, _)| pid).collect())
            .collect();
        // The editor (4) and its ssh (5) and the unrelated ssh (9) stay out.
        assert_eq!(groups, [vec![2, 3], vec![6]]);
    }

    #[test]
    fn children_older_than_their_parent_are_stale_pids() {
        let table = table();
        table.insert(7, 1, "ssh", 0, 1, 5);
        table.insert(8, 2, "sh", 0, 1, 19);
        let root = table.read(1).unwrap();
        let pids: Vec<u32> = ssh_groups(&table, 1, &root)
            .into_iter()
            .flatten()
            .map(|(pid, _)| pid)
            .collect();
        assert_eq!(pids, [2, 3, 6]);
    }

    #[test]
    fn a_runaway_chain_stops_at_the_limit() {
        let table = table();
        for pid in 100..600 {
            let parent = if pid == 100 { 3 } else { pid - 1 };
            table.insert(pid, parent, "sh", 0, 1, 30 + u64::from(pid));
        }
        let root = table.read(1).unwrap();
        let groups = ssh_groups(&table, 1, &root);
        assert_eq!(groups[0].len(), MAX_DESCENDANTS + 1);
    }

    #[test]
    fn cpu_percent_is_relative_to_one_core() {
        let second = 1_000_000_000;
        assert_eq!(cpu_percent(Some(0), second / 4, Some(second)), 25.);
        assert_eq!(cpu_percent(Some(0), 2 * second, Some(second)), 200.);
        assert_eq!(cpu_percent(None, second, Some(second)), 0.);
        assert_eq!(cpu_percent(Some(0), second, None), 0.);
        assert_eq!(cpu_percent(Some(5), 3, Some(second)), 0.);
        assert_eq!(cpu_percent(Some(0), 1, Some(0)), 0.);
    }

    #[test]
    fn samples_report_deltas_and_totals() {
        let table = table();
        let mut sampler = Sampler::with_probe(Box::new(table.clone()));
        let first = sampler.sample().unwrap();
        assert!(!first.cpu_ready);
        assert_eq!(first.app.memory, 100);
        assert_eq!(first.ssh_processes(), 3);
        assert_eq!(first.ssh_usage().memory, 18);
        assert_eq!(first.total().memory, 118);
        assert_eq!(first.total().cpu, 0.);

        // A huge CPU jump guarantees a positive share for any real interval.
        table.insert(1, 0, "vela", u64::MAX / 4, 120, 10);
        table.insert(3, 2, "vela", u64::MAX / 4, 5, 21);
        let second = sampler.sample().unwrap();
        assert!(second.cpu_ready);
        assert!(second.app.cpu > 0.);
        assert!(second.ssh[0].usage.cpu > 0.);
        assert_eq!(second.ssh[1].usage.cpu, 0.);
        assert_eq!(second.app.memory, 120);
    }

    #[test]
    fn a_reused_pid_starts_from_zero() {
        let table = table();
        let mut sampler = Sampler::with_probe(Box::new(table.clone()));
        sampler.sample().unwrap();
        // PID 6 now belongs to a new ssh with a different start time.
        table.insert(6, 1, "ssh", u64::MAX / 4, 3, 40);
        let snapshot = sampler.sample().unwrap();
        assert_eq!(snapshot.ssh[1].usage.cpu, 0.);
    }

    #[test]
    fn only_ssh_names_count() {
        assert!(is_ssh("ssh"));
        assert!(is_ssh("ssh.exe"));
        assert!(is_ssh("SSH.EXE"));
        assert!(!is_ssh("sshd"));
        assert!(!is_ssh("ssh-agent"));
    }

    #[test]
    fn the_real_process_can_be_sampled() {
        let mut sampler = Sampler::new();
        let first = sampler.sample().unwrap();
        assert!(first.app.memory > 0);
        let second = sampler.sample().unwrap();
        assert!(second.cpu_ready);
        assert!(second.app.cpu >= 0.);
    }
}
