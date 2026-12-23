//! Settings → MCP: the global switch, agents, behaviour and privacy, the
//! permission profiles with the rule tester, and rollback storage.

use rune::{El, TextEdit, Transition, Tx, col, el, row, text};
use vela_mcp::{
    EvalContext, McpConfig, PolicyEngine, ROLLBACK_DIR_NAME, RollbackStore,
    config::{HeadlessAskBehavior, RollbackConfig},
    presets,
};
use vela_mcp_host::model::{
    Tone, decision_label, profile_summary, profile_usage, rollback_limits, simulation_tone,
};

use super::{
    Confirmation, Content, Event, Select, Target, View, badge, config_error, ellipsis, heading,
    input, line, muted, select_button, small, small_danger, stack, technical,
};
use crate::{
    App,
    components::{
        button::{ButtonStyle, Variant, small_button},
        segmented::segmented,
        switch::switch,
    },
    dev,
    files::metadata::format_size,
    icons::{IconName, sized},
    settings::field::{group, row_with, section, subtitle},
    theme::{Theme, type_},
    workspace::Workspace,
};

const MIB: u64 = 1024 * 1024;
const TIMEOUTS: [u64; 3] = [60, 180, 300];

pub const ENABLED: &str = "mcp-enabled";
pub const HEADLESS: &str = "mcp-headless";
pub const TIMEOUT: &str = "mcp-timeout";
pub const HIDE: &str = "mcp-hide";
pub const CONTEXT: &str = "mcp-context";
pub const CONNECT: &str = "connect-agents";
pub const NEW_PROFILE: &str = "new-mcp-profile";
pub const TEST_RULE: &str = "mcp-test-rule";
pub const SIMULATOR: &str = "mcp-sim-input";
pub const SIMULATE: &str = "mcp-simulate";
pub const STORAGE: &str = "mcp-advanced-storage";
pub const SOCKET: &str = "mcp-socket";
pub const BACKUP: &str = "mcp-backup";
pub const BACKUP_LIMITS: &str = "mcp-backup-limits";
pub const BACKUP_OPEN: &str = "mcp-backup-open";
pub const BACKUP_CLEAR: &str = "mcp-backup-clear";

const LIMIT_LABELS: [(&str, &str); 3] = [
    ("Maximum per File (MiB)", "25"),
    ("Total Limit (MiB)", "100"),
    ("Keep Backups for (Hours)", "24"),
];

pub fn edit_profile_key(id: &str) -> String {
    format!("edit-mcp-profile-{id}")
}

pub fn limit_key(index: usize) -> String {
    format!("mcp-limit/{index}")
}

fn profile_key(id: &str) -> String {
    format!("p:{id}")
}

fn server_key(id: &str) -> String {
    format!("s:{id}")
}

impl Workspace {
    fn simulate_target(&self) -> Target {
        self.mcp
            .simulate_target
            .clone()
            .unwrap_or_else(|| Target::Profile("readonly".into()))
    }

    pub(super) fn simulator_choices(&self) -> (Vec<(String, String)>, String) {
        let profiles = self.mcp.config().map(presets::all_profiles);
        let choices = profiles
            .into_iter()
            .flatten()
            .map(|profile| {
                (
                    profile_key(&profile.id),
                    format!("Profile · {}", profile.name),
                )
            })
            .chain(self.servers.iter().map(|server| {
                (
                    server_key(&server.id),
                    format!("Server · {}", server.display_name()),
                )
            }))
            .collect();
        let selected = match self.simulate_target() {
            Target::Profile(id) => profile_key(&id),
            Target::Server(id) => server_key(&id),
        };
        (choices, selected)
    }

    pub(super) fn choose_simulator_target(&mut self, value: &str) {
        if let Some((kind, id)) = value.split_once(':') {
            self.mcp.simulate_target = Some(if kind == "s" {
                Target::Server(id.into())
            } else {
                Target::Profile(id.into())
            });
            self.mcp.simulation = None;
        }
    }

    pub fn run_simulation(&mut self) {
        let Some(config) = self.mcp.config() else {
            return;
        };
        let target = self.simulate_target();
        let (id, profile, server) = match &target {
            Target::Profile(id) => (id, id.as_str(), false),
            Target::Server(id) => (
                id,
                config
                    .servers
                    .get(id)
                    .map_or("readonly", |policy| policy.profile_id.as_str()),
                true,
            ),
        };
        if presets::resolve_profile(config, profile).is_none() {
            self.mcp.simulation = Some(Err("The selected profile no longer exists.".into()));
            return;
        }
        let context = EvalContext {
            home_dir: std::env::home_dir(),
            vela_config_dir: self.dir.clone(),
            ..EvalContext::default()
        };
        let decision = PolicyEngine::new(config.clone()).simulate_target(
            id,
            server,
            &self.mcp.simulator.text,
            &context,
        );
        self.mcp.simulation = Some(if decision.matched_rule == "unknown_simulated_input" {
            Err("Enter a tool and its arguments, for example fs_read /srv/app.log.".into())
        } else {
            Ok(decision)
        });
    }

    pub fn toggle_simulator(&mut self) {
        self.mcp.simulator_expanded = !self.mcp.simulator_expanded;
        if !self.mcp.simulator_expanded && self.mcp.select == Some(Select::Simulator) {
            self.mcp.select = None;
        }
    }

    pub fn choose_mcp_preset(&mut self, tx: &mut Tx) {
        if !self.mcp.is_open() {
            self.mcp.dialog = Some(View::ChoosePreset);
            self.start_mcp(tx);
        }
    }

    pub fn open_rollback_limits(&mut self, tx: &mut Tx) {
        let Some(config) = self.mcp.config() else {
            return;
        };
        let values = [
            config.rollback.max_file_bytes / MIB,
            config.rollback.max_total_bytes / MIB,
            config.rollback.retention_hours,
        ];
        self.mcp.dialog = Some(View::Limits(Box::new(
            values.map(|value| TextEdit::new(value.to_string().as_str())),
        )));
        self.start_mcp(tx);
    }

    fn current_limits(&self, fields: &[TextEdit; 3]) -> Option<RollbackConfig> {
        let [file, total, hours] = fields.each_ref().map(|field| field.text.as_str());
        rollback_limits(file, total, hours, self.mcp.config()?.rollback.enabled)
    }

    pub(super) fn save_rollback_limits(&mut self, tx: &mut Tx) {
        if let Some(View::Limits(fields)) = &self.mcp.dialog
            && let Some(limits) = self.current_limits(fields)
        {
            self.save_mcp(true, tx, |config| config.rollback = limits);
        }
    }

    pub fn ask_clear_backups(&mut self, tx: &mut Tx) {
        self.mcp.confirmation = Some(Confirmation::Clear);
        self.start_mcp(tx);
    }

    /// Clears the rollback backups, or shows their folder.
    pub fn rollback_action(&mut self, clear: bool, tx: &mut Tx) {
        let (Some(dir), Some(config)) = (&self.dir, self.mcp.config()) else {
            return;
        };
        let path = dir.join(ROLLBACK_DIR_NAME);
        let config = config.rollback.clone();
        if clear {
            self.finish_mcp(tx);
        }
        self.spawn_mcp("mcp-backups", move || {
            Event::BackupAction((|| {
                let store = RollbackStore::new(path, config)?;
                if clear {
                    store.clear().map(|_| ())
                } else {
                    dev::open_default(store.dir())
                }
            })())
        });
    }
}

fn format_backup_size(bytes: u64) -> String {
    if bytes < MIB {
        return format_size(bytes);
    }
    let value = format!("{:.1}", bytes as f64 / MIB as f64);
    format!("{} MiB", value.strip_suffix(".0").unwrap_or(&value))
}

/// The page.
pub fn page(ws: &Workspace, t: &Theme) -> El {
    let summary = if ws.mcp.scanning {
        "Checking for agents…".into()
    } else if ws.mcp.scan_error.is_some() {
        "Couldn’t check for agents".into()
    } else if let Some(scan) = &ws.mcp.scan {
        scan.connected_summary()
    } else {
        "No agents configured".to_owned()
    };
    let connect = row_with(
        "Connected Agents",
        Some(&summary),
        small_button(CONNECT, "Connect Agents…", Variant::Primary, t)
            .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_mcp_harnesses(tx)),
        t,
    );
    let mut panel = section().children(config_error(ws, t));
    let Some(config) = ws.mcp.config() else {
        panel = panel.child(group(vec![connect], t).key("mcp/server"));
        return if ws.mcp.loading {
            panel.child(muted("Loading mcp.toml…", t).key("mcp/busy"))
        } else {
            panel
        };
    };
    let enabled = config.enabled;
    let busy = ws.mcp.busy() || ws.mcp.conflict;
    let toggle = |key: &'static str, label: &str, on: bool, change: fn(&mut McpConfig, bool)| {
        let control = switch(key, label, on, !busy, t);
        if busy {
            return control;
        }
        control.on_press(move |s: &mut App, tx: &mut Tx| {
            s.ws.save_mcp(false, tx, |config| change(config, !on))
        })
    };
    let unavailable = busy.then_some("Unavailable");
    let top = row_with(
        "Local MCP Server",
        Some("Allow AI agents to work on authorized servers without sharing keys or passwords."),
        toggle(ENABLED, "Local MCP Server", enabled, |config, on| {
            config.enabled = on;
        }),
        t,
    );
    let timeout = config.approval_timeout_secs;
    let timeout_index = TIMEOUTS.iter().position(|&seconds| seconds == timeout);
    let timeout_detail = if timeout_index.is_some() {
        "Deny requests when the time runs out.".into()
    } else {
        format!("Currently {timeout} seconds. Requests are denied when the time runs out.")
    };
    let details = vec![
        row_with(
            "When Vela Is Closed",
            Some("Choose how to handle requests that require approval."),
            segmented(
                HEADLESS,
                "When Vela Is Closed",
                &[("Deny", unavailable), ("Open Vela", unavailable)],
                Some(usize::from(
                    config.headless_ask == HeadlessAskBehavior::OpenVela,
                )),
                t,
                |s: &mut App, index, tx| {
                    s.ws.save_mcp(false, tx, |config| {
                        config.headless_ask = if index == 0 {
                            HeadlessAskBehavior::Deny
                        } else {
                            HeadlessAskBehavior::OpenVela
                        };
                    })
                },
            ),
            t,
        ),
        row_with(
            "Approval Timeout",
            Some(&timeout_detail),
            segmented(
                TIMEOUT,
                "Approval Timeout",
                &[
                    ("1 min", unavailable),
                    ("3 min", unavailable),
                    ("5 min", unavailable),
                ],
                timeout_index,
                t,
                |s: &mut App, index, tx| {
                    s.ws.save_mcp(false, tx, |config| {
                        config.approval_timeout_secs = TIMEOUTS[index]
                    })
                },
            ),
            t,
        ),
        row_with(
            "Hide Server Addresses",
            Some("Show agents only server IDs, aliases, and notes."),
            toggle(
                HIDE,
                "Hide Server Addresses",
                config.hide_server_identity,
                |config, on| config.hide_server_identity = on,
            ),
            t,
        ),
        row_with(
            "Share Active Folder",
            Some("Share the currently open server and folder with agents."),
            toggle(
                CONTEXT,
                "Share Active Folder",
                config.share_ui_context,
                |config, on| config.share_ui_context = on,
            ),
            t,
        ),
    ];
    let dimmed = |element: El| {
        if enabled {
            element
        } else {
            element.opacity(0.88)
        }
    };
    panel = panel.child(group(vec![top, connect], t).key("mcp/server"));
    if busy {
        panel = panel.child(
            muted(
                if ws.mcp.conflict {
                    "Reload the configuration to make changes."
                } else if ws.mcp.loading {
                    "Loading mcp.toml…"
                } else if ws.mcp.saving {
                    "Saving changes…"
                } else {
                    "An MCP operation is in progress."
                },
                t,
            )
            .key("mcp/busy"),
        );
    }
    panel
        .child(dimmed(
            stack()
                .key("mcp/behavior")
                .w_full()
                .pt(12.)
                .child(subtitle("Behavior & Privacy", t))
                .child(group(details, t)),
        ))
        .child(dimmed(profiles(ws, config, t).key("mcp/profiles")))
        .child(dimmed(storage(ws, config, t).key("mcp/storage")))
}

fn profiles(ws: &Workspace, config: &McpConfig, t: &Theme) -> El {
    let mut rows = Vec::new();
    for profile in presets::all_profiles(config) {
        let builtin = !config
            .profiles
            .iter()
            .any(|candidate| candidate.id == profile.id);
        let count = profile_usage(config, &profile.id);
        let id = profile.id.clone();
        rows.push(
            row()
                .key(format!("{}/row", edit_profile_key(&id)))
                .w_full()
                .px(14.)
                .py(8.)
                .items_center()
                .justify_between()
                .gap(8.)
                .child(
                    stack()
                        .gap(4.)
                        .grow(1.)
                        .shrink()
                        .child(
                            row()
                                .flex_wrap()
                                .items_center()
                                .gap(4.)
                                .child(heading(profile.name.clone(), t).shrink().truncate())
                                .child(badge(
                                    if builtin {
                                        "Built-in".into()
                                    } else if count == 1 {
                                        "1 server".into()
                                    } else {
                                        format!("{count} servers")
                                    },
                                    Tone::Neutral,
                                    t,
                                )),
                        )
                        .child(muted(
                            if profile.description.is_empty() {
                                profile_summary(&profile).join(" · ")
                            } else {
                                profile.description.clone()
                            },
                            t,
                        )),
                )
                .child(
                    small(
                        edit_profile_key(&id),
                        if builtin { "View" } else { "Edit" },
                        t,
                    )
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        s.ws.open_mcp_profile(&id, false, tx)
                    }),
                ),
        );
    }
    let expanded = ws.mcp.simulator_expanded;
    let mut tester = col()
        .key("mcp/tester")
        .child_exit(Transition::none())
        .w_full()
        .child(
            disclosure(TEST_RULE, "Test a Rule", None, expanded, t)
                .on_press(|s: &mut App| s.ws.toggle_simulator()),
        );
    if expanded {
        tester = tester.child(simulator(ws, t));
    }
    rows.push(tester);
    stack()
        .w_full()
        .pt(12.)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.)
                .child(subtitle("Permission Profiles", t))
                .child(
                    small(NEW_PROFILE, "New Profile…", t)
                        .on_press(|s: &mut App, tx: &mut Tx| s.ws.choose_mcp_preset(tx)),
                ),
        )
        .child(group(rows, t))
}

fn simulator(ws: &Workspace, t: &Theme) -> El {
    let (choices, selected) = ws.simulator_choices();
    let label = choices
        .iter()
        .find(|(id, _)| *id == selected)
        .map_or("Choose a Profile or Server", |(_, label)| label.as_str());
    let tester = stack()
        .key("mcp/simulator")
        .w_full()
        .px(14.)
        .py(8.)
        .child(select_button(ws, Select::Simulator, label, t))
        .child(
            row()
                .w_full()
                .gap(8.)
                .items_center()
                .child(
                    input(
                        ws,
                        SIMULATOR,
                        "Test a Rule",
                        &ws.mcp.simulator,
                        "Example: fs_read /srv/app.log",
                        true,
                        t,
                        |s| Some(&mut s.ws.mcp.simulator),
                    )
                    .grow(1.)
                    .shrink()
                    .min_w(0.)
                    .on_submit(|s: &mut App, _: &mut Tx| s.ws.run_simulation()),
                )
                .child(small(SIMULATE, "Test", t).on_press(|s: &mut App| s.ws.run_simulation())),
        );
    match &ws.mcp.simulation {
        Some(Ok(decision)) => tester
            .child(muted(decision.reason.clone(), t).key("mcp/simulator-reason"))
            .child(
                row()
                    .key("mcp/simulator-rule")
                    .w_full()
                    .gap(8.)
                    .items_center()
                    .child(
                        row()
                            .flex_wrap()
                            .grow(1.)
                            .shrink()
                            .min_w(0.)
                            .gaps(0., 4.)
                            .child(muted("Matched rule:", t))
                            .child(technical(decision.matched_rule.clone(), t)),
                    )
                    .child(badge(
                        decision_label(decision.outcome),
                        simulation_tone(decision),
                        t,
                    )),
            ),
        Some(Err(error)) => tester.child(
            muted(error.clone(), t)
                .key("mcp/simulator-error")
                .color(t.danger),
        ),
        None => tester,
    }
}

fn storage(ws: &Workspace, config: &McpConfig, t: &Theme) -> El {
    let limits = &config.rollback;
    let usage = match &ws.mcp.usage {
        Some(Ok(usage)) => format!(
            "{} / {}",
            format_backup_size(usage.total_bytes),
            format_backup_size(limits.max_total_bytes)
        ),
        Some(Err(_)) => "Usage unavailable".into(),
        None => "Checking usage…".into(),
    };
    let expanded = ws.mcp.advanced_expanded;
    let summary = if limits.enabled {
        format!("Rollback on · {usage}")
    } else {
        "Rollback off".into()
    };
    let mut storage = col()
        .key("mcp/storage-rows")
        .child_exit(Transition::none())
        .w_full()
        .child(
            disclosure(
                STORAGE,
                "Advanced & Storage",
                (!expanded).then_some(summary),
                expanded,
                t,
            )
            .on_press(|s: &mut App| s.ws.mcp.advanced_expanded = !s.ws.mcp.advanced_expanded),
        );
    if expanded {
        let detail = match &ws.mcp.usage {
            Some(Ok(stored)) if stored.count == 1 => format!("1 backup · {usage}"),
            Some(Ok(stored)) => format!("{} backups · {usage}", stored.count),
            _ => usage,
        };
        let socket = vela_mcp::ipc::socket_path(None)
            .map_or_else(|error| error.to_string(), |path| path.display().to_string());
        storage = storage
            .child(line(t).key("line/1"))
            .child(rollback(ws, limits.enabled, &detail, t).key("mcp/rollback"))
            .child(line(t).key("line/2"))
            .child(
                stack()
                    .key("mcp/socket")
                    .w_full()
                    .gap(4.)
                    .px(14.)
                    .py(8.)
                    .child(heading(
                        if cfg!(windows) {
                            "Local Pipe"
                        } else {
                            "Local Socket"
                        },
                        t,
                    ))
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .gap(8.)
                            .child(ellipsis(socket, t).key(SOCKET).font(type_::MONO_META))
                            .child(row().border_sides([0., 0., 0., 1.], t.border).pl(8.).child(
                                text("stdio").font(type_::MONO_META).color(t.secondary_text),
                            )),
                    ),
            );
    }
    stack().w_full().pt(12.).child(group(vec![storage], t))
}

fn rollback(ws: &Workspace, enabled: bool, usage: &str, t: &Theme) -> El {
    let busy = ws.mcp.busy() || ws.mcp.conflict;
    let mut toggle = switch(BACKUP, "Rollback Backups", enabled, !busy, t);
    if !busy {
        toggle = toggle.on_press(move |s: &mut App, tx: &mut Tx| {
            s.ws.save_mcp(false, tx, |config| config.rollback.enabled = !enabled)
        });
    }
    col()
        .child_exit(Transition::none())
        .w_full()
        .child(row_with("Rollback Backups", Some(usage), toggle, t))
        .child(
            row()
                .flex_wrap()
                .gap(4.)
                .px(14.)
                .pb(8.)
                .child(
                    small(BACKUP_LIMITS, "Limits…", t)
                        .on_press(|s: &mut App, tx: &mut Tx| s.ws.open_rollback_limits(tx)),
                )
                .child(
                    small(BACKUP_OPEN, "Open Folder", t)
                        .on_press(|s: &mut App, tx: &mut Tx| s.ws.rollback_action(false, tx)),
                )
                .child(
                    small_danger(BACKUP_CLEAR, "Clear…", t)
                        .on_press(|s: &mut App, tx: &mut Tx| s.ws.ask_clear_backups(tx)),
                ),
        )
        .children(
            ws.mcp
                .usage
                .as_ref()
                .and_then(|usage| usage.as_ref().err())
                .map(|error| {
                    muted(error.clone(), t)
                        .key("mcp/usage-error")
                        .color(t.danger)
                        .px(14.)
                        .pb(8.)
                }),
        )
}

pub(super) fn limits_dialog(ws: &Workspace, fields: &[TextEdit; 3], t: &Theme) -> Content {
    let valid = ws.current_limits(fields).is_some();
    let mut body = stack().w_full();
    for (index, (field, (label, placeholder))) in fields.iter().zip(LIMIT_LABELS).enumerate() {
        body = body.child(
            stack()
                .key(format!("{}/field", limit_key(index)))
                .w_full()
                .gap(4.)
                .child(heading(label, t))
                .child(
                    input(
                        ws,
                        limit_key(index),
                        label,
                        field,
                        placeholder,
                        false,
                        t,
                        move |s| match &mut s.ws.mcp.dialog {
                            Some(View::Limits(fields)) => Some(&mut fields[index]),
                            _ => None,
                        },
                    )
                    .on_submit(|s: &mut App, tx: &mut Tx| s.ws.confirm_mcp(tx)),
                ),
        );
    }
    if !valid {
        body = body.child(
            muted(
                "Enter positive whole numbers. The per-file limit must fit within the total limit.",
                t,
            )
            .key("mcp/limits-error")
            .color(t.danger),
        );
    }
    (
        "Rollback Limits".into(),
        body.children(config_error(ws, t)),
        String::new(),
        Some("Save"),
        valid && !ws.mcp.busy() && !ws.mcp.conflict,
    )
}

/// A row that opens the rest of its group, with a summary while closed.
fn disclosure(
    key: &'static str,
    label: &'static str,
    summary: Option<String>,
    expanded: bool,
    t: &Theme,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .expanded(expanded)
        .focusable(true)
        .w_full()
        .items_center()
        .gap(8.)
        .px(14.)
        .py(8.)
        .border(1., rune::Color::TRANSPARENT)
        .radius(8.)
        .ghost_button(t)
        .child(
            sized(
                if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                14.,
            )
            .color(t.secondary_text),
        )
        .child(heading(label, t))
        .child(el().grow(1.))
        .children(summary.map(|summary| {
            text(summary)
                .font(type_::META)
                .color(t.secondary_text)
                .shrink()
                .min_w(0.)
                .truncate()
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_sizes_drop_a_zero_decimal() {
        assert_eq!(format_backup_size(100 * MIB), "100 MiB");
        assert_eq!(format_backup_size(MIB + MIB / 2), "1.5 MiB");
    }
}
