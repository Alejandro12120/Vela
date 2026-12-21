//! The Permissions dialog of remote file panes: GPUI's
//! `permissions_dialog.rs`. A read/write/execute grid, an octal field, the
//! special bits and, for folders, how far the change reaches.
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

use rune::{El, Key, TextEdit, Tx, col, el, row, text};
use vela_core::{
    EntryKind, Session,
    permissions::{self, BitState, ChmodOutcome, Draft, GRID, SPECIAL, Scope, Summary},
};

use super::{Files, pane::Pane, source::Source};
use crate::{
    App,
    components::{
        button::{Variant, button},
        modal,
        radio::radio_dot,
        text_input,
    },
    icons::{IconName, sized},
    theme::{Theme, type_},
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
    pub subtitle: String,
    pub owner: String,
    pub group: String,
    pub has_directory: bool,
    pub symlinks: usize,
    /// Listed folders to refresh afterwards.
    pub refresh: BTreeSet<PathBuf>,
}

/// An owner or group as `name (id)`, the name or id alone when only one is
/// known, "Mixed" when the items differ and "Unknown" when none is known.
pub fn shared_id<'a>(ids: impl IntoIterator<Item = (Option<&'a str>, Option<u32>)>) -> String {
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
        (Some(name), Some(id)) => format!("{name} ({id})"),
        (Some(name), None) => name.to_owned(),
        (None, Some(id)) => id.to_string(),
        (None, None) => unreachable!("filtered"),
    }
}

impl Target {
    /// The visible selected rows of a remote pane, or None when nothing
    /// there can change.
    pub fn from_pane(pane: &Pane) -> Option<Self> {
        let Source::Remote(session) = &pane.source else {
            return None;
        };
        let mut paths = Vec::new();
        let mut modes = Vec::new();
        let mut owners = Vec::new();
        let mut groups = Vec::new();
        let mut refresh = BTreeSet::new();
        let mut has_directory = false;
        let mut symlinks = 0;
        let mut name = None;
        for row in &pane.tree.rows {
            let Some(entry) = row
                .entry()
                .filter(|_| pane.tree.selected.contains(row.path()))
            else {
                continue;
            };
            let path = row.path().to_path_buf();
            if let Some(parent) = path.parent() {
                refresh.insert(parent.to_owned());
            }
            match entry.kind {
                EntryKind::Symlink => symlinks += 1,
                kind => {
                    if kind == EntryKind::Directory {
                        has_directory = true;
                        refresh.insert(path.clone());
                        refresh.extend(
                            pane.tree
                                .expanded
                                .iter()
                                .filter(|expanded| expanded.starts_with(&path))
                                .map(|expanded| expanded.to_path_buf()),
                        );
                    }
                    match entry.mode {
                        Some(mode) => modes.push(mode),
                        // An unknown mode leaves every bit mixed.
                        None => modes.extend([0, permissions::ALL]),
                    }
                    owners.push((entry.owner_name.as_deref(), entry.uid));
                    groups.push((entry.group_name.as_deref(), entry.gid));
                }
            }
            name = Some(entry.name.to_string_lossy().into_owned());
            paths.push(path);
        }
        let subtitle = match paths.len() {
            1 => name.unwrap_or_default(),
            count => format!("{count} items"),
        };
        Some(Self {
            session: session.clone(),
            paths,
            modes,
            subtitle,
            owner: shared_id(owners),
            group: shared_id(groups),
            has_directory,
            symlinks,
            refresh,
        })
    }
}

struct Running {
    cancel: Arc<AtomicBool>,
    items: Arc<AtomicUsize>,
    shown: usize,
}

pub struct PermissionsDialog {
    target: Target,
    pub draft: Draft,
    scope: Scope,
    pub advanced: bool,
    pub octal: TextEdit,
    /// The text the dialog last wrote into the octal field.
    octal_text: String,
    octal_error: bool,
    octal_focused: bool,
    running: Option<Running>,
    pane: u64,
    /// Where the body is scrolled, for its indicator: offset, range and
    /// viewport height.
    scroll: [f32; 3],
}

const MONO_BODY: rune::TextStyle = rune::TextStyle::new(13., 400.).lh(type_::LINE).mono();
const OCTAL_KEY: &str = "permissions-octal";

impl PermissionsDialog {
    pub fn new(target: Target, pane: u64) -> Self {
        let summary = Summary::of(target.modes.iter().copied());
        let draft = Draft::new(summary);
        let octal_text = octal_text(&draft);
        let mut octal = TextEdit::new(octal_text.as_str());
        octal.set_selection(0, octal_text.len());
        octal.focused = true;
        Self {
            target,
            draft,
            scope: Scope::Selected,
            advanced: summary.has_special(),
            octal,
            octal_text,
            octal_error: false,
            octal_focused: true,
            running: None,
            pane,
            scroll: [0.; 3],
        }
    }

    pub fn can_apply(&self) -> bool {
        self.running.is_none() && !self.octal_error && !self.draft.change().is_empty()
    }

    pub fn toggle(&mut self, bit: u32) {
        if self.running.is_some() {
            return;
        }
        self.draft.toggle(bit);
        self.sync_octal();
    }

    pub fn set_scope(&mut self, scope: Scope) {
        if self.running.is_none() {
            self.scope = scope;
        }
    }

    /// Writes the draft's mode into the field, or clears it while a bit is mixed.
    fn sync_octal(&mut self) {
        let text = octal_text(&self.draft);
        self.octal_error = false;
        if self.octal.text != text {
            self.octal_text = text.clone();
            let focused = self.octal.focused;
            self.octal.replace_text(text.as_str());
            self.octal.set_selection(text.len(), text.len());
            self.octal.focused = focused;
        }
    }

    pub fn octal_edited(&mut self) {
        let text = self.octal.text.clone();
        if text == self.octal_text || self.running.is_some() {
            return;
        }
        self.octal_text = text.clone();
        self.octal_error = match permissions::parse_octal(&text) {
            Some(mode) => {
                self.draft.set_mode(mode);
                false
            }
            // An empty field is fine while bits are mixed: nothing was typed.
            None => !(text.trim().is_empty() && self.draft.has_mixed()),
        };
    }

    /// Cancel: stop a running change, else close.
    pub fn cancel(&mut self) -> bool {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    pub fn apply(&mut self, files_inbox: &crate::worker::Inbox<super::Job>, tx: &mut Tx) {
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
        let progress = items.clone();
        let session = self.target.session.clone();
        let paths = self.target.paths.clone();
        let change = self.draft.change();
        // The Apply button counts items while a long walk runs.
        tx.wake_after(Duration::from_millis(120));
        files_inbox.spawn("chmod", move || {
            let result = crate::worker::block_on(session.chmod_tree(
                paths,
                change,
                scope,
                cancel,
                move |count| progress.store(count, Ordering::Relaxed),
            ));
            Box::new(move |files: &mut Files, tx: &mut Tx| {
                if let Some(dialog) = files.transfers.permissions.as_mut() {
                    let pane = dialog.pane;
                    let refresh = dialog.finish();
                    let (error, notice) = match result {
                        Ok(outcome) => summary(&outcome, |path| {
                            vela_core::path::remote_text(path).into_owned()
                        }),
                        Err(error) => (
                            Some(format!("Couldn't change the permissions: {error}")),
                            None,
                        ),
                    };
                    files.transfers.permissions = None;
                    if let Some(pane) = files.pane_mut(pane) {
                        pane.refresh_changed(refresh, None);
                        tx.focus(pane.list_key(), false);
                    }
                    files.transfers.report_permissions(error, notice, tx);
                }
            })
        });
    }

    fn finish(&mut self) -> BTreeSet<PathBuf> {
        self.running = None;
        std::mem::take(&mut self.target.refresh)
    }

    /// Refreshes the item count on the Apply button. Returns whether it changed.
    pub fn tick(&mut self, tx: &mut Tx) -> bool {
        let Some(running) = &mut self.running else {
            return false;
        };
        tx.wake_after(Duration::from_millis(120));
        let count = running.items.load(Ordering::Relaxed);
        if count != running.shown {
            running.shown = count;
            return true;
        }
        false
    }

    pub fn pane(&self) -> u64 {
        self.pane
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }
}

fn dialog_mut<'a>(s: &'a mut App, server: &str) -> Option<&'a mut PermissionsDialog> {
    s.ws.files_mut(server)?.transfers.permissions.as_mut()
}

fn checkbox(
    dialog: &PermissionsDialog,
    server: &str,
    key: String,
    label: String,
    bit: u32,
    t: &Theme,
) -> El {
    let state = dialog.draft.state(bit);
    let enabled = dialog.running.is_none();
    let mut cell = el()
        .key(key)
        .role("checkbox")
        .label(label)
        .checked(state == BitState::Set)
        .w(28.)
        .h(28.)
        .center()
        .radius(6.)
        .child(check_box(state, enabled, t));
    if state == BitState::Mixed {
        cell = cell.checked_mixed();
    }
    if enabled {
        let server = server.to_owned();
        cell = cell
            .focusable(true)
            .hover_fill(t.hover)
            .focus_border(t.accent)
            .no_focus_ring()
            .on_press(move |s: &mut App| {
                if let Some(dialog) = dialog_mut(s, &server) {
                    dialog.toggle(bit);
                }
            });
    }
    cell
}

fn grid(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let header = row()
        .items_center()
        .h(20.)
        .child(el().w(72.))
        .children(COLUMNS.map(|column| {
            row()
                .w(64.)
                .justify_center()
                .child(text(column).font(type_::META).color(t.secondary_text))
        }));
    col()
        .child(header)
        .children(
            ROWS.iter()
                .zip(GRID)
                .enumerate()
                .map(|(row_index, (label, bits))| {
                    row()
                        .items_center()
                        .h(32.)
                        .child(text(*label).font(type_::BODY).color(t.text).w(72.))
                        .children(bits.iter().zip(COLUMNS).enumerate().map(
                            |(column, (&bit, name))| {
                                row().w(64.).justify_center().child(checkbox(
                                    dialog,
                                    server,
                                    format!("permission-bit/{}", row_index * 3 + column),
                                    format!("{label} {}", name.to_lowercase()),
                                    bit,
                                    t,
                                ))
                            },
                        ))
                }),
        )
}

fn octal_row(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let edit = server.to_owned();
    let change = server.to_owned();
    let focus = server.to_owned();
    let field = text_input::compact(text_input::field(
        OCTAL_KEY,
        "Octal",
        &dialog.octal,
        "Mixed",
        dialog.octal_error,
        dialog.octal_focused,
        t,
    ))
    .font(MONO_BODY)
    .w(72.)
    .on_edit_opt(move |s: &mut App| dialog_mut(s, &edit).map(|dialog| &mut dialog.octal))
    .on_input_change(move |s: &mut App, _: &mut Tx| {
        if let Some(dialog) = dialog_mut(s, &change) {
            dialog.octal_edited();
        }
    })
    .on_focus_change(move |s: &mut App, focused, _: &mut Tx| {
        if let Some(dialog) = dialog_mut(s, &focus) {
            dialog.octal_focused = focused;
        }
    });
    let mut section = col().gap(4.).child(
        row()
            .items_center()
            .gap(12.)
            .child(text("Octal").font(type_::BODY).color(t.text).w(72.))
            .child(field)
            .child(
                text(dialog.draft.symbolic())
                    .key("permissions-symbolic")
                    .font(MONO_BODY)
                    .color(t.secondary_text),
            ),
    );
    if dialog.octal_error {
        section = section.child(
            text(INVALID_OCTAL)
                .font(type_::META)
                .color(t.danger)
                .pl(84.),
        );
    }
    section
}

fn ownership(dialog: &PermissionsDialog, t: &Theme) -> El {
    let pair = |label: &'static str, value: &str| {
        row()
            .items_center()
            .h(24.)
            .child(text(label).font(type_::BODY).color(t.text).w(72.))
            .child(
                text(value)
                    .font(type_::BODY)
                    .color(t.secondary_text)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            )
    };
    col()
        .child(pair("Owner", &dialog.target.owner))
        .child(pair("Group", &dialog.target.group))
}

fn scope_rows(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let enabled = dialog.running.is_none();
    col().gap(4.).child(section_heading("Apply to", t)).child(
        col()
            .key("permissions-scope-group")
            .role("radiogroup")
            .label("Apply to")
            .children(Scope::ALL.into_iter().enumerate().map(|(index, scope)| {
                let selected = dialog.scope == scope;
                let mut item = row()
                    .key(format!("permissions-scope/{index}"))
                    .role("radio")
                    .label(scope.label())
                    .checked(selected)
                    .items_center()
                    .gap(8.)
                    .h(28.)
                    .px(8.)
                    .radius(6.)
                    .child(radio_dot(selected, t))
                    .child(
                        text(scope.label())
                            .font(type_::BODY)
                            .color(t.text)
                            .shrink()
                            .min_w(0.)
                            .truncate()
                            .a11y_hidden(),
                    );
                if selected {
                    item = item.fill(t.selection);
                }
                if enabled {
                    let server = server.to_owned();
                    item = item.focusable(true).focus_border(t.accent).no_focus_ring();
                    if !selected {
                        item = item.hover_fill(t.hover);
                    }
                    item = item.on_press(move |s: &mut App| {
                        if let Some(dialog) = dialog_mut(s, &server) {
                            dialog.set_scope(scope);
                        }
                    });
                }
                item
            })),
    )
}

fn advanced_section(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let toggle_server = server.to_owned();
    let toggle = row()
        .key("permissions-advanced")
        .role("button")
        .label("Advanced")
        .expanded(dialog.advanced)
        .focusable(true)
        .items_center()
        .gap(4.)
        .h(28.)
        .px(4.)
        .ml(-4.)
        .radius(6.)
        .hover_fill(t.hover)
        .focus_border(t.accent)
        .no_focus_ring()
        .child(
            sized(
                if dialog.advanced {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                14.,
            )
            .color(t.secondary_text),
        )
        .child(
            text("Advanced")
                .font(type_::BODY_MEDIUM)
                .color(t.secondary_text)
                .a11y_hidden(),
        )
        .on_press(move |s: &mut App| {
            if let Some(dialog) = dialog_mut(s, &toggle_server) {
                dialog.advanced = !dialog.advanced;
            }
        });
    let mut section = col().gap(4.).child(row().child(toggle));
    if dialog.advanced {
        section = section
            .children(SPECIAL.into_iter().zip(SPECIAL_COPY).enumerate().map(
                |(index, (bit, (label, help)))| {
                    row()
                        .items_start()
                        .gap(4.)
                        .child(el().ml(-6.).child(checkbox(
                            dialog,
                            server,
                            format!("permission-special/{index}"),
                            label.into(),
                            bit,
                            t,
                        )))
                        .child(
                            col()
                                .grow(1.)
                                .shrink()
                                .min_w(0.)
                                .pt(5.)
                                .gap(2.)
                                .child(text(label).font(type_::BODY).color(t.text))
                                .child(text(help).font(type_::META).color(t.secondary_text).wrap()),
                        )
                },
            ))
            .child(
                row()
                    .mt(4.)
                    .items_start()
                    .gap(8.)
                    .child(sized(IconName::Warning, 14.).color(t.warning).mt(1.))
                    .child(
                        text(CAUTION)
                            .font(type_::META)
                            .color(t.secondary_text)
                            .grow(1.)
                            .shrink()
                            .min_w(0.)
                            .wrap(),
                    ),
            );
    }
    section
}

fn footer(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let cancel_server = server.to_owned();
    let apply_server = server.to_owned();
    let label = match &dialog.running {
        Some(running) if running.cancel.load(Ordering::Relaxed) => "Stopping…".into(),
        Some(running) if running.shown > 0 => format!("Applying… {}", grouped(running.shown)),
        Some(_) => "Applying…".into(),
        None => "Apply".to_owned(),
    };
    let can_apply = dialog.can_apply();
    let mut apply = button("permissions-apply", &label, Variant::Primary, t).min_w(72.);
    if can_apply {
        apply = apply
            .on_press(move |s: &mut App, tx: &mut Tx| s.ws.apply_permissions(&apply_server, tx));
    } else {
        apply = apply
            .opacity(if dialog.running.is_some() { 0.85 } else { 0.5 })
            .description("Unavailable");
    }
    modal::footer()
        .children((dialog.target.symlinks > 0).then(|| {
            text(if dialog.target.symlinks == 1 {
                "1 symbolic link will be skipped".to_owned()
            } else {
                format!("{} symbolic links will be skipped", dialog.target.symlinks)
            })
            .font(type_::META)
            .color(t.secondary_text)
            .grow(1.)
            .shrink()
            .min_w(0.)
        }))
        .child(
            button("permissions-cancel", "Cancel", Variant::Secondary, t).on_press(
                move |s: &mut App, tx: &mut Tx| s.ws.cancel_permissions(&cancel_server, tx),
            ),
        )
        .child(apply)
}

/// The dialog over the window.
pub fn view(dialog: &PermissionsDialog, server: &str, t: &Theme) -> El {
    let mut body = col()
        .gap(16.)
        .child(
            text(dialog.target.subtitle.as_str())
                .font(type_::BODY)
                .color(t.secondary_text)
                .truncate(),
        )
        .child(
            col()
                .gap(8.)
                .child(grid(dialog, server, t))
                .child(octal_row(dialog, server, t))
                .child(ownership(dialog, t)),
        );
    if dialog.target.has_directory {
        body = body.child(scope_rows(dialog, server, t));
    }
    body = body.child(advanced_section(dialog, server, t));
    let escape = server.to_owned();
    let confirm = server.to_owned();
    modal::overlay(
        "permissions-dialog",
        "Permissions",
        None,
        scroll_body(dialog, server, body, t),
        footer(dialog, server, t),
        t,
        true,
        move |s: &mut App, tx: &mut Tx| s.ws.cancel_permissions(&escape, tx),
    )
    .on_key(move |s: &mut App, event, tx: &mut Tx| {
        if event.key == Key::Enter {
            s.ws.apply_permissions(&confirm, tx);
            return true;
        }
        false
    })
}

/// GPUI's scrolling dialog body: a 12 px gutter on the right for a 4 px
/// indicator, which shows while the body overflows, with 12 px fades over the
/// edges that hide content, and 16 px under the last section.
fn scroll_body(dialog: &PermissionsDialog, server: &str, body: El, t: &Theme) -> El {
    let server = server.to_owned();
    let scroller = col()
        .key("permissions-scroll")
        .shrink()
        .min_h(0.)
        .pr(12.)
        .scroll(rune::ScrollSpec::default())
        .on_scroll_offset_state(move |s: &mut App, pos: rune::ScrollPos, _: &mut Tx| {
            if let Some(dialog) = dialog_mut(s, &server) {
                dialog.scroll = [pos.offset[1], pos.max[1], pos.viewport[1]];
            }
        })
        .child(col().w_full().pb(16.).child(body));
    let mut region = col().w_full().shrink().min_h(0.).child(scroller);
    let [offset, overflow, height] = dialog.scroll;
    if overflow > 0. && height > 0. {
        let offset = offset.clamp(0., overflow);
        let thumb = (height * (height / (height + overflow))).clamp(20f32.min(height), height);
        let top = (height - thumb) * (offset / overflow);
        let clear = Theme::fade(t.raised, 0.);
        let fade = 12f32.min(height / 2.);
        // The fades go first so the bar draws over them, as GPUI leaves the
        // bar out of its fades.
        let mut indicator = el()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .inert()
            .a11y_hidden();
        if offset > 0. {
            indicator = indicator.child(
                el().absolute(0., 0.)
                    .w_full()
                    .h(fade)
                    .gradient(t.raised, clear),
            );
        }
        if offset < overflow {
            indicator = indicator.child(
                el().absolute(0., height - fade)
                    .w_full()
                    .h(fade)
                    .gradient(clear, t.raised),
            );
        }
        indicator = indicator.child(
            el().absolute_frac(1., 0.)
                .ml(-4.)
                .w(4.)
                .h_full()
                .fill(t.selection)
                .child(el().absolute(0., top).w(4.).h(thumb).fill(t.secondary_text)),
        );
        region = region.child(indicator);
    }
    region
}

/// A 16 px box: an accent fill with a check or a dash, or an empty outline.
fn check_box(state: BitState, enabled: bool, t: &Theme) -> El {
    let filled = state != BitState::Clear;
    let mut tick = el().w(16.).h(16.).center().radius(4.);
    if !enabled {
        tick = tick.opacity(0.5);
    }
    if filled {
        tick.fill(t.accent).border(1., t.accent).child(
            sized(
                if state == BitState::Set {
                    IconName::Check
                } else {
                    IconName::Minus
                },
                12.,
            )
            .color(t.primary_text),
        )
    } else {
        tick.border(1., t.control_border)
    }
}

fn section_heading(label: &'static str, t: &Theme) -> El {
    text(label).font(type_::META_MEDIUM).color(t.secondary_text)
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
