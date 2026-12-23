//! Settings → Statistics: live CPU and memory use of Vela and its `ssh`
//! processes. Sampling runs only while the section is on screen.

use std::{
    collections::VecDeque,
    sync::mpsc::{self, RecvTimeoutError},
    time::Duration,
};

use rune::{El, TextStyle, col, el, row, text};
use vela_core::usage::{MEMORY_KIND, Sampler, Snapshot, Usage};

use super::{
    Event,
    field::{group, note, section, subtitle},
    nav::Section,
};
use crate::{
    dev,
    theme::{Theme, type_},
    workspace::{self, Connection, Workspace},
};

/// Seconds of history the graphs keep.
const HISTORY: usize = 60;
const INTERVAL: Duration = Duration::from_secs(1);
const GRAPH_HEIGHT: f32 = 44.;
/// Smallest CPU scale. Idle readings move in steps of one scheduler tick
/// (1% at 100 Hz) and would otherwise fill the graph.
const CPU_SCALE_FLOOR: f32 = 10.;
const CPU_COLUMN: f32 = 56.;
const MEMORY_COLUMN: f32 = 76.;

/// Live sampling state. Dropping it ends the sampling thread: its next wait
/// finds the channel closed.
pub struct Statistics {
    generation: u64,
    _stop: mpsc::Sender<()>,
    reading: Option<Reading>,
    error: Option<String>,
    /// Total CPU and memory of each sample, oldest first.
    history: VecDeque<Usage>,
}

struct Reading {
    snapshot: Snapshot,
    servers: Vec<ServerUsage>,
    /// `ssh` processes not tied to a saved connection, such as one-off
    /// commands.
    other: Option<ServerUsage>,
}

#[derive(Debug, PartialEq)]
struct ServerUsage {
    name: String,
    processes: usize,
    usage: Usage,
}

/// Groups the sampled `ssh` processes by the connection that owns their PID.
/// `owners` lists each connection's name with the PIDs it holds, in sidebar
/// order; the first owner of a PID wins.
fn attribute(snapshot: &Snapshot, owners: &[(String, Vec<u32>)]) -> Reading {
    let mut rows: Vec<Option<ServerUsage>> = owners.iter().map(|_| None).collect();
    let mut other = None;
    for process in &snapshot.ssh {
        let owner = owners
            .iter()
            .position(|(_, pids)| pids.contains(&process.pid));
        // Two connections may share a name: they share a row too.
        let owner =
            owner.and_then(|index| owners.iter().position(|(name, _)| *name == owners[index].0));
        let (slot, name) = match owner {
            Some(index) => (&mut rows[index], owners[index].0.as_str()),
            None => (&mut other, "Other"),
        };
        let row = slot.get_or_insert_with(|| ServerUsage {
            name: name.into(),
            processes: 0,
            usage: Usage::default(),
        });
        row.processes += process.processes;
        row.usage.cpu += process.usage.cpu;
        row.usage.memory += process.usage.memory;
    }
    Reading {
        snapshot: snapshot.clone(),
        servers: rows.into_iter().flatten().collect(),
        other,
    }
}

fn format_cpu(cpu: f32) -> String {
    format!("{cpu:.1}%")
}

fn format_memory(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.2} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.1} MB", bytes / 1e6)
    } else {
        format!("{:.0} KB", bytes / 1e3)
    }
}

fn processes_label(count: usize) -> String {
    if count == 1 {
        "1 process".into()
    } else {
        format!("{count} processes")
    }
}

/// Upper bound of a graph's scale: the peak plus headroom, never below
/// `floor`.
fn scale_top(values: impl Iterator<Item = f32>, floor: f32) -> f32 {
    values.fold(floor, f32::max) * 1.15
}

impl Workspace {
    /// Starts sampling when Statistics is the open page and stops otherwise.
    pub fn sync_statistics(&mut self) {
        let page = &mut self.settings_page;
        let wanted = page.open && page.section == Section::Statistics;
        match (wanted, page.statistics.is_some()) {
            (true, false) => {
                dev::log("Statistics: sampling started");
                page.samplers += 1;
                let generation = page.samplers;
                let (stop, stopped) = mpsc::channel::<()>();
                page.statistics = Some(Statistics {
                    generation,
                    _stop: stop,
                    reading: None,
                    error: None,
                    history: VecDeque::with_capacity(HISTORY),
                });
                self.inbox.spawn_with("statistics", move |inbox| {
                    let mut sampler = Sampler::new();
                    loop {
                        let result = sampler.sample();
                        inbox.push(workspace::Event::Settings(Event::Sample(
                            generation, result,
                        )));
                        if stopped.recv_timeout(INTERVAL) != Err(RecvTimeoutError::Timeout) {
                            return;
                        }
                    }
                });
            }
            (false, true) => {
                page.statistics = None;
                dev::log("Statistics: sampling stopped");
            }
            _ => {}
        }
    }

    pub fn record_statistics(&mut self, generation: u64, result: std::io::Result<Snapshot>) {
        let owners = self.statistics_owners();
        let Some(statistics) = &mut self.settings_page.statistics else {
            return;
        };
        if statistics.generation != generation {
            return;
        }
        match result {
            Ok(snapshot) => {
                if dev::logging() {
                    let total = snapshot.total();
                    let ssh = snapshot.ssh_usage();
                    dev::log(format_args!(
                        "Statistics: total {} {} B; vela {} {} B; ssh {} processes {} {} B",
                        format_cpu(total.cpu),
                        total.memory,
                        format_cpu(snapshot.app.cpu),
                        snapshot.app.memory,
                        snapshot.ssh_processes(),
                        format_cpu(ssh.cpu),
                        ssh.memory,
                    ));
                }
                if snapshot.cpu_ready {
                    if statistics.history.len() == HISTORY {
                        statistics.history.pop_front();
                    }
                    statistics.history.push_back(snapshot.total());
                }
                statistics.reading = Some(attribute(&snapshot, &owners));
                statistics.error = None;
            }
            Err(error) => statistics.error = Some(error.to_string()),
        }
    }

    /// Each connected server's display name with the PIDs of its master,
    /// SFTP channel and terminals.
    fn statistics_owners(&self) -> Vec<(String, Vec<u32>)> {
        self.servers
            .iter()
            .filter_map(|server| match self.connections.get(&server.id) {
                Some(Connection::Connected {
                    session, terminals, ..
                }) => {
                    let mut pids = session.process_ids().to_vec();
                    pids.extend(terminals.tabs.iter().filter_map(|pane| pane.process_id()));
                    Some((server.display_name().to_owned(), pids))
                }
                _ => None,
            })
            .collect()
    }
}

/// Text with tabular figures, so a live number doesn't shift.
fn figures(value: String, style: TextStyle) -> El {
    text(value).font(style).font_features([(*b"tnum", 1)])
}

pub fn view(ws: &Workspace, t: &Theme) -> El {
    let statistics = ws.settings_page.statistics.as_ref();
    let reading = statistics.and_then(|statistics| statistics.reading.as_ref());
    let history: Vec<Usage> = statistics
        .map(|statistics| statistics.history.iter().copied().collect())
        .unwrap_or_default();
    let cpu_ready = reading.is_some_and(|reading| reading.snapshot.cpu_ready);
    let total = reading.map(|reading| reading.snapshot.total());
    let cpu = || history.iter().map(|usage| usage.cpu);
    let memory = || history.iter().map(|usage| usage.memory as f32);
    let peak = |value: String| (!history.is_empty()).then(|| format!("Peak {value}"));

    let cpu_tile = tile(
        "settings/statistics-cpu",
        "CPU",
        total
            .filter(|_| cpu_ready)
            .map_or_else(|| "—".into(), |total| format_cpu(total.cpu)),
        peak(format_cpu(cpu().fold(0., f32::max))),
        cpu().collect(),
        scale_top(cpu(), CPU_SCALE_FLOOR),
        t,
    );
    let memory_peak = history.iter().map(|usage| usage.memory).max().unwrap_or(0);
    let memory_tile = tile(
        "settings/statistics-memory",
        "Memory",
        total.map_or_else(|| "—".into(), |total| format_memory(total.memory)),
        peak(format_memory(memory_peak)),
        memory().collect(),
        scale_top(memory(), 1.),
        t,
    );

    let mut rows = vec![header_row(t).key("settings/usage/header")];
    match reading {
        Some(reading) => {
            let snapshot = &reading.snapshot;
            rows.push(
                usage_row("Vela", None, snapshot.app, cpu_ready, false, t)
                    .key("settings/usage/vela"),
            );
            let count = snapshot.ssh_processes();
            rows.push(
                usage_row(
                    "SSH Processes",
                    Some(if count == 0 {
                        "None running".into()
                    } else {
                        processes_label(count)
                    }),
                    snapshot.ssh_usage(),
                    cpu_ready,
                    false,
                    t,
                )
                .key("settings/usage/ssh"),
            );
            for (index, row) in reading.servers.iter().chain(&reading.other).enumerate() {
                rows.push(
                    usage_row(
                        &row.name,
                        Some(processes_label(row.processes)),
                        row.usage,
                        cpu_ready,
                        true,
                        t,
                    )
                    .key(format!("settings/usage/{index}")),
                );
            }
        }
        None => rows.push(
            el().px(14.)
                .py(11.)
                .child(note("Measuring…", t))
                .key("settings/measuring"),
        ),
    }

    section()
        .child(
            row()
                .key("settings/usage-tiles")
                .w_full()
                .gap(12.)
                .child(cpu_tile)
                .child(memory_tile),
        )
        .child(
            el().key("settings/usage-heading")
                .pt(12.)
                .child(subtitle("Breakdown", t)),
        )
        .child(group(rows, t).key("settings/usage"))
        .children(
            statistics
                .and_then(|statistics| statistics.error.as_ref())
                .map(|error| {
                    text(format!("Couldn't read the process table: {error}"))
                        .key("settings/usage-error")
                        .font(type_::META)
                        .color(t.danger)
                        .wrap()
                }),
        )
        .child(
            col()
                .key("settings/usage-notes")
                .w_full()
                .gap(4.)
                .child(note(
                    "Updated every second while this page is open. Graphs show the last \
                     minute of Vela plus its SSH processes.",
                    t,
                ))
                .child(note(
                    "CPU is a share of one core: 100% is one fully used core, so the \
                     total can pass 100% on a multi-core machine.",
                    t,
                ))
                .child(note(
                    &format!(
                        "Memory is {MEMORY_KIND}. Memory shared between processes counts \
                         once for each."
                    ),
                    t,
                )),
        )
}

/// A headline figure with its one-minute graph.
fn tile(
    key: &'static str,
    label: &'static str,
    value: String,
    peak: Option<String>,
    values: Vec<f32>,
    top: f32,
    t: &Theme,
) -> El {
    col()
        .key(key)
        .grow(1.)
        .shrink()
        .min_w(0.)
        .gap(8.)
        .padding(14.)
        .radius(10.)
        .border(1., t.border)
        .border_layout()
        .fill(t.sidebar)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.)
                .child(text(label).font(type_::META_MEDIUM).color(t.secondary_text))
                .children(peak.map(|peak| {
                    figures(peak, type_::META)
                        .color(t.secondary_text)
                        .shrink()
                        .truncate()
                })),
        )
        .child(figures(value, TextStyle::new(20., 500.).lh(type_::LINE)).color(t.text))
        .child(graph(values, top, t))
}

/// The height of a graph column: any nonzero reading stays visible.
fn bar_height(value: f32, top: f32) -> f32 {
    let fraction = if top > 0. {
        (value / top).clamp(0., 1.)
    } else {
        0.
    };
    if fraction > 0. {
        ((GRAPH_HEIGHT - 1.) * fraction).max(1.)
    } else {
        0.
    }
}

/// One column per second for the last minute, newest at the right edge and
/// in the full accent, on a 1 px baseline.
fn graph(values: Vec<f32>, top: f32, t: &Theme) -> El {
    let (count, earlier) = (values.len(), t.accent.alpha(0.45));
    row()
        .w_full()
        .h(GRAPH_HEIGHT)
        .items_end()
        .border_sides([0., 0., 1., 0.], t.border)
        .border_layout()
        .a11y_hidden()
        .children((count..HISTORY).map(|_| el().grow(1.)))
        .children(values.into_iter().enumerate().map(|(index, value)| {
            el().grow(1.)
                .pr(1.)
                .child(
                    el().w_full()
                        .h(bar_height(value, top))
                        .fill(if index + 1 == count {
                            t.accent
                        } else {
                            earlier
                        }),
                )
        }))
}

fn cells(cpu: String, memory: String, style: TextStyle, ink: rune::Color) -> [El; 2] {
    [(cpu, CPU_COLUMN), (memory, MEMORY_COLUMN)].map(|(value, width)| {
        row()
            .w(width)
            .justify_end()
            .child(figures(value, style).color(ink))
    })
}

fn header_row(t: &Theme) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.)
        .px(14.)
        .py(8.)
        .child(
            text("Process")
                .font(type_::META_MEDIUM)
                .color(t.secondary_text)
                .grow(1.),
        )
        .children(cells(
            "CPU".into(),
            "Memory".into(),
            type_::META_MEDIUM,
            t.secondary_text,
        ))
}

fn usage_row(
    label: &str,
    detail: Option<String>,
    usage: Usage,
    cpu_ready: bool,
    nested: bool,
    t: &Theme,
) -> El {
    let ink = if nested { t.secondary_text } else { t.text };
    let cpu = if cpu_ready {
        format_cpu(usage.cpu)
    } else {
        "—".into()
    };
    row()
        .w_full()
        .items_center()
        .gap(8.)
        .pl(if nested { 30. } else { 14. })
        .pr(14.)
        .py(if nested { 7. } else { 10. })
        .child(
            row()
                .items_baseline()
                .gap(8.)
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(text(label).font(type_::BODY).color(ink).shrink().truncate())
                .children(
                    detail.map(|detail| text(detail).font(type_::META).color(t.secondary_text)),
                ),
        )
        .children(cells(cpu, format_memory(usage.memory), type_::BODY, ink))
}

#[cfg(test)]
impl Statistics {
    pub(super) fn reading_memory(&self) -> Option<u64> {
        self.reading
            .as_ref()
            .map(|reading| reading.snapshot.total().memory)
    }
}

#[cfg(test)]
mod tests {
    use vela_core::usage::SshProcess;

    use super::*;

    fn ssh(pid: u32, processes: usize, cpu: f32, memory: u64) -> SshProcess {
        SshProcess {
            pid,
            processes,
            usage: Usage { cpu, memory },
        }
    }

    #[test]
    fn processes_group_by_the_connection_that_owns_them() {
        let snapshot = Snapshot {
            app: Usage::default(),
            ssh: vec![
                ssh(30, 1, 1., 10),
                ssh(10, 1, 2., 20),
                ssh(11, 2, 3., 30),
                ssh(99, 1, 4., 40),
            ],
            cpu_ready: true,
        };
        let owners = vec![
            ("alpha".to_owned(), vec![10, 11]),
            ("beta".to_owned(), vec![30]),
            ("gamma".to_owned(), vec![50]),
        ];
        let reading = attribute(&snapshot, &owners);
        assert_eq!(
            reading.servers,
            [
                ServerUsage {
                    name: "alpha".into(),
                    processes: 3,
                    usage: Usage {
                        cpu: 5.,
                        memory: 50
                    },
                },
                ServerUsage {
                    name: "beta".into(),
                    processes: 1,
                    usage: Usage {
                        cpu: 1.,
                        memory: 10
                    },
                },
            ]
        );
        assert_eq!(
            reading.other,
            Some(ServerUsage {
                name: "Other".into(),
                processes: 1,
                usage: Usage {
                    cpu: 4.,
                    memory: 40
                },
            })
        );
    }

    #[test]
    fn a_pid_counts_once_for_its_first_owner() {
        let snapshot = Snapshot {
            ssh: vec![ssh(10, 1, 1., 10)],
            ..Snapshot::default()
        };
        let owners = vec![
            ("alpha".to_owned(), vec![10]),
            ("beta".to_owned(), vec![10]),
        ];
        let reading = attribute(&snapshot, &owners);
        assert_eq!(reading.servers.len(), 1);
        assert_eq!(reading.servers[0].name, "alpha");
        assert!(reading.other.is_none());
    }

    #[test]
    fn figures_use_decimal_units_and_one_decimal_percent() {
        assert_eq!(format_cpu(0.), "0.0%");
        assert_eq!(format_cpu(123.456), "123.5%");
        assert_eq!(format_memory(512_000), "512 KB");
        assert_eq!(format_memory(182_400_000), "182.4 MB");
        assert_eq!(format_memory(1_250_000_000), "1.25 GB");
        assert_eq!(processes_label(1), "1 process");
        assert_eq!(processes_label(3), "3 processes");
    }

    #[test]
    fn the_scale_leaves_headroom_above_the_peak() {
        assert_eq!(scale_top([2., 8., 4.].into_iter(), 1.), 8. * 1.15);
        assert_eq!(scale_top(std::iter::empty(), 1.), 1.15);
    }
}
