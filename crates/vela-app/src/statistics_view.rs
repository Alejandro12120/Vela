//! Settings → Statistics: live CPU and memory use of Vela and its `ssh`
//! processes. Sampling runs only while the section is on screen.

use super::*;

use std::{collections::VecDeque, sync::Arc, sync::LazyLock, time::Duration};

use gpui::{FontFeatures, Task};
use vela_core::usage::{MEMORY_KIND, Sampler, Snapshot, Usage};

use crate::workspace::Connection;

/// Seconds of history the graphs keep.
const HISTORY: usize = 60;
const INTERVAL: Duration = Duration::from_secs(1);
const GRAPH_HEIGHT: f32 = 44.;
/// Smallest CPU scale. Idle readings move in steps of one scheduler tick
/// (1% at 100 Hz) and would otherwise fill the graph.
const CPU_SCALE_FLOOR: f32 = 10.;
const CPU_COLUMN: f32 = 56.;
const MEMORY_COLUMN: f32 = 76.;

static TABULAR: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));

/// Live sampling state. Dropping it cancels the sampling task.
pub(super) struct Statistics {
    _task: Task<()>,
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
    let mut servers: Vec<ServerUsage> = Vec::new();
    let mut other: Option<ServerUsage> = None;
    for process in &snapshot.ssh {
        let owner = owners
            .iter()
            .find(|(_, pids)| pids.contains(&process.pid))
            .map(|(name, _)| name);
        let row = match owner {
            Some(name) => match servers.iter().position(|row| &row.name == name) {
                Some(index) => &mut servers[index],
                None => {
                    servers.push(ServerUsage {
                        name: name.clone(),
                        processes: 0,
                        usage: Usage::default(),
                    });
                    servers.last_mut().unwrap()
                }
            },
            None => other.get_or_insert_with(|| ServerUsage {
                name: "Other".into(),
                processes: 0,
                usage: Usage::default(),
            }),
        };
        row.processes += process.processes;
        row.usage.cpu += process.usage.cpu;
        row.usage.memory += process.usage.memory;
    }
    servers.sort_by_key(|row| {
        owners
            .iter()
            .position(|(name, _)| name == &row.name)
            .unwrap_or(usize::MAX)
    });
    Reading {
        snapshot: snapshot.clone(),
        servers,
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

/// Upper bound of a graph's scale: the peak plus headroom, never below `floor`.
fn scale_top(values: impl Iterator<Item = f32>, floor: f32) -> f32 {
    values.fold(floor, f32::max) * 1.15
}

impl Workspace {
    /// Starts sampling when Statistics is the open page and stops otherwise.
    pub(super) fn sync_statistics(&mut self, cx: &mut Context<Self>) {
        let wanted = self.settings_page.is_open()
            && self.settings_page.section == SettingsSection::Statistics;
        match (wanted, self.settings_page.statistics.is_some()) {
            (true, false) => {
                crate::dev::log("Statistics: sampling started");
                let task = cx.spawn(async move |this, cx| {
                    let mut sampler = Sampler::new();
                    loop {
                        let (back, result) = cx
                            .background_executor()
                            .spawn(async move {
                                let result = sampler.sample();
                                (sampler, result)
                            })
                            .await;
                        sampler = back;
                        if this
                            .update(cx, |this, cx| this.record_statistics(result, cx))
                            .is_err()
                        {
                            return;
                        }
                        cx.background_executor().timer(INTERVAL).await;
                    }
                });
                self.settings_page.statistics = Some(Statistics {
                    _task: task,
                    reading: None,
                    error: None,
                    history: VecDeque::with_capacity(HISTORY),
                });
            }
            (false, true) => {
                self.settings_page.statistics = None;
                crate::dev::log("Statistics: sampling stopped");
            }
            _ => {}
        }
    }

    fn record_statistics(&mut self, result: std::io::Result<Snapshot>, cx: &mut Context<Self>) {
        let owners = self.statistics_owners(cx);
        let Some(statistics) = &mut self.settings_page.statistics else {
            return;
        };
        match result {
            Ok(snapshot) => {
                let reading = attribute(&snapshot, &owners);
                if crate::dev::logging() {
                    let total = snapshot.total();
                    let ssh = snapshot.ssh_usage();
                    crate::dev::log(format_args!(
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
                statistics.reading = Some(reading);
                statistics.error = None;
            }
            Err(error) => statistics.error = Some(error.to_string()),
        }
        cx.notify();
    }

    /// Each connected server's display name with the PIDs of its master,
    /// SFTP channel and terminals.
    fn statistics_owners(&self, cx: &gpui::App) -> Vec<(String, Vec<u32>)> {
        self.servers
            .iter()
            .filter_map(|server| match self.connections.get(&server.id) {
                Some(Connection::Connected { session, panes }) => {
                    let mut pids = session.process_ids().to_vec();
                    pids.extend(
                        panes
                            .terminals
                            .iter()
                            .filter_map(|terminal| terminal.read(cx).process_id()),
                    );
                    Some((server.display_name().to_owned(), pids))
                }
                _ => None,
            })
            .collect()
    }

    pub(super) fn statistics_section(&self, theme: Theme) -> Div {
        let statistics = self.settings_page.statistics.as_ref();
        let reading = statistics.and_then(|statistics| statistics.reading.as_ref());
        let history: Vec<Usage> = statistics
            .map(|statistics| statistics.history.iter().copied().collect())
            .unwrap_or_default();
        let cpu_ready = reading.is_some_and(|reading| reading.snapshot.cpu_ready);
        let total = reading.map(|reading| reading.snapshot.total());

        let cpu_peak = history.iter().map(|usage| usage.cpu).fold(0., f32::max);
        let memory_peak = history.iter().map(|usage| usage.memory).max().unwrap_or(0);
        let cpu_tile = tile(
            "statistics-cpu",
            "CPU",
            total
                .filter(|_| cpu_ready)
                .map_or_else(|| "—".into(), |total| format_cpu(total.cpu)),
            (!history.is_empty()).then(|| format!("Peak {}", format_cpu(cpu_peak))),
            history.iter().map(|usage| usage.cpu).collect(),
            scale_top(history.iter().map(|usage| usage.cpu), CPU_SCALE_FLOOR),
            theme,
        );
        let memory_tile = tile(
            "statistics-memory",
            "Memory",
            total.map_or_else(|| "—".into(), |total| format_memory(total.memory)),
            (!history.is_empty()).then(|| format!("Peak {}", format_memory(memory_peak))),
            history.iter().map(|usage| usage.memory as f32).collect(),
            scale_top(history.iter().map(|usage| usage.memory as f32), 1.),
            theme,
        );

        let mut page = section()
            .debug_selector(|| "statistics".into())
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .w_full()
                    .child(cpu_tile)
                    .child(memory_tile),
            )
            .child(div().pt(px(12.)).child(subtitle("Breakdown")));

        let mut rows = vec![header_row(theme)];
        match reading {
            Some(reading) => {
                let snapshot = &reading.snapshot;
                rows.push(usage_row(
                    "Vela".into(),
                    None,
                    snapshot.app,
                    cpu_ready,
                    false,
                    theme,
                ));
                let count = snapshot.ssh_processes();
                rows.push(usage_row(
                    "SSH Processes".into(),
                    Some(if count == 0 {
                        "None running".into()
                    } else {
                        processes_label(count)
                    }),
                    snapshot.ssh_usage(),
                    cpu_ready,
                    false,
                    theme,
                ));
                for row in reading.servers.iter().chain(&reading.other) {
                    rows.push(usage_row(
                        row.name.clone(),
                        Some(processes_label(row.processes)),
                        row.usage,
                        cpu_ready,
                        true,
                        theme,
                    ));
                }
            }
            None => rows.push(
                div()
                    .px(px(14.))
                    .py(px(11.))
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child("Measuring…"),
            ),
        }
        page = page.child(settings_group(theme, rows));

        if let Some(error) = statistics.and_then(|statistics| statistics.error.as_ref()) {
            page = page.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.danger)
                    .child(format!("Couldn't read the process table: {error}")),
            );
        }

        page.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .text_size(px(12.))
                .text_color(theme.secondary_text)
                .child(
                    "Updated every second while this page is open. Graphs show the last \
                     minute of Vela plus its SSH processes.",
                )
                .child(
                    "CPU is a share of one core: 100% is one fully used core, so the \
                     total can pass 100% on a multi-core machine.",
                )
                .child(format!(
                    "Memory is {MEMORY_KIND}. Memory shared between processes counts \
                     once for each."
                )),
        )
    }
}

/// A headline figure with its one-minute graph.
#[allow(clippy::too_many_arguments)]
fn tile(
    id: &'static str,
    label: &'static str,
    value: String,
    peak: Option<String>,
    values: Vec<f32>,
    top: f32,
    theme: Theme,
) -> Div {
    div()
        .debug_selector(move || id.into())
        .flex()
        .flex_col()
        .gap(px(8.))
        .flex_1()
        .min_w_0()
        .p(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.sidebar)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .text_size(px(12.))
                .text_color(theme.secondary_text)
                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                .children(peak.map(|peak| {
                    div()
                        .min_w_0()
                        .truncate()
                        .font_features(TABULAR.clone())
                        .child(peak)
                })),
        )
        .child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::MEDIUM)
                .font_features(TABULAR.clone())
                .text_color(theme.text)
                .child(value),
        )
        .child(graph(values, top, theme))
}

/// One column per second for the last minute, newest at the right edge and
/// in the full accent. Quads keep path tessellation out of the binary.
fn graph(values: Vec<f32>, top: f32, theme: Theme) -> impl IntoElement {
    let latest = theme.accent;
    let earlier = gpui::Rgba { a: 0.45, ..latest };
    let baseline = theme.border;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (left, width) = (bounds.origin.x, bounds.size.width);
            let bottom = bounds.origin.y + bounds.size.height - px(1.);
            window.paint_quad(gpui::fill(
                Bounds::new(point(left, bottom), gpui::size(width, px(1.))),
                baseline,
            ));
            if top <= 0. {
                return;
            }
            let slot = width / HISTORY as f32;
            let gap = if slot > px(3.) { px(1.) } else { px(0.) };
            let height = bounds.size.height - px(1.);
            for (index, value) in values.iter().enumerate() {
                let fraction = (value / top).clamp(0., 1.);
                if fraction <= 0. {
                    continue;
                }
                // Any nonzero reading stays visible.
                let bar = (height * fraction).max(px(1.));
                let x = left + width - slot * (values.len() - index) as f32;
                let color = if index + 1 == values.len() {
                    latest
                } else {
                    earlier
                };
                window.paint_quad(gpui::fill(
                    Bounds::new(point(x, bottom - bar), gpui::size(slot - gap, bar)),
                    color,
                ));
            }
        },
    )
    .w_full()
    .h(px(GRAPH_HEIGHT))
}

fn value_cells(cpu: String, memory: String) -> [Div; 2] {
    [
        div()
            .flex_none()
            .w(px(CPU_COLUMN))
            .flex()
            .justify_end()
            .font_features(TABULAR.clone())
            .child(cpu),
        div()
            .flex_none()
            .w(px(MEMORY_COLUMN))
            .flex()
            .justify_end()
            .font_features(TABULAR.clone())
            .child(memory),
    ]
}

fn header_row(theme: Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(14.))
        .py(px(8.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.secondary_text)
        .child(div().flex_1().min_w_0().child("Process"))
        .children(value_cells("CPU".into(), "Memory".into()))
}

fn usage_row(
    label: String,
    detail: Option<String>,
    usage: Usage,
    cpu_ready: bool,
    nested: bool,
    theme: Theme,
) -> Div {
    let cpu = if cpu_ready {
        format_cpu(usage.cpu)
    } else {
        "—".into()
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .pl(px(if nested { 30. } else { 14. }))
        .pr(px(14.))
        .py(px(if nested { 7. } else { 10. }))
        .text_size(px(13.))
        .text_color(if nested {
            theme.secondary_text
        } else {
            theme.text
        })
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .flex_1()
                .min_w_0()
                .child(div().min_w_0().truncate().child(label))
                .children(detail.map(|detail| {
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(theme.secondary_text)
                        .child(detail)
                })),
        )
        .children(value_cells(cpu, format_memory(usage.memory)))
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
