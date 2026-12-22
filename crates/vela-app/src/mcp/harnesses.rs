//! Connect Agents: finds the installed agents, marks changes to their
//! configuration, shows each as a dry-run diff and applies them together.

use std::{io, time::Instant};

use rune::{El, TextStyle, Transition, Tx, col, row, text};
use vela_mcp::harness::{self, HarnessEnv, HarnessId};
use vela_mcp_host::model::{
    Change, DiffLine, HarnessResults, HarnessScan, PendingChanges, classify_diff_line, harness_row,
};

use super::{
    Confirmation, Event, View, badge, disabled_button, ellipsis, heading, muted, small, stack,
    tone_color,
};
use crate::{
    App,
    components::modal,
    dev,
    settings::field::group,
    theme::{Theme, type_},
    workspace::Workspace,
};

pub const DETECT: &str = "detect-mcp";
const CODE: TextStyle = TextStyle::new(11., 400.).lh(15.).mono();
const CODE_MEDIUM: TextStyle = TextStyle::new(11., 500.).lh(15.).mono();

pub fn change_key(index: usize) -> String {
    format!("harness-change/{index}")
}

pub fn diff_key(index: usize) -> String {
    format!("harness-show-diff/{index}")
}

pub fn snippet_key(index: usize) -> String {
    format!("show-snippet/{index}")
}

/// 0 copies the manual setup; agents count from 1.
pub fn copy_key(key: usize) -> String {
    format!("copy-mcp/{key}")
}

impl Workspace {
    pub fn open_mcp_harnesses(&mut self, tx: &mut Tx) {
        if self.dialog.is_some() || self.mcp.is_open() {
            return;
        }
        self.mcp.dialog = Some(View::Harnesses);
        self.mcp.results.clear();
        self.start_mcp(tx);
        self.scan_mcp_harnesses();
    }

    pub fn scan_mcp_harnesses(&mut self) {
        if self.mcp.scanning || self.mcp.applying {
            return;
        }
        self.mcp.scanning = true;
        self.mcp.scan_error = None;
        self.mcp.pending = PendingChanges::default();
        self.mcp.diff = None;
        // Tests never look at the real agents.
        let isolated = cfg!(test).then(|| self.dir.clone().unwrap_or_default());
        self.spawn_mcp("mcp-scan", move || {
            let env = match isolated {
                Some(dir) => Ok(HarnessEnv::isolated(
                    dir.join("mcp-test-harnesses"),
                    harness::TargetOs::Linux,
                )),
                None => HarnessEnv::from_process(),
            };
            Event::Scanned(env.and_then(HarnessScan::load))
        });
    }

    pub(super) fn harnesses_scanned(&mut self, result: io::Result<HarnessScan>) {
        self.mcp.scanning = false;
        match result {
            Ok(scan) => self.mcp.scan = Some(scan),
            Err(error) => {
                self.mcp.scan = None;
                self.mcp.scan_error =
                    Some(format!("Couldn’t check the agents’ configuration. {error}"));
            }
        }
        // `VELA_DEV_MCP_DIFF`.
        if matches!(self.mcp.dialog, Some(View::Harnesses))
            && let Some(preview) = dev::mcp_diff()
            && let Some((id, action)) = self.mcp.scan.as_ref().and_then(|scan| {
                scan.statuses
                    .iter()
                    .find(|(id, _)| id.id() == preview)
                    .and_then(|(id, status)| {
                        harness_row(status)
                            .action
                            .filter(|action| *action != Change::Replace)
                            .map(|action| (*id, action))
                    })
            })
        {
            self.toggle_harness_change(id, action);
            self.preview_harness_change(id);
        }
    }

    pub(super) fn toggle_harness_change(&mut self, id: HarnessId, action: Change) {
        self.mcp.pending.toggle(id, action);
        if self.mcp.diff.as_ref().is_some_and(|(open, _)| *open == id) {
            self.mcp.diff = None;
        }
    }

    /// Marks or unmarks a change. Replacing an entry Vela didn't write asks first.
    fn queue_harness_change(&mut self, id: HarnessId, action: Change, tx: &mut Tx) {
        if self.mcp.applying || self.mcp.scanning {
            return;
        }
        if action == Change::Replace && self.mcp.pending.get(id).is_none() {
            self.mcp.confirmation = Some(Confirmation::Replace(id));
            self.start_mcp(tx);
        } else {
            self.toggle_harness_change(id, action);
        }
    }

    pub fn preview_harness_change(&mut self, id: HarnessId) {
        if self.mcp.diff.as_ref().is_some_and(|(open, _)| *open == id) {
            self.mcp.diff = None;
            return;
        }
        let (Some(action), Some(scan)) = (self.mcp.pending.get(id), &self.mcp.scan) else {
            return;
        };
        let scan = scan.clone();
        self.mcp.diff = Some((id, None));
        self.mcp.diff_scroll = [0.; 3];
        self.spawn_mcp("mcp-diff", move || {
            Event::Diff(id, action, scan.preview(id, action))
        });
    }

    pub(super) fn harness_diff_ready(&mut self, id: HarnessId, action: Change, diff: String) {
        let current = self.mcp.pending.get(id) == Some(action);
        if let Some((open, text)) = &mut self.mcp.diff
            && *open == id
            && current
        {
            *text = Some(diff);
        }
    }

    pub fn apply_mcp_harnesses(&mut self) {
        if !self
            .mcp
            .pending
            .can_apply(self.mcp.scanning || self.mcp.applying)
        {
            return;
        }
        let Some(scan) = self.mcp.scan.clone() else {
            return;
        };
        let pending = self.mcp.pending.ordered();
        self.mcp.applying = true;
        self.mcp.results.clear();
        self.spawn_mcp("mcp-apply", move || {
            let (results, scan) = scan.apply(pending);
            Event::Applied(results, scan)
        });
    }

    pub(super) fn harnesses_applied(&mut self, results: HarnessResults, scan: HarnessScan) {
        self.mcp.applying = false;
        self.mcp.pending = PendingChanges::default();
        self.mcp.diff = None;
        self.mcp.results = results;
        self.mcp.scan = Some(scan);
    }

    fn copy_mcp_snippet(&mut self, key: usize, snippet: String, tx: &mut Tx) {
        tx.copy(snippet);
        self.mcp.copied = Some((key, Instant::now()));
        tx.wake_after(super::COPIED);
    }
}

pub(super) fn body(ws: &Workspace, t: &Theme) -> El {
    let mcp = &ws.mcp;
    let busy = mcp.scanning || mcp.applying;
    let mut body = stack().w_full().child(
        row()
            .key("harness-intro")
            .child_exit(Transition::none())
            .w_full()
            .items_start()
            .gap(12.)
            .justify_between()
            .child(
                muted(
                    "Connect installed agents to Vela alongside their existing MCP servers.",
                    t,
                )
                .shrink(),
            )
            .child(if busy {
                disabled_button(
                    if mcp.applying {
                        "Applying changes…"
                    } else {
                        "Checking for agents…"
                    },
                    t,
                )
            } else {
                small(DETECT, "Check Again", t)
                    .on_press(|s: &mut App, _: &mut Tx| s.ws.scan_mcp_harnesses())
            }),
    );
    if let Some(error) = &mcp.scan_error {
        body = body.child(
            text(error.clone())
                .key("harness-error")
                .font(type_::BODY)
                .color(t.danger)
                .wrap(),
        );
    }
    let Some(scan) = &mcp.scan else {
        return body;
    };
    if scan.detected_count() == 0 {
        body = body.child(
            muted("No agents found. Use the manual setup below.", t)
                .key("harness-none")
                .w_full()
                .px(12.)
                .py(8.)
                .radius(6.)
                .fill(t.warning_bg)
                .color(t.warning),
        );
    }
    let rows = scan
        .statuses
        .iter()
        .enumerate()
        .map(|(index, (id, status))| agent(ws, scan, index, *id, status, t))
        .collect();
    let snippet = harness::snippet(HarnessId::Cursor, &scan.command);
    body = body.child(group(rows, t).key("harness-agents")).child(
        ellipsis(
            format!("Executable: {}", scan.command.program().display()),
            t,
        )
        .key("harness-executable")
        .font(type_::MONO_META),
    );
    if scan.development_program {
        body = body.child(
            muted(
                "Deleting this development build will disconnect agents that use it.",
                t,
            )
            .key("harness-development")
            .color(t.warning),
        );
    }
    body.child(
        stack()
            .key("harness-manual")
            .w_full()
            .gap(4.)
            .child(
                row()
                    .child_exit(Transition::none())
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(8.)
                    .child(muted("Manual Setup for Other Agents", t).shrink())
                    .child(copy_button(ws, 0, "Copy JSON", snippet.clone(), t)),
            )
            .child(code_box("harness-manual-json", &snippet, None, t)),
    )
}

fn agent(
    ws: &Workspace,
    scan: &HarnessScan,
    index: usize,
    id: HarnessId,
    status: &harness::HarnessStatus,
    t: &Theme,
) -> El {
    let mcp = &ws.mcp;
    let busy = mcp.scanning || mcp.applying;
    let agent = harness_row(status);
    let pending = mcp.pending.get(id);
    let (label, tone) = pending.map_or((agent.label, agent.tone), Change::pending);
    let mut info = col()
        .child_exit(Transition::none())
        .min_w(0.)
        .grow(1.)
        .shrink()
        .child(
            row()
                .key("name")
                .flex_wrap()
                .items_center()
                .gap(4.)
                .child(heading(id.display_name(), t))
                .child(badge(label, tone, t)),
        );
    if pending.is_some() {
        info = info.child(muted(agent.label, t).key("status"));
    }
    info = info
        .children(agent.path.map(|path| {
            ellipsis(format!("{} · stdio", scan.display_path(path)), t)
                .key("path")
                .font(type_::MONO_META)
        }))
        .children(agent.detail.map(|detail| ellipsis(detail, t).key("detail")))
        .children(mcp.results.get(&id).map(|(result, tone)| {
            ellipsis(result.clone(), t)
                .key("result")
                .color(tone_color(*tone, t))
        }));
    let mut actions = row().child_exit(Transition::none()).items_center().gap(4.);
    if let Some(action) = agent.action {
        let label = if pending.is_some() {
            "Unmark"
        } else {
            action.label()
        };
        actions = actions.child(if busy {
            disabled_button(label, t)
        } else {
            small(change_key(index), label, t)
                .on_press(move |s: &mut App, tx: &mut Tx| s.ws.queue_harness_change(id, action, tx))
        });
    }
    if pending.is_some() {
        let open = mcp.diff.as_ref().is_some_and(|(open, _)| *open == id);
        let label = if open { "Hide Changes" } else { "View Changes" };
        actions = actions.child(if busy {
            disabled_button(label, t)
        } else {
            small(diff_key(index), label, t)
                .on_press(move |s: &mut App, _: &mut Tx| s.ws.preview_harness_change(id))
        });
    }
    let mut element = stack()
        .key(format!("harness/{index}"))
        .w_full()
        .px(12.)
        .py(8.)
        .child(
            row()
                .key("summary")
                .w_full()
                .items_center()
                .gap(8.)
                .child(info)
                .child(actions),
        );
    if let Some(snippet) = agent.snippet {
        let expanded = mcp.manual_preview == Some(id);
        let label = if expanded {
            "Hide Configuration"
        } else {
            "View Configuration"
        };
        element = element.child(
            row()
                .key("configuration")
                .child_exit(Transition::none())
                .w_full()
                .justify_end()
                .gap(4.)
                .child(if busy {
                    disabled_button(label, t)
                } else {
                    small(snippet_key(index), label, t).on_press(move |s: &mut App, _: &mut Tx| {
                        s.ws.mcp.manual_preview = (!expanded).then_some(id);
                    })
                })
                .child(copy_button(
                    ws,
                    index + 1,
                    "Copy Configuration",
                    snippet.to_owned(),
                    t,
                )),
        );
        if expanded {
            element = element.child(code_box(
                format!("harness-snippet/{index}"),
                snippet,
                None,
                t,
            ));
        }
    }
    if let Some((open, diff)) = &mcp.diff
        && *open == id
        && let (Some(change), Some(path)) = (pending, agent.path)
    {
        element = element.child(
            stack()
                .key("changes")
                .w_full()
                .gap(4.)
                .child(muted(change.summary(&scan.display_path(path)), t))
                .child(code_box(
                    format!("harness-diff/{index}"),
                    diff.as_deref().unwrap_or("Preparing changes…"),
                    Some(mcp.diff_scroll),
                    t,
                )),
        );
    }
    element
}

fn copy_button(ws: &Workspace, key: usize, label: &str, snippet: String, t: &Theme) -> El {
    if ws.mcp.applying || ws.mcp.scanning {
        return disabled_button(label, t);
    }
    let copied = ws.mcp.copied.is_some_and(|(copied, _)| copied == key);
    small(copy_key(key), if copied { "Copied" } else { label }, t)
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.copy_mcp_snippet(key, snippet.clone(), tx))
}

/// Monospace lines that don't wrap and scroll both ways. `diff` colours a
/// unified diff and shows its scroll position.
fn code_box(key: impl Into<String>, code: &str, diff: Option<[f32; 3]>, t: &Theme) -> El {
    let key = key.into();
    let frame = format!("{key}/frame");
    let mut lines = col()
        .key(key)
        .w_full()
        .shrink()
        .min_h(0.)
        .padding(8.)
        .scroll_xy();
    if diff.is_some() {
        lines = lines.pr(16.).on_scroll_offset_state(
            |s: &mut App, pos: rune::ScrollPos, _: &mut Tx| {
                s.ws.mcp.diff_scroll = [pos.offset[1], pos.max[1], pos.viewport[1]];
            },
        );
    }
    lines = lines.children(code.lines().map(|line| {
        let kind = if diff.is_some() {
            classify_diff_line(line)
        } else {
            DiffLine::Context
        };
        let (color, font) = match kind {
            DiffLine::Header => (t.secondary_text, CODE),
            DiffLine::Added => (t.success, CODE_MEDIUM),
            DiffLine::Removed => (t.danger, CODE_MEDIUM),
            DiffLine::Context => (t.text, CODE),
        };
        text(line.to_owned()).font(font).color(color)
    }));
    col()
        .key(frame)
        .w_full()
        .max_h(if diff.is_some() { 152. } else { 190. })
        .radius(6.)
        .fill(t.panel)
        .border(1., t.border)
        .border_layout()
        .child(lines)
        .children(diff.and_then(|scroll| modal::scroll_bar(scroll, t)))
}
