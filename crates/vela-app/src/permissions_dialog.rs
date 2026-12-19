//! The Permissions dialog of remote file panes: a read/write/execute grid, an
//! octal field, the special bits and, for folders, how far the change reaches.
//! Multi-selections are tri-state; only the bits the user changes are applied.

use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use gpui::{
    AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, Render, Role, ScrollHandle,
    SharedString, Stateful, Subscription, Toggled, WeakEntity, Window, div, prelude::*, px,
};
use vela_core::{
    Session,
    permissions::{self, BitState, ChmodOutcome, Draft, GRID, SPECIAL, Scope, Summary},
};

use crate::{
    components::{
        button::{Variant, button},
        modal,
        radio::radio_dot,
        text_input::TextInput,
    },
    icons::{IconName, icon},
    pane::Pane,
    theme::Theme,
    transfers_view::Transfers,
};

const ROWS: [&str; 3] = ["Owner", "Group", "Others"];
const COLUMNS: [&str; 3] = ["Read", "Write", "Execute"];
const SPECIAL_COPY: [(&str, &str); 3] = [
    (
        "Set user ID (setuid)",
        "When someone runs this file, the process gets the file owner's permissions instead of theirs. Linux ignores it on scripts and folders.",
    ),
    (
        "Set group ID (setgid)",
        "When someone runs this file, the process gets the file's group. On a folder, new items inside take the folder's group instead of the creator's group, which helps with shared folders.",
    ),
    (
        "Sticky bit",
        "On a folder, only an item's owner, the folder's owner or root can delete or rename items inside, even when others can write to the folder. /tmp uses it. Linux ignores it on files.",
    ),
];
const CAUTION: &str = "Setuid and setgid on programs can give other users more access than you intend. Leave them off unless the program needs them.";
const INVALID_OCTAL: &str = "Enter 3 or 4 digits from 0 to 7, such as 755.";
/// Error lines shown in the summary before "and N more".
const SUMMARY_ERRORS: usize = 20;

/// What the dialog changes, collected from the pane's selection.
pub struct Target {
    pub session: Session,
    /// Every selected path, symbolic links included; the walk skips those.
    pub paths: Vec<PathBuf>,
    /// The known modes of the selected items that are not symbolic links.
    pub modes: Vec<u32>,
    pub subtitle: SharedString,
    pub owner: SharedString,
    pub group: SharedString,
    pub has_directory: bool,
    pub symlinks: usize,
    /// Listed folders to refresh afterwards.
    pub refresh: BTreeSet<PathBuf>,
}

/// An owner or group as `name (id)`, the name or id alone when only one is
/// known, "Mixed" when the items differ and "Unknown" when none is known.
pub fn shared_id<'a>(
    ids: impl IntoIterator<Item = (Option<&'a str>, Option<u32>)>,
) -> SharedString {
    let known: Vec<_> = ids
        .into_iter()
        .filter(|(name, id)| name.is_some() || id.is_some())
        .collect();
    let Some(&(_, first_id)) = known.first() else {
        return "Unknown".into();
    };
    // Items match by id when the server reports ids, else by name.
    let same = if first_id.is_some() {
        known.iter().all(|(_, id)| *id == first_id)
    } else {
        known.iter().all(|other| *other == known[0])
    };
    if !same {
        return "Mixed".into();
    }
    let name = known.iter().find_map(|(name, _)| *name);
    match (name, first_id) {
        (Some(name), Some(id)) => format!("{name} ({id})").into(),
        (Some(name), None) => SharedString::from(name.to_owned()),
        (None, Some(id)) => id.to_string().into(),
        (None, None) => unreachable!("filtered"),
    }
}

struct Running {
    cancel: Arc<AtomicBool>,
    items: Arc<AtomicUsize>,
    shown: usize,
}

pub struct PermissionsDialog {
    target: Target,
    draft: Draft,
    scope: Scope,
    advanced: bool,
    octal: Entity<TextInput>,
    /// The text the dialog last wrote into the octal field.
    octal_text: String,
    octal_error: bool,
    running: Option<Running>,
    focus: FocusHandle,
    last: FocusHandle,
    previous: Option<FocusHandle>,
    scroll: ScrollHandle,
    pane: WeakEntity<Pane>,
    transfers: WeakEntity<Transfers>,
    _octal: Subscription,
}

impl PermissionsDialog {
    pub fn new(
        target: Target,
        pane: WeakEntity<Pane>,
        transfers: WeakEntity<Transfers>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let summary = Summary::of(target.modes.iter().copied());
        let draft = Draft::new(summary);
        let octal_text = octal_text(&draft);
        let octal = cx.new(|cx| {
            TextInput::new(&octal_text, "Octal", "Mixed", false, cx)
                .compact()
                .monospace()
        });
        let subscription = cx.observe_in(&octal, window, |this, input, window, cx| {
            this.octal_edited(&input, window, cx);
        });
        let previous = window.focused(cx);
        octal.focus_handle(cx).focus(window, cx);
        octal.update(cx, |input, _| input.select_bytes(0..octal_text.len()));
        Self {
            target,
            draft,
            scope: Scope::Selected,
            advanced: summary.has_special(),
            octal,
            octal_text,
            octal_error: false,
            running: None,
            focus: cx.focus_handle(),
            last: cx.focus_handle().tab_stop(true),
            previous,
            scroll: ScrollHandle::new(),
            pane,
            transfers,
            _octal: subscription,
        }
    }

    pub fn expand_advanced(&mut self, cx: &mut Context<Self>) {
        self.advanced = true;
        cx.notify();
    }

    #[cfg(all(test, unix))]
    pub fn draft(&self) -> &Draft {
        &self.draft
    }

    #[cfg(all(test, unix))]
    pub fn advanced(&self) -> bool {
        self.advanced
    }

    #[cfg(all(test, unix))]
    pub fn octal_input(&self) -> Entity<TextInput> {
        self.octal.clone()
    }

    pub(crate) fn can_apply(&self) -> bool {
        self.running.is_none() && !self.octal_error && !self.draft.change().is_empty()
    }

    pub(crate) fn toggle(&mut self, bit: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        self.draft.toggle(bit);
        self.sync_octal(window, cx);
        cx.notify();
    }

    pub(crate) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.running.is_none() {
            self.scope = scope;
            cx.notify();
        }
    }

    /// Writes the draft's mode into the field, or clears it while a bit is mixed.
    fn sync_octal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = octal_text(&self.draft);
        self.octal_error = false;
        self.octal
            .update(cx, |input, cx| input.set_invalid(false, cx));
        if self.octal.read(cx).value() != text {
            self.octal_text = text.clone();
            self.octal
                .update(cx, |input, cx| input.set_value(&text, window, cx));
        }
    }

    fn octal_edited(&mut self, input: &Entity<TextInput>, _: &mut Window, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_owned();
        if text == self.octal_text || self.running.is_some() {
            return;
        }
        self.octal_text = text.clone();
        let error = match permissions::parse_octal(&text) {
            Some(mode) => {
                self.draft.set_mode(mode);
                false
            }
            // An empty field is fine while bits are mixed: nothing was typed.
            None => !(text.trim().is_empty() && self.draft.has_mixed()),
        };
        self.octal_error = error;
        input.update(cx, |input, cx| input.set_invalid(error, cx));
        cx.notify();
    }

    pub(crate) fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Relaxed);
            cx.notify();
            return;
        }
        self.close(window, cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.previous.take() {
            previous.focus(window, cx);
        }
        let _ = self
            .transfers
            .update(cx, |transfers, cx| transfers.close_permissions(cx));
    }

    pub(crate) fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_apply() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let items = Arc::new(AtomicUsize::new(0));
        self.running = Some(Running {
            cancel: cancel.clone(),
            items: items.clone(),
            shown: 0,
        });
        let scope = if self.target.has_directory {
            self.scope
        } else {
            Scope::Selected
        };
        let task = {
            let progress = items.clone();
            let session = self.target.session.clone();
            let paths = self.target.paths.clone();
            let change = self.draft.change();
            async move {
                session
                    .chmod_tree(paths, change, scope, cancel, move |count| {
                        progress.store(count, Ordering::Relaxed)
                    })
                    .await
            }
        };
        // The Apply button counts items while a long walk runs.
        let ticker = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                ticker.timer(Duration::from_millis(120)).await;
                let running = this.update(cx, |this, cx| {
                    let Some(running) = &mut this.running else {
                        return false;
                    };
                    let count = running.items.load(Ordering::Relaxed);
                    if count != running.shown {
                        running.shown = count;
                        cx.notify();
                    }
                    true
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| this.finish(result, window, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish(
        &mut self,
        result: Result<ChmodOutcome, vela_core::Error>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        let (error, notice) = match result {
            Ok(outcome) => summary(&outcome, |path| {
                vela_core::path::remote_text(path).into_owned()
            }),
            Err(error) => (
                Some(format!("Couldn't change the permissions: {error}")),
                None,
            ),
        };
        let refresh = std::mem::take(&mut self.target.refresh);
        let _ = self.pane.update(cx, |pane, cx| {
            pane.refresh_changed(refresh, None, window, cx);
        });
        let _ = self.transfers.update(cx, |transfers, cx| {
            transfers.report_permissions(error, notice, window, cx);
        });
        self.close(window, cx);
    }

    fn checkbox(
        &self,
        id: impl Into<gpui::ElementId>,
        label: SharedString,
        bit: u32,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let state = self.draft.state(bit);
        let enabled = self.running.is_none();
        div()
            .id(id)
            .role(Role::CheckBox)
            .aria_label(label)
            .aria_toggled(match state {
                BitState::Set => Toggled::True,
                BitState::Clear => Toggled::False,
                BitState::Mixed => Toggled::Mixed,
            })
            .flex_none()
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .when(enabled, |cell| {
                cell.tab_index(0)
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.hover))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle(bit, window, cx)))
            })
            .child(check_box(state, enabled, theme))
    }

    fn grid(&self, theme: Theme, cx: &Context<Self>) -> gpui::Div {
        let header = div()
            .flex()
            .items_center()
            .h(px(20.))
            .child(div().w(px(72.)))
            .children(COLUMNS.map(|column| {
                div()
                    .w(px(64.))
                    .flex()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child(column)
            }));
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(
                ROWS.iter()
                    .zip(GRID)
                    .enumerate()
                    .map(|(row, (label, bits))| {
                        div()
                            .flex()
                            .items_center()
                            .h(px(32.))
                            .child(div().w(px(72.)).child(*label))
                            .children(bits.iter().zip(COLUMNS).enumerate().map(
                                |(column, (&bit, name))| {
                                    div()
                                        .w(px(64.))
                                        .flex()
                                        .justify_center()
                                        .child(self.checkbox(
                                            ("permission-bit", row * 3 + column),
                                            format!("{label} {}", name.to_lowercase()).into(),
                                            bit,
                                            theme,
                                            cx,
                                        ))
                                },
                            ))
                    }),
            )
    }

    fn octal_row(&self, theme: Theme) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(72.)).child("Octal"))
                    .child(div().w(px(72.)).child(self.octal.clone()))
                    .child(
                        div()
                            .debug_selector(|| "permissions-symbolic".into())
                            .font_family(crate::theme::monospace())
                            .text_size(px(13.))
                            .text_color(theme.secondary_text)
                            .child(self.draft.symbolic()),
                    ),
            )
            .when(self.octal_error, |row| {
                row.child(
                    div()
                        .pl(px(84.))
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .child(INVALID_OCTAL),
                )
            })
    }

    fn ownership(&self, theme: Theme) -> gpui::Div {
        let pair = |label: &'static str, value: SharedString| {
            div()
                .flex()
                .items_center()
                .h(px(24.))
                .child(div().w(px(72.)).child(label))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.secondary_text)
                        .child(value),
                )
        };
        div()
            .flex()
            .flex_col()
            .child(pair("Owner", self.target.owner.clone()))
            .child(pair("Group", self.target.group.clone()))
    }

    fn scope_rows(&self, theme: Theme, cx: &Context<Self>) -> gpui::Div {
        let enabled = self.running.is_none();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(section_heading("Apply to", theme))
            .child(
                div()
                    .id("permissions-scope-group")
                    .role(Role::RadioGroup)
                    .aria_label("Apply to")
                    .flex()
                    .flex_col()
                    .children(Scope::ALL.into_iter().enumerate().map(|(index, scope)| {
                        let selected = self.scope == scope;
                        div()
                            .id(("permissions-scope", index))
                            .role(Role::RadioButton)
                            .aria_label(scope.label())
                            .aria_selected(selected)
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(28.))
                            .px_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .when(selected, |row| row.bg(theme.selection))
                            .when(enabled, |row| {
                                row.tab_index(0)
                                    .cursor_pointer()
                                    .when(!selected, |row| {
                                        row.hover(move |style| style.bg(theme.hover))
                                    })
                                    .focus_visible(move |style| style.border_color(theme.accent))
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.set_scope(scope, cx)
                                        }),
                                    )
                            })
                            .child(radio_dot(selected, theme))
                            .child(div().min_w_0().truncate().child(scope.label()))
                    })),
            )
    }

    fn advanced_section(&self, theme: Theme, cx: &Context<Self>) -> gpui::Div {
        let toggle = div()
            .id("permissions-advanced")
            .debug_selector(|| "permissions-advanced".into())
            .role(Role::Button)
            .aria_expanded(self.advanced)
            .tab_index(0)
            .flex()
            .items_center()
            .gap_1()
            .h(px(28.))
            .px_1()
            .ml(px(-4.))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_color(theme.secondary_text)
            .cursor_pointer()
            .hover(move |style| style.text_color(theme.text).bg(theme.hover))
            .focus_visible(move |style| style.border_color(theme.accent))
            .child(
                icon(if self.advanced {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .size(px(14.))
                .text_color(theme.secondary_text),
            )
            .child(div().font_weight(FontWeight::MEDIUM).child("Advanced"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.advanced = !this.advanced;
                cx.notify();
            }));
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().child(toggle))
            .when(self.advanced, |section| {
                section
                    .children(SPECIAL.into_iter().zip(SPECIAL_COPY).enumerate().map(
                        |(index, (bit, (label, help)))| {
                            div()
                                .flex()
                                .items_start()
                                .gap_1()
                                .child(div().ml(px(-6.)).child(self.checkbox(
                                    ("permission-special", index),
                                    label.into(),
                                    bit,
                                    theme,
                                    cx,
                                )))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .pt(px(5.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(label)
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(theme.secondary_text)
                                                .child(help),
                                        ),
                                )
                        },
                    ))
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .items_start()
                            .gap_2()
                            .text_size(px(12.))
                            .text_color(theme.secondary_text)
                            .child(
                                icon(IconName::Warning)
                                    .size(px(14.))
                                    .mt(px(1.))
                                    .text_color(theme.warning),
                            )
                            .child(div().flex_1().min_w_0().child(CAUTION)),
                    )
            })
    }

    fn footer(&self, theme: Theme, cx: &Context<Self>) -> gpui::Div {
        let cancel = button(
            "permissions-cancel",
            "Cancel",
            Variant::Secondary,
            theme,
            cx.listener(|this, _, window, cx| this.cancel(window, cx)),
        )
        .on_action(cx.listener(|this, _: &modal::Confirm, window, cx| {
            cx.stop_propagation();
            this.cancel(window, cx);
        }));
        let label: SharedString = match &self.running {
            Some(running) if running.cancel.load(Ordering::Relaxed) => "Stopping…".into(),
            Some(running) if running.shown > 0 => {
                format!("Applying… {}", grouped(running.shown)).into()
            }
            Some(_) => "Applying…".into(),
            None => "Apply".into(),
        };
        let can_apply = self.can_apply();
        let apply = button(
            "permissions-apply",
            label,
            Variant::Primary,
            theme,
            cx.listener(|this, _, window, cx| this.apply(window, cx)),
        )
        .debug_selector(|| "permissions-apply".into())
        .min_w(px(72.))
        .track_focus(&self.last)
        .when(!can_apply, |apply| {
            apply
                .opacity(if self.running.is_some() { 0.85 } else { 0.5 })
                .cursor_default()
                .aria_description("Unavailable")
        });
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap_2()
            .when(self.target.symlinks > 0, |footer| {
                footer.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(theme.secondary_text)
                        .child(if self.target.symlinks == 1 {
                            "1 symbolic link will be skipped".to_owned()
                        } else {
                            format!("{} symbolic links will be skipped", self.target.symlinks)
                        }),
                )
            })
            .child(cancel)
            .child(apply)
    }
}

impl Render for PermissionsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window, cx);
        let body = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.secondary_text)
                    .child(self.target.subtitle.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.grid(theme, cx))
                    .child(self.octal_row(theme))
                    .child(self.ownership(theme)),
            )
            .when(self.target.has_directory, |body| {
                body.child(self.scope_rows(theme, cx))
            })
            .child(self.advanced_section(theme, cx));
        modal::overlay_with_width(
            "Permissions",
            None,
            body.into_any_element(),
            self.footer(theme, cx).into_any_element(),
            &self.focus,
            &self.last,
            theme,
            true,
            px(448.),
            "Dialog",
            Some(&self.scroll),
            cx,
        )
        .on_action(cx.listener(|this, _: &modal::Cancel, window, cx| {
            cx.stop_propagation();
            this.cancel(window, cx);
        }))
        .on_action(cx.listener(|this, _: &modal::Confirm, window, cx| {
            cx.stop_propagation();
            this.apply(window, cx);
        }))
    }
}

impl Focusable for PermissionsDialog {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A 16 px box: an accent fill with a check or a dash, or an empty outline.
fn check_box(state: BitState, enabled: bool, theme: Theme) -> gpui::Div {
    let filled = state != BitState::Clear;
    div()
        .size(px(16.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .when(!enabled, |box_| box_.opacity(0.5))
        .when(filled, |box_| {
            box_.bg(theme.accent).border_color(theme.accent).child(
                icon(if state == BitState::Set {
                    IconName::Check
                } else {
                    IconName::Minus
                })
                .size(px(12.))
                .text_color(theme.primary_text),
            )
        })
        .when(!filled, |box_| box_.border_color(theme.control_border))
}

fn section_heading(label: &'static str, theme: Theme) -> gpui::Div {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.secondary_text)
        .child(label)
}

fn octal_text(draft: &Draft) -> String {
    draft.mode().map(permissions::octal).unwrap_or_default()
}

/// `12,345`.
fn grouped(count: usize) -> String {
    let digits = count.to_string();
    let mut text = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

fn plural(count: usize, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{} {many}", grouped(count))
    }
}

/// The error banner text and the transient notice after a change, in the
/// style of moves: one `path · error` line per failure.
fn summary(
    outcome: &ChmodOutcome,
    path_text: impl Fn(&std::path::Path) -> String,
) -> (Option<String>, Option<String>) {
    let skipped = (outcome.skipped_symlinks > 0).then(|| {
        format!(
            "Skipped {}",
            plural(outcome.skipped_symlinks, "symbolic link", "symbolic links")
        )
    });
    let stopped = outcome
        .cancelled
        .then(|| format!("Stopped after {}", plural(outcome.items, "item", "items")));
    if outcome.errors.is_empty() {
        let notice = [stopped, skipped].into_iter().flatten().collect::<Vec<_>>();
        return (None, (!notice.is_empty()).then(|| notice.join(" · ")));
    }
    let mut lines = vec![format!(
        "Couldn't change the permissions of {}",
        plural(outcome.errors.len(), "item", "items")
    )];
    lines.extend(
        outcome
            .errors
            .iter()
            .take(SUMMARY_ERRORS)
            .map(|(path, error)| format!("{} · {error}", path_text(path))),
    );
    if outcome.errors.len() > SUMMARY_ERRORS {
        lines.push(format!(
            "…and {} more",
            grouped(outcome.errors.len() - SUMMARY_ERRORS)
        ));
    }
    lines.extend(stopped);
    lines.extend(skipped);
    (Some(lines.join("\n")), None)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn groups_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn owners_are_shared_mixed_or_unknown() {
        assert_eq!(shared_id([(None, Some(1000)), (None, Some(1000))]), "1000");
        assert_eq!(
            shared_id([(Some("alejandro"), Some(1000)), (None, None)]),
            "alejandro (1000)"
        );
        assert_eq!(shared_id([(Some("www"), None)]), "www");
        assert_eq!(
            shared_id([(None, Some(1000)), (None, None), (None, Some(0))]),
            "Mixed"
        );
        assert_eq!(
            shared_id([(None, Some(1000)), (Some("alice"), Some(1000))]),
            "alice (1000)"
        );
        assert_eq!(shared_id([(Some("a"), None), (Some("b"), None)]), "Mixed");
        assert_eq!(shared_id([(None, None), (None, None)]), "Unknown");
        assert_eq!(shared_id([]), "Unknown");
    }

    #[test]
    fn summarises_errors_like_moves() {
        let text = |path: &Path| path.display().to_string();
        let quiet = ChmodOutcome {
            items: 3,
            ..ChmodOutcome::default()
        };
        assert_eq!(summary(&quiet, text), (None, None));
        let skipped = ChmodOutcome {
            items: 3,
            skipped_symlinks: 2,
            ..ChmodOutcome::default()
        };
        assert_eq!(
            summary(&skipped, text),
            (None, Some("Skipped 2 symbolic links".into()))
        );
        let failed = ChmodOutcome {
            items: 30,
            skipped_symlinks: 1,
            errors: (0..22)
                .map(|i| {
                    (
                        PathBuf::from(format!("/srv/{i}")),
                        "Operation not permitted".into(),
                    )
                })
                .collect(),
            cancelled: true,
        };
        let (error, notice) = summary(&failed, text);
        let error = error.unwrap();
        let lines: Vec<_> = error.lines().collect();
        assert_eq!(lines[0], "Couldn't change the permissions of 22 items");
        assert_eq!(lines[1], "/srv/0 · Operation not permitted");
        assert_eq!(lines[21], "…and 2 more");
        assert_eq!(lines[22], "Stopped after 30 items");
        assert_eq!(lines[23], "Skipped 1 symbolic link");
        assert_eq!(notice, None);
    }
}
