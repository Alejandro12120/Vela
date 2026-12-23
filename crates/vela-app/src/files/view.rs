//! The Files view: two panes, the split between them and the transfer strip
//! under them.

use std::{path::PathBuf, rc::Rc, sync::Arc, time::SystemTime};

use rune::{Color, Cursor, El, Phase, Tx, col, el, row, text};
use vela_core::{
    EntryKind,
    settings::{ColumnWidths, FileSort, SortColumn},
    text::visible,
};

use super::{
    Files,
    drop_target::{DropTarget, Target as DropKind},
    layout::{self, FileLayout, Target},
    metadata::CalendarDay,
    native_drag::NATIVE_DRAG,
    pane::{CUT_ICON_OPACITY, FADE_WINDOW, Pane, ROW_HEIGHT},
    source::Side,
    tree::{Navigation, RowState, Selection},
};
use crate::{
    App,
    components::{
        button::{self, Variant},
        dropdown, motion,
        text_input::{self, Edits as _},
    },
    icons::{IconName, icon, sized},
    keys::shortcut,
    theme::{Theme, type_},
};

/// What a dragged file carries inside Vela.
#[derive(Clone, Debug)]
pub struct FileDrag {
    pub pane: u64,
    pub side: Side,
    pub paths: Arc<[PathBuf]>,
}

/// The left pane's source picker as the footer shows it.
pub struct Picker {
    pub label: String,
    pub selected: Option<String>,
    /// The open menu.
    pub choices: Option<Vec<Choice>>,
}

/// A left-source menu item: server id (None for Local), name and address.
pub type Choice = (Option<String>, String, Option<String>);

#[derive(Clone, Copy, Debug)]
pub struct Columns {
    pub size: bool,
    pub modified: bool,
    pub permissions: bool,
    /// Remote panes only; the first column to hide.
    pub owner: bool,
    pub widths: ColumnWidths,
}

impl Columns {
    pub fn for_width(width: f32, widths: ColumnWidths, remote: bool) -> Self {
        let widths = widths.clamped();
        // 16 px row padding, 38 px name inset and 120 px usable filename.
        let available = width - 16. - 38. - 120.;
        let size = available >= widths.size + 8.;
        let modified = size && available >= widths.size + widths.modified + 16.;
        let permissions =
            modified && available >= widths.size + widths.modified + widths.permissions + 24.;
        let owner = remote
            && permissions
            && available >= widths.size + widths.modified + widths.permissions + widths.owner + 32.;
        Self {
            size,
            modified,
            permissions,
            owner,
            widths,
        }
    }

    /// The columns `pane` shows now: frozen while one of them is resized.
    pub fn of(pane: &Pane, layout: &FileLayout) -> Self {
        let preferences = layout.pane(pane.left);
        let mut columns = Self::for_width(pane.width, preferences.widths, pane.is_remote());
        if let Some([size, modified, permissions, owner]) = layout.visible_columns(pane.left) {
            columns.size = size;
            columns.modified = modified;
            columns.permissions = permissions;
            columns.owner = owner;
        }
        columns
    }

    fn shown(self) -> [bool; 4] {
        [self.size, self.modified, self.permissions, self.owner]
    }

    /// The width the metadata cells take, gaps included.
    fn used(self) -> f32 {
        let w = self.widths;
        [
            (self.size, w.size),
            (self.modified, w.modified),
            (self.permissions, w.permissions),
            (self.owner, w.owner),
        ]
        .into_iter()
        .filter(|(shown, _)| *shown)
        .map(|(_, width)| width + 8.)
        .sum()
    }
}

/// Runs `f` on pane `id` and then whatever it asked of the workspace.
fn with_pane(s: &mut App, id: u64, tx: &mut Tx, f: impl FnOnce(&mut Pane, &mut Tx)) {
    if let Some(pane) = s.ws.file_pane_mut(id) {
        f(pane, tx);
    }
    s.ws.dispatch_files(tx);
}

fn with_files(s: &mut App, id: u64, tx: &mut Tx, f: impl FnOnce(&mut Files, &mut Tx)) {
    if let Some(files) = s.ws.files_for_pane(id) {
        f(files, tx);
    }
    s.ws.dispatch_files(tx);
}

fn selection_mode(mods: rune::Mods) -> Selection {
    if mods.shift {
        Selection::Range
    } else if (cfg!(target_os = "macos") && mods.cmd) || (!cfg!(target_os = "macos") && mods.ctrl) {
        Selection::Toggle
    } else {
        Selection::Single
    }
}

/// A toolbar icon button: 24 × 28, a 6 px radius, the icon in the text colour,
/// or the control border colour when unavailable.
fn tool_button(key: String, label: &str, name: IconName, enabled: bool, t: &Theme) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .h(28.)
        .w(24.)
        .center()
        .radius(6.)
        .child(icon(name).color(if enabled { t.text } else { t.control_border }));
    if enabled {
        button = button::ghost(button.focusable(true), t);
    }
    button
}

fn toolbar(pane: &Pane, t: &Theme) -> El {
    let id = pane.id;
    let key = pane.key();
    let nav = |name: &str,
               label: &'static str,
               mac: &'static str,
               other: &'static str,
               icon: IconName,
               direction: Navigation| {
        let enabled = pane.target(direction).is_some();
        let mut button = tool_button(format!("{key}/{name}"), label, icon, enabled, t)
            .help(format!("{label} · {}", shortcut(mac, other)));
        if enabled {
            button = button.on_press(move |s: &mut App, tx: &mut Tx| {
                with_pane(s, id, tx, |pane, tx| {
                    tx.focus(pane.list_key(), false);
                    pane.navigate(direction, tx);
                });
            });
        }
        button
    };
    let shown = pane.tree.show_hidden;
    let hidden_label = if shown {
        "Hide Hidden Files"
    } else {
        "Show Hidden Files"
    };
    let selected = !pane.tree.selected.is_empty();
    let mut copy = tool_button(
        format!("{key}/copy-other"),
        "Copy to Other Pane (F5)",
        pane.copy_icon(),
        selected,
        t,
    )
    .help("Copy to Other Pane · F5");
    if selected {
        copy = copy
            .focus_fill(t.selection)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(pane) = s.ws.file_pane(id) {
                    tx.focus(pane.list_key(), false);
                }
                s.ws.copy_to_other(id, tx);
            });
    }
    let mut hidden = tool_button(
        format!("{key}/hidden"),
        hidden_label,
        if shown {
            IconName::Eye
        } else {
            IconName::EyeOff
        },
        true,
        t,
    )
    .help(format!("{hidden_label} · {}", shortcut("⌘⇧.", "Ctrl+⇧.")))
    .on_press(move |s: &mut App, tx: &mut Tx| {
        with_pane(s, id, tx, |pane, tx| {
            tx.focus(pane.list_key(), false);
            pane.toggle_hidden(tx);
        });
    });
    if shown {
        hidden = hidden.fill(t.text_selection);
    }
    let mut bar = row()
        .key(format!("{key}/toolbar"))
        .items_center()
        .gap(4.)
        .px(8.)
        .py(4.)
        .border_sides([0., 0., 1., 0.], t.border)
        .child(nav(
            "back",
            "Back",
            "⌘[",
            "Ctrl+[",
            IconName::Back,
            Navigation::Back,
        ))
        .child(nav(
            "forward",
            "Forward",
            "⌘]",
            "Ctrl+]",
            IconName::Forward,
            Navigation::Forward,
        ))
        .child(nav(
            "up",
            "Enclosing Folder",
            "⌘↑",
            "Ctrl+↑",
            IconName::Up,
            Navigation::Up,
        ))
        .child(path_bar(pane, t))
        .child(copy)
        .child(
            tool_button(
                format!("{key}/refresh"),
                "Refresh",
                IconName::Refresh,
                true,
                t,
            )
            .help(format!("Refresh · {}", shortcut("⌘R", "Ctrl+R")))
            .on_press(move |s: &mut App, tx: &mut Tx| {
                with_pane(s, id, tx, |pane, tx| {
                    tx.focus(pane.list_key(), false);
                    pane.refresh();
                });
            }),
        )
        .child(hidden);
    if t.glassy {
        bar = bar.fill(t.chrome(t.panel));
    }
    external_drop_zone(pane, bar, None, "toolbar", t)
}

/// The path bar's directory suggestions. Rune stacks anchored overlays in
/// tree order, so the pane adds them after its list, as it does the menu.
fn suggestions(pane: &Pane, t: &Theme) -> Option<El> {
    if pane.completion_names.is_empty() {
        return None;
    }
    let id = pane.id;
    let height = dropdown::menu_height(pane.completion_names.len().min(8), 0);
    let panel = dropdown::panel(format!("{}/suggestions", pane.key()), t)
        .min_w(0.)
        .max_h(height)
        .scroll(rune::ScrollSpec::default())
        .children(
            pane.completion_names
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let mut item = dropdown::item(
                        format!("{}/suggestion/{index}", pane.key()),
                        &visible(name),
                        false,
                        t,
                    )
                    .focusable(false)
                    .press_on_down()
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        with_pane(s, id, tx, |pane, tx| {
                            pane.completion_highlight = Some(index);
                            pane.accept_completion(false, tx);
                        });
                    });
                    if pane.completion_highlight == Some(index) {
                        item = item.fill(t.selection);
                    }
                    item
                }),
        );
    Some(motion::pop(
        panel
            .w(pane.path_width)
            .anchored(
                pane.path_key(),
                rune::Side::Bottom,
                rune::Align::Start,
                dropdown::GAP,
            )
            .anchored_flip(false),
        -4.,
        t.still,
    ))
}

fn path_bar(pane: &Pane, t: &Theme) -> El {
    let id = pane.id;
    let label = pane.title().to_owned();
    let field = text_input::field(
        pane.path_key(),
        &label,
        &pane.input,
        "",
        false,
        pane.input.focused,
        t,
    )
    .w_full()
    .edits(move |s: &mut App| s.ws.file_pane_mut(id).map(|pane| &mut pane.input))
    .on_input_change(move |s: &mut App, tx: &mut Tx| {
        with_pane(s, id, tx, |pane, _| pane.path_edited(true));
    })
    .on_input_key(move |s: &mut App, event, tx: &mut Tx| {
        let mut used = false;
        with_pane(s, id, tx, |pane, tx| used = pane.path_key_event(event, tx));
        used
    })
    .on_focus_change(move |s: &mut App, focused, tx: &mut Tx| {
        with_pane(s, id, tx, |pane, _| pane.path_focus(focused));
    });
    // A long path shows its tail while the field is not focused. Rune rests a
    // blurred field at its start, so the blurred field hides its text and a copy
    // under it, cut at the head, shows the tail. The field stays on top and
    // takes every click, and the tree keeps one shape so focusing the field
    // doesn't remount it.
    let focused = pane.input.focused;
    let shown = |color: Color| if focused { color } else { Color::TRANSPARENT };
    // The 8 px padding plus the 1 px border, clipped inside to keep the text in
    // the field's content box.
    let tail = el()
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .px(9.)
        .inert()
        .child(
            row().w_full().h_full().items_center().child(
                text(pane.input.text.clone())
                    .font(type_::BODY)
                    .color(if focused { Color::TRANSPARENT } else { t.text })
                    .truncate_head()
                    .a11y_hidden(),
            ),
        );
    let field = el()
        .w_full()
        .h(30.)
        .radius(6.)
        .fill(t.panel)
        .child(tail)
        .child(field.fill(Color::TRANSPARENT).color(shown(t.text)));
    el().key(format!("{}/path-bar", pane.key()))
        .grow(1.)
        .shrink()
        .min_w(0.)
        .on_layout(move |s: &mut App, rect: [f32; 4]| {
            if let Some(pane) = s.ws.file_pane_mut(id) {
                pane.path_width = rect[2];
            }
        })
        .child(field)
}

/// Takes files dragged in from another app: remote panes upload them into
/// `folder` (the pane's folder when None), refusing Vela's own staged copies.
/// The list also takes the staged files being dragged out of this window
/// (`native_drag`), as it takes the payload drag.
fn external_drop_zone(
    pane: &Pane,
    element: El,
    folder: Option<Arc<std::path::Path>>,
    zone: &'static str,
    t: &Theme,
) -> El {
    let external = super::finder::EXTERNAL_DROP && pane.source.side() == Side::Remote;
    let own = NATIVE_DRAG && zone == "list";
    if !external && !own {
        return element;
    }
    let id = pane.id;
    let hover_folder = folder.clone();
    // The zone under the drag takes a selection tint, a folder row in full and
    // the pane's own zones at 35 %. Folder rows tint themselves.
    let mut element = element;
    if folder.is_none() && pane.external_hover == Some(None) && pane.external_zone == zone {
        element = element.fill(t.text_selection.alpha(t.text_selection.a * 0.35));
    }
    if own {
        element =
            element.on_drop_move(move |s: &mut App, point: rune::PointerEvent, tx: &mut Tx| {
                with_files(s, id, tx, |files, tx| {
                    files.native_hover(id, Some(point.y), tx)
                });
            });
    }
    element
        .accepts_drag(move |s: &App, paths: &[PathBuf]| {
            if s.ws.is_own_drag(id, paths) {
                own
            } else {
                external && super::finder::valid_external_paths(paths)
            }
        })
        .on_drop_hover(move |s: &mut App, over: bool, tx: &mut Tx| {
            let paths = tx.drag_paths().map(<[PathBuf]>::to_vec).unwrap_or_default();
            if own {
                let y = tx.drop_point().filter(|_| over).map(|point| point.y);
                let mut ours = false;
                with_files(s, id, tx, |files, tx| {
                    ours = files.dragging_natively();
                    files.native_hover(id, y, tx);
                });
                if ours {
                    return;
                }
            }
            crate::dev::log(format_args!(
                "Finder drop: hover {over}, {} paths",
                paths.len()
            ));
            // Copy is the only action accepted, so originals are never moved.
            if over {
                tx.set_drop_operation(Some(rune::DragOperation::Copy));
            }
            with_pane(s, id, tx, |pane, _| {
                let valid = over && external && super::finder::valid_external_paths(&paths);
                if valid {
                    pane.external_hover = Some(hover_folder.clone());
                    pane.external_zone = zone;
                } else if pane.external_zone == zone
                    && pane.external_hover.as_ref() == Some(&hover_folder)
                {
                    // Only the zone that holds the hover clears it, whatever
                    // order the leave and the next enter arrive in.
                    pane.external_hover = None;
                }
            });
        })
        .on_drop_files(move |s: &mut App, paths: &[PathBuf], tx: &mut Tx| {
            if s.ws.is_own_drag(id, paths) {
                let y = tx.drop_point().map(|point| point.y);
                with_files(s, id, tx, |files, tx| files.native_drop(id, y, tx));
                return;
            }
            crate::dev::log(format_args!("Finder drop: {} paths", paths.len()));
            let folder = folder.clone();
            with_pane(s, id, tx, |pane, _| {
                pane.external_hover = None;
                pane.finder_drop(paths, folder.as_deref());
            });
        })
}

fn sort_chevron(descending: bool, t: &Theme) -> El {
    let chevron = sized(IconName::ChevronDown, 12.).color(t.secondary_text);
    if descending {
        chevron
    } else {
        chevron.rotate(std::f32::consts::PI)
    }
}

/// A resize handle: 8 px wide on the left edge of a metadata column or
/// across the split, with a 1 px line that darkens while dragged.
fn handle(key: String, target: Target, pane: Option<u64>, active: bool, t: &Theme) -> El {
    let line =
        el().absolute(3., 0.)
            .w(1.)
            .h_full()
            .fill(if active { t.secondary_text } else { t.border });
    let mut handle = el()
        .key(key)
        .role("separator")
        .label("Resize")
        .w(8.)
        .h_full()
        .cursor(Cursor::ResizeColumn)
        .hover_fill(t.hover)
        .child(line)
        .on_double_press(move |s: &mut App, _: &mut Tx| s.ws.files_layout.reset(target))
        .on_drag(move |s: &mut App, drag: &mut rune::Drag, tx: &mut Tx| {
            if drag.clicks > 1 {
                return;
            }
            match drag.phase {
                Phase::Down => {
                    let width = pane
                        .and_then(|id| s.ws.files_for_pane(id).map(|files| files.width))
                        .unwrap_or(0.);
                    let recorded = pane.and_then(|id| s.ws.file_pane(id)).map(|pane| {
                        let columns = Columns::of(pane, &s.ws.files_layout);
                        (
                            pane.left,
                            columns.shown(),
                            (pane.width - 174. - columns.used()).max(0.),
                        )
                    });
                    if let Some((left, shown, free)) = recorded {
                        s.ws.files_layout.columns[left as usize] = (shown, free);
                    }
                    s.ws.files_layout.begin(target, width);
                }
                Phase::Move => s.ws.files_layout.move_by(drag.dx),
                Phase::Up => {
                    s.ws.files_layout.end(drag.dx);
                    s.ws.save_files_layout(tx);
                }
            }
        });
    if active {
        handle = handle.fill(t.hover);
    }
    handle
}

fn header(pane: &Pane, columns: Columns, sort: FileSort, layout: &FileLayout, t: &Theme) -> El {
    let left = pane.left;
    let resizing = layout.drag.is_some();
    let cell = |column: SortColumn, label: &'static str| {
        let mut content = row()
            .child_exit(rune::Transition::none())
            .h_full()
            .min_w(0.)
            .items_center()
            .gap(4.)
            .child(
                text(label)
                    .key("label")
                    .font(type_::META_MEDIUM)
                    .color(t.secondary_text)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            );
        if column == SortColumn::Size {
            content = content.justify_end();
        }
        if sort.column == column {
            content = content.child(sort_chevron(sort.descending, t).key("sort"));
        }
        let mut cell = el()
            .key(format!("{}/header/{label}", pane.key()))
            .role("button")
            .label(label)
            .h_full()
            .min_w(0.)
            .child(content.w_full());
        cell = if column == SortColumn::Name {
            cell.grow(1.).shrink().pl(38.)
        } else {
            cell.w(layout::width(columns.widths, column))
        };
        if column == SortColumn::Modified {
            cell = cell.pl(DATE_INSET);
        }
        if !resizing {
            cell = cell
                .hover_fill(t.hover)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.ws.sort_files(left, column, tx);
                });
        }
        if column != SortColumn::Name {
            let target = Target::Column(left, column);
            let active = layout.drag.as_ref().is_some_and(|d| d.target == target);
            cell = cell.child(
                handle(
                    format!("{}/resize/{}", pane.key(), column as u32),
                    target,
                    Some(pane.id),
                    active,
                    t,
                )
                .absolute(-8., 0.),
            );
        }
        cell
    };
    let mut header = row()
        .key(format!("{}/headers", pane.key()))
        .child_exit(rune::Transition::none())
        .items_center()
        .w_full()
        .h(ROW_HEIGHT)
        .px(8.)
        .gap(8.)
        .fill(t.content(t.sidebar))
        .border_sides([0., 0., 1., 0.], t.border)
        .child(cell(SortColumn::Name, "Name"));
    for (shown, column, label) in [
        (columns.size, SortColumn::Size, "Size"),
        (columns.modified, SortColumn::Modified, "Modified"),
        (columns.permissions, SortColumn::Permissions, "Permissions"),
        (columns.owner, SortColumn::Owner, "Owner"),
    ] {
        if shown {
            header = header.child(cell(column, label));
        }
    }
    external_drop_zone(pane, header, None, "header", t)
}

/// Sizes end where dates start, so dates keep this much more from them than the
/// gap between columns.
const DATE_INSET: f32 = 6.;

/// How long the rows of an opened folder take to appear, in seconds.
const ROW_FADE: f32 = 0.3;

struct RowStyle {
    theme: Theme,
    columns: Columns,
    active: bool,
    now: CalendarDay,
    cut: Option<Rc<std::collections::HashSet<PathBuf>>>,
    /// Reduce Motion is on.
    still: bool,
}

fn metadata(
    columns: Columns,
    child: &super::tree::ChildNode,
    now: CalendarDay,
    t: &Theme,
) -> Vec<El> {
    let w = columns.widths;
    let cell = |key: &'static str, value: &str, width: f32| {
        text(value)
            .key(key)
            .font(type_::META)
            .color(t.secondary_text)
            .w(width)
            .truncate()
    };
    let mut cells = Vec::new();
    if columns.size {
        cells.push(
            cell("size", &child.size_text, w.size)
                .align(rune::Align::End)
                .font_features([(*b"tnum", 1)]),
        );
    }
    if columns.modified {
        let date = child
            .mtime_parts
            .as_ref()
            .map_or_else(|| "—".to_owned(), |date| date.text(now).to_string());
        cells.push(cell("modified", &date, w.modified).pl(DATE_INSET));
    }
    if columns.permissions {
        cells.push(
            cell("permissions", &child.permissions_text, w.permissions).font(type_::MONO_META),
        );
    }
    if columns.owner {
        cells.push(cell("owner", &child.owner_text, w.owner));
    }
    cells
}

fn file_drag(pane: &Pane, path: &Arc<std::path::Path>, name: &str) -> (FileDrag, String) {
    let tree = &pane.tree;
    if tree.selected.len() > 1 && tree.selected.contains(path) {
        let selected = tree.selected_paths();
        if selected.len() > 1 {
            let label = format!("{} items", selected.len());
            return (
                FileDrag {
                    pane: pane.id,
                    side: pane.source.side(),
                    paths: selected,
                },
                label,
            );
        }
    }
    (
        FileDrag {
            pane: pane.id,
            side: pane.source.side(),
            paths: Arc::from([path.to_path_buf()]),
        },
        name.to_owned(),
    )
}

/// The drag chip: the item's icon and name, or the item count, on a raised 26
/// px chip with an accent border, 8 px from the pointer.
pub fn drag_chip(label: &str, name: IconName, t: &Theme) -> El {
    el().pl(8.).pt(8.).child(
        row()
            .items_center()
            .gap(4.)
            .px(8.)
            .h(26.)
            .max_w(220.)
            .radius(6.)
            .border(1., t.accent)
            .fill(t.raised)
            .child(icon(name).color(t.secondary_text))
            .child(
                text(label)
                    .font(type_::META)
                    .color(t.text)
                    .shrink()
                    .min_w(0.)
                    .truncate(),
            ),
    )
}

/// Makes `element` drag the selection (or its own row) inside Vela, and out
/// of the window as files when the pane allows it.
fn drag_source(
    element: El,
    pane: &Pane,
    drag: FileDrag,
    label: String,
    name: IconName,
    t: &Theme,
) -> El {
    let id = pane.id;
    let theme = *t;
    let paths = drag.paths.clone();
    let out_paths = drag.paths.clone();
    let out = move |s: &App| {
        s.ws.file_pane(id)
            .and_then(|pane| pane.drag_out_item(&out_paths))
    };
    if pane.drags_natively(&paths) {
        return element
            .drag_out(out)
            .on_drag_start(move |s: &mut App, tx: &mut Tx| {
                let (drag, label) = (drag.clone(), label.clone());
                with_files(s, id, tx, |files, _| {
                    files.begin_native_drag(drag, label, name);
                });
            })
            .on_drag_end(move |s: &mut App, outcome, tx: &mut Tx| {
                crate::dev::log(format_args!("File drag: ended {outcome:?}"));
                with_files(s, id, tx, |files, _| files.end_native_drag());
            });
    }
    let end_paths = paths.clone();
    let element = element
        .drag_payload(drag)
        .drag_preview(move |_: &App| drag_chip(&label, name, &theme))
        .on_payload_drag_start(move |s: &mut App, _, tx: &mut Tx| {
            let paths = paths.clone();
            with_files(s, id, tx, |files, _| {
                files.payload_drag = Some((id, paths.clone()));
                for pane in files.panes_mut() {
                    pane.dragging = true;
                }
                if let Some(pane) = files.pane_mut(id) {
                    pane.start_drag(paths);
                }
            });
        })
        .on_payload_drag_end(move |s: &mut App, outcome, tx: &mut Tx| {
            crate::dev::log(format_args!("File drag: ended {outcome:?}"));
            with_files(s, id, tx, |files, _| {
                files.end_drag();
                files.payload_drag = None;
                if NATIVE_DRAG
                    && matches!(outcome, rune::PayloadDragOutcome::ReleasedOutside { .. })
                    && let Some(pane) = files.pane(id)
                {
                    pane.drag_left_window(&end_paths);
                }
            });
        });
    if NATIVE_DRAG {
        element
    } else {
        element.drag_out(out)
    }
}

/// Tells the line under an opened folder, which reads "Loading…" or an error,
/// from the folder's own row: both have the folder's path.
const STATUS_ROW: &str = "//status";

/// Where the text of a line in the place of rows starts: under the icons, or
/// closer to the edge in a narrow pane.
fn message_inset(columns: Columns) -> f32 {
    if columns.size { 18. } else { 4. }
}

fn row_element_key(pane: &Pane, row: &super::tree::Row) -> String {
    let mut key = pane.row_key(row.path());
    if row.entry().is_none() {
        key.push_str(STATUS_ROW);
    }
    key
}

/// A row's children all carry keys and go at once, since drop decorations, a
/// rename and the columns come and go between them (see [`overlay`]).
fn row_view(pane: &Pane, index: usize, style: &RowStyle) -> El {
    let t = &style.theme;
    let columns = style.columns;
    let row_data = &pane.tree.rows[index];
    let offset = row_data.depth.min(9) as f32 * 14.;
    let base = row()
        .key(row_element_key(pane, row_data))
        .child_exit(rune::Transition::none())
        .items_center()
        .w_full()
        .h(ROW_HEIGHT)
        .px(8.)
        .gap(8.)
        .clip_rounded(0.);
    let (decoration, target_folder) = match pane.drop_target.as_ref().map(|drop| &drop.target) {
        Some(DropKind::Folder {
            row,
            block,
            expanded,
        }) if block.contains(&index) => {
            let first = index == *block.start();
            let last = index == *block.end();
            let mut slice = el()
                .pin(Some(2.), Some(0.), Some(2.), Some(0.))
                .border_sides(
                    [
                        if first { 2. } else { 0. },
                        2.,
                        if last { 2. } else { 0. },
                        2.,
                    ],
                    t.accent,
                )
                .corners([
                    if first { 6. } else { 0. },
                    if first { 6. } else { 0. },
                    if last { 6. } else { 0. },
                    if last { 6. } else { 0. },
                ]);
            if *expanded {
                slice = slice.fill(t.accent.alpha(t.accent.a * 0.2));
            }
            (Some(overlay(slice, "drop-block")), index == *row)
        }
        _ => (None, false),
    };
    let RowState::Entry(child) = &row_data.state else {
        let (label, color) = match &row_data.state {
            RowState::Loading(_) => ("Loading…".to_owned(), t.secondary_text),
            RowState::Error(_, error) => (format!("Couldn't read the folder: {error}"), t.danger),
            RowState::Entry(_) => unreachable!(),
        };
        // It goes at once: the folder's items take its place.
        return base
            .transition(rune::Transition::none())
            .children(decoration)
            .child(
                text(label)
                    .key("message")
                    .font(type_::META)
                    .color(color)
                    .min_w(0.)
                    .shrink()
                    .pl(offset + message_inset(columns))
                    .truncate(),
            );
    };
    let entry = &child.entry;
    let expanded = row_data.expanded;
    let expandable = entry.is_directory();
    let path = row_data.path().clone();
    let selected = pane.tree.selected.contains(&path);
    let cut = style
        .cut
        .as_ref()
        .is_some_and(|cut| cut.contains(path.as_ref()));
    let name: &str = &child.display_name;
    let file_icon = match entry.kind {
        EntryKind::Directory if expanded || target_folder => IconName::FolderOpen,
        EntryKind::Directory => IconName::Folder,
        EntryKind::Symlink => IconName::Symlink,
        _ if child.is_text => IconName::FileText,
        _ => IconName::File,
    };
    let id = pane.id;
    let mut disclosure = row().w(18.).h_full().items_center();
    if expandable {
        let chevron = motion::chevron(
            sized(IconName::ChevronRight, 14.).color(t.secondary_text),
            expanded,
        )
        .transition(rune::Transition::none());
        let disclose = path.clone();
        disclosure = disclosure
            .key(format!("{}/disclose", pane.row_key(&path)))
            .role("button")
            .label(if expanded { "Collapse" } else { "Expand" })
            .child(chevron)
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if tx.press_clicks() != 1 {
                    return;
                }
                let path = disclose.clone();
                with_pane(s, id, tx, |pane, tx| {
                    tx.focus(pane.list_key(), false);
                    pane.set_expanded(path, !expanded, tx);
                });
            });
    }
    let editing = pane
        .rename
        .as_ref()
        .filter(|rename| rename.path == path.as_ref());
    let mut name_cell = el().ml(4.).min_w(0.).child_exit(rune::Transition::none());
    if let Some(edit) = editing {
        name_cell = name_cell.grow(1.).child(rename_field(pane, edit, t));
    } else {
        name_cell = name_cell.shrink().child(
            text(name)
                .key("name")
                .font(type_::BODY)
                .color(if cut { t.secondary_text } else { t.text })
                .truncate(),
        );
    }
    let mut file_icon_el = icon(file_icon).color(t.secondary_text);
    if cut {
        file_icon_el = file_icon_el.opacity(CUT_ICON_OPACITY);
    }
    let mut handle = row()
        .key(format!("{}/name", pane.row_key(&path)))
        .items_center()
        // It gives way to the indent and the disclosure, so a long name ends
        // in an ellipsis inside the column.
        .shrink()
        .min_w(64.)
        .h_full()
        .child(file_icon_el)
        .child(name_cell);
    if editing.is_some() {
        handle = handle.grow(1.);
    }
    // A selected row drags the selection from anywhere on it, as in Finder.
    // Unselected rows keep the drag on the icon and name, so their blank
    // space can start a selection box.
    // The name keeps its own press in both states, so the second press of a
    // double click lands on the element the first one did (Rune counts
    // clicks per element) even though the first selects the row.
    let row_handle = selected && editing.is_none();
    if editing.is_none() {
        let (drag, label) = file_drag(pane, &path, name);
        let click = path.clone();
        handle = drag_source(handle, pane, drag, label, file_icon, t).on_press(
            move |s: &mut App, tx: &mut Tx| {
                let (mode, clicks) = (selection_mode(tx.mods()), tx.press_clicks());
                let path = click.clone();
                with_pane(s, id, tx, |pane, tx| {
                    if let Some(index) = pane.row_index(&path) {
                        pane.click_row(index, mode, clicks, tx);
                    }
                });
            },
        );
    }
    let mut element = base
        .role("treeitem")
        .label(name)
        .level(row_data.depth as u32 + 1);
    if expandable {
        element = element.expanded(expanded);
    }
    if selected {
        element = element.fill(if style.active {
            t.text_selection
        } else {
            t.selection
        });
    } else {
        element = element.hover_fill(t.hover);
    }
    element = element.children(decoration);
    if target_folder {
        element = element.child(
            overlay(
                el().pin(Some(4.), Some(2.), Some(4.), Some(2.)),
                "drop-folder",
            )
            .radius(6.)
            .fill(t.text_selection),
        );
    }
    if pane
        .external_hover
        .as_ref()
        .is_some_and(|folder| folder.as_ref() == Some(&path))
    {
        element = element.fill(t.text_selection);
    }
    element = element.child(
        row()
            .key("content")
            .grow(1.)
            .shrink()
            .min_w(0.)
            .h_full()
            .items_center()
            .clip_rounded(0.)
            .pl(offset)
            .child(disclosure)
            .child(handle),
    );
    let cells = metadata(columns, child, style.now, t);
    if editing.is_none() && !cells.is_empty() {
        // The permissions' font has a baseline of its own, and moving to that
        // of the others must not move them.
        element = element.child(
            row()
                .key("metadata")
                .child_exit(rune::Transition::none())
                .h(type_::LINE)
                .items_baseline()
                .gap(8.)
                .children(cells),
        );
    }
    if let Some(error) = editing.and_then(|edit| edit.error) {
        element = element.child(
            text(error)
                .key("error")
                .font(type_::META)
                .color(t.danger)
                .truncate(),
        );
    }
    if row_handle {
        let (drag, label) = file_drag(pane, &path, name);
        let click = path.clone();
        element = drag_source(element, pane, drag, label, file_icon, t).on_press(
            move |s: &mut App, tx: &mut Tx| {
                let (mode, clicks) = (selection_mode(tx.mods()), tx.press_clicks());
                let path = click.clone();
                with_pane(s, id, tx, |pane, tx| {
                    if let Some(index) = pane.row_index(&path) {
                        pane.click_row(index, mode, clicks, tx);
                    }
                });
            },
        );
    }
    // Only the build that adds a row reads this; a row always leaves at once.
    let fading = pane.expansion.as_ref().is_some_and(|expansion| {
        expansion.since.elapsed() < FADE_WINDOW
            && path.starts_with(&expansion.folder)
            && *path != *expansion.folder
    });
    if expandable {
        element = external_drop_zone(pane, element, Some(path.clone()), "row", t);
    }
    // Border slices must remain opaque while a spring-loaded branch appears.
    if fading && decoration_free(pane, index) {
        motion::fade_in(element, ROW_FADE, style.still)
    } else {
        element.transition(rune::Transition::none())
    }
}

/// A drop decoration drawn over a row or the list. The key keeps it from
/// taking the identity of the content beside it: Rune matches unkeyed children
/// by position, so inserting one before them would leave a displaced copy of
/// each fading out. It comes and goes at once.
fn overlay(el: El, key: &'static str) -> El {
    el.key(key).inert().transition(rune::Transition::none())
}

fn decoration_free(pane: &Pane, index: usize) -> bool {
    !matches!(&pane.drop_target, Some(DropTarget { target: DropKind::Folder { block, .. }, .. }) if block.contains(&index))
}

fn rename_field(pane: &Pane, edit: &super::rename::InlineRename, t: &Theme) -> El {
    let id = pane.id;
    rune::text_input(&edit.input, type_::BODY)
        .key(pane.rename_key())
        .label("Name")
        .single_line()
        .w_full()
        .h(21.)
        .px(4.)
        .py(1.5)
        .fill(t.panel)
        .radius(4.)
        .border(
            1.,
            if edit.error.is_some() {
                t.danger
            } else {
                t.accent
            },
        )
        .no_focus_ring()
        .color(t.text)
        .caret(t.accent, t.text_selection)
        .edits(move |s: &mut App| {
            s.ws.file_pane_mut(id)
                .and_then(|pane| pane.rename.as_mut())
                .map(|rename| &mut rename.input)
        })
        .on_input_change(move |s: &mut App, tx: &mut Tx| {
            with_pane(s, id, tx, |pane, _| {
                if let Some(rename) = pane.rename.as_mut() {
                    rename.error = None;
                }
            });
        })
        .on_input_key(move |s: &mut App, event, tx: &mut Tx| {
            let mut used = false;
            with_pane(s, id, tx, |pane, tx| {
                used = pane.rename_key_event(event, tx)
            });
            used
        })
        .on_focus_change(move |s: &mut App, focused, tx: &mut Tx| {
            // A server's menu gives the focus back when it closes.
            if !focused && s.ws.row_menu.is_none() {
                with_pane(s, id, tx, |pane, tx| {
                    if pane.rename.as_ref().is_some_and(|rename| !rename.busy) {
                        pane.commit_rename(tx);
                    }
                });
            }
        })
}

/// The pane holds the focus, or the menu opened from it does.
fn is_active(pane: &Pane, picker: Option<&Picker>) -> bool {
    pane.active || pane.menu.is_some() || picker.is_some_and(|picker| picker.choices.is_some())
}

fn footer(pane: &Pane, picker: Option<&Picker>, t: &Theme) -> El {
    let count = pane.tree.count;
    let selected = pane.tree.selected.len();
    let mut footer = row()
        .key(format!("{}/footer", pane.key()))
        .child_exit(rune::Transition::none())
        .h(28.)
        .items_center()
        .gap(8.)
        .px(8.)
        .border_sides(
            [1., 0., 0., 0.],
            if is_active(pane, picker) {
                t.accent
            } else {
                t.border
            },
        );
    if t.glassy {
        footer = footer.fill(t.content(t.panel));
    }
    footer = match picker {
        Some(picker) => footer.child(picker_view(pane, picker, t)),
        None => footer.child(
            text("Remote")
                .key("source")
                .font(type_::META_MEDIUM)
                .color(t.secondary_text),
        ),
    };
    if pane.left_waiting {
        return footer;
    }
    // Nothing is counted before the folder is listed.
    let listed = pane.tree.listed();
    if listed {
        let summary = match (count, selected) {
            (1, 0) => "1 item".into(),
            (_, 0) => format!("{count} items"),
            (1, 1) => "1 item · 1 selected".into(),
            (_, 1) => format!("{count} items · 1 selected"),
            _ => format!("{count} items · {selected} selected"),
        };
        footer = footer.child(
            text(summary)
                .key("summary")
                .font(type_::META)
                .color(t.secondary_text)
                .shrink()
                .min_w(0.)
                .truncate(),
        );
    }
    if pane.location.is_some() {
        footer = footer.child(
            text(if listed {
                "· Loading…"
            } else {
                "Loading…"
            })
            .key("loading")
            .font(type_::META)
            .color(t.secondary_text),
        );
    }
    footer
}

/// A 22 px button naming the left pane's source, with a menu of Local and the
/// other saved servers above it.
fn picker_view(pane: &Pane, picker: &Picker, t: &Theme) -> El {
    let id = pane.id;
    // A secondary button with the footer's 12 px text, medium.
    let trigger = button::shell("left-source", Variant::Secondary, t)
        .label(format!("Left pane source: {}", picker.label))
        .help(picker.label.as_str())
        .h(22.)
        .min_w(0.)
        .px(4.)
        .gap(4.)
        // One gap before the name.
        .child(el())
        .child(
            text(picker.label.as_str())
                .font(type_::META_MEDIUM)
                .color(t.text)
                .shrink()
                .min_w(0.)
                .truncate()
                .a11y_hidden(),
        )
        .child(sized(IconName::ChevronDown, 12.).color(t.secondary_text))
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.toggle_left_menu(id, tx));
    el().key("left-source-wrapper").min_w(0.).child(trigger)
}

/// The menu of the left pane's source, above its button.
fn source_menu(pane: &Pane, picker: &Picker, t: &Theme) -> Option<El> {
    let choices = picker.choices.as_ref()?;
    let id = pane.id;
    let keys = "left-source-menu";
    let panel = dropdown::panel(keys, t)
        .role("menu")
        .w(250.)
        .scroll(rune::ScrollSpec::default())
        .anchored(
            "left-source",
            rune::Side::Top,
            rune::Align::Start,
            dropdown::GAP,
        )
        .modal_tx(true, move |s: &mut App, tx: &mut Tx| {
            s.ws.close_left_menu(tx)
        })
        .on_key(move |s: &mut App, event, tx: &mut Tx| match event.key {
            rune::Key::Down => {
                tx.focus_next_in(keys, true);
                true
            }
            rune::Key::Up => {
                tx.focus_previous_in(keys, true);
                true
            }
            rune::Key::Escape | rune::Key::Tab => {
                s.ws.close_left_menu(tx);
                true
            }
            _ => menu_key(s, id, event, tx),
        })
        .children(
            choices
                .iter()
                .enumerate()
                .map(|(index, (server, name, address))| {
                    let server = server.clone();
                    dropdown::item(
                        format!("left-source-option/{index}"),
                        name,
                        server == picker.selected,
                        t,
                    )
                    .children(address.as_ref().map(|address| {
                        text(address.as_str())
                            .font(type_::META)
                            .color(t.secondary_text)
                            .max_w(132.)
                            .truncate()
                    }))
                    .on_press(move |s: &mut App, tx: &mut Tx| {
                        s.ws.choose_left(server.clone(), tx);
                    })
                }),
        );
    Some(motion::pop(panel, 4., t.still))
}

fn list(pane: &Pane, columns: Columns, active: bool, still: bool, t: &Theme) -> El {
    let id = pane.id;
    let style = Rc::new(RowStyle {
        theme: *t,
        columns,
        active,
        now: SystemTime::now().into(),
        cut: pane.cut_rows(),
        still,
    });
    let rows = col()
        .key(format!("{}/rows", pane.key()))
        .w_full()
        .growth(rune::GrowthSpec::default())
        .virtual_rows(
            pane.tree.rows.len(),
            ROW_HEIGHT,
            move |s: &App, i| {
                s.ws.file_pane(id)
                    .and_then(|pane| pane.tree.rows.get(i))
                    .map_or("".into(), |row| {
                        let path = row.path().to_string_lossy();
                        if row.entry().is_some() {
                            path
                        } else {
                            format!("{path}{STATUS_ROW}").into()
                        }
                    })
            },
            move |s: &App, i| match s.ws.file_pane(id) {
                Some(pane) if i < pane.tree.rows.len() => row_view(pane, i, &style),
                _ => el().h(ROW_HEIGHT),
            },
        );
    let mut list = el()
        .key(pane.list_key())
        .role("tree")
        .label(pane.title())
        .focusable(true)
        .no_focus_ring()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .w_full()
        .clip_rounded(0.)
        .child(
            col()
                .key(format!("{}/scroll", pane.key()))
                .w_full()
                .h_full()
                .scroll(rune::ScrollSpec::default())
                .on_scroll_offset_state(move |s: &mut App, pos: rune::ScrollPos, tx: &mut Tx| {
                    with_pane(s, id, tx, |pane, tx| pane.scrolled(pos.offset[1], tx));
                })
                .child(rows),
        )
        .on_layout(move |s: &mut App, rect: [f32; 4]| {
            if let Some(pane) = s.ws.file_pane_mut(id) {
                pane.list_height = rect[3];
            }
        })
        .on_focus_change(move |s: &mut App, focused, tx: &mut Tx| {
            with_pane(s, id, tx, |pane, _| pane.list_focused = focused);
        })
        .on_key(move |s: &mut App, event, tx: &mut Tx| {
            let mut used = false;
            with_pane(s, id, tx, |pane, tx| used = pane.list_key_event(event, tx));
            used
        })
        .on_drag(move |s: &mut App, drag: &mut rune::Drag, tx: &mut Tx| {
            let point = (drag.x, drag.y);
            let mode = selection_mode(drag.press_mods);
            let clicks = drag.clicks;
            with_pane(s, id, tx, |pane, tx| match drag.phase {
                Phase::Down => pane.begin_marquee(point, mode, clicks, tx),
                Phase::Move => pane.move_marquee(point, tx),
                Phase::Up => {
                    if drag.escaped {
                        pane.cancel_marquee();
                    } else {
                        pane.end_marquee(tx);
                    }
                }
            });
        })
        .on_secondary_press_local(move |s: &mut App, point: rune::PointerEvent, tx: &mut Tx| {
            with_pane(s, id, tx, |pane, tx| {
                let y = point.y + pane.scroll_y;
                let index = (y >= 0. && y < ROW_HEIGHT * pane.tree.rows.len() as f32)
                    .then(|| (y / ROW_HEIGHT) as usize);
                pane.open_menu(index, point.window_x, point.window_y, tx);
            });
        })
        .on_payload_hover(
            move |s: &mut App, hover: &rune::PayloadHover, tx: &mut Tx| {
                let Some(drag) = hover.downcast_ref::<FileDrag>().cloned() else {
                    return;
                };
                let y = hover.point().map(|point| point.y);
                with_files(s, id, tx, |files, tx| files.drag_over(id, y, &drag, tx));
            },
        )
        .on_payload_drop_as::<App, FileDrag>(
            move |s: &mut App, drag: &FileDrag, _, tx: &mut Tx| {
                let drag = drag.clone();
                with_files(s, id, tx, |files, _| files.drop_files(id, &drag));
            },
        );
    if t.glassy {
        list = list.fill(t.content(t.panel));
    }
    if let Some([x, y, w, h]) = pane.marquee_rect() {
        list = list.child(
            el().key("marquee")
                .absolute(x, y)
                .w(w)
                .h(h)
                .fill(t.accent.alpha(t.accent.a * 0.12))
                .border(1., t.accent.alpha(t.accent.a * 0.6))
                .inert(),
        );
    }
    if pane.tree.rows.is_empty() {
        list = list.child(
            row()
                .key("empty")
                .transition(motion::only_in(rune::Transition::opacity()))
                .absolute(8. + message_inset(columns), 0.)
                .h(ROW_HEIGHT)
                .items_center()
                .inert()
                .child(
                    text("Empty folder")
                        .font(type_::META)
                        .color(t.secondary_text),
                ),
        );
    }
    let root_drop = pane
        .drop_target
        .as_ref()
        .is_some_and(|drop| drop.target == DropKind::Root);
    if root_drop {
        list = list.child(
            overlay(
                el().pin(Some(2.), Some(2.), Some(2.), Some(2.)),
                "drop-root",
            )
            .radius(6.)
            .border(2., t.accent)
            .fill(t.accent.alpha(t.accent.a * 0.2)),
        );
    }
    external_drop_zone(pane, list, None, "list", t)
}

/// One pane: toolbar, path error, column headers, the list and the footer.
pub fn pane_view(
    pane: &Pane,
    layout: &FileLayout,
    picker: Option<&Picker>,
    still: bool,
    t: &Theme,
) -> El {
    let id = pane.id;
    let mut view = col()
        .key(pane.key())
        .grow(1.)
        .shrink()
        .min_w(0.)
        .min_h(0.)
        .h_full()
        .clip_rounded(0.)
        .on_layout(move |s: &mut App, rect: [f32; 4]| {
            if let Some(pane) = s.ws.file_pane_mut(id) {
                pane.left_x = rect[0];
                pane.width = rect[2];
            }
        })
        .on_focus_within_change(move |s: &mut App, focused, tx: &mut Tx| {
            with_pane(s, id, tx, |pane, _| pane.active = focused);
        })
        .on_key(move |s: &mut App, event, tx: &mut Tx| {
            let mut used = false;
            with_pane(s, id, tx, |pane, tx| used = pane.pane_key_event(event, tx));
            used
        });
    if pane.left_waiting {
        return view
            .child_exit(rune::Transition::none())
            .child(
                el().key(format!("{}/waiting", pane.key()))
                    .transition(rune::Transition::none())
                    .grow(1.)
                    .w_full()
                    .center()
                    .child(motion::spin(
                        icon(IconName::Spinner).color(t.secondary_text),
                    )),
            )
            .child(footer(pane, picker, t));
    }
    let columns = Columns::of(pane, layout);
    view = view.child(toolbar(pane, t));
    if let Some(error) = &pane.path_error {
        view = view.child(motion::arrive(
            text(error.as_str())
                .key(format!("{}/path-error", pane.key()))
                .font(type_::META)
                .color(t.danger)
                .fill(t.danger_bg)
                .px(8.)
                .py(4.)
                .w_full(),
            -4.,
            t.still,
        ));
    }
    view = view
        .child(header(
            pane,
            columns,
            layout.pane(pane.left).sort,
            layout,
            t,
        ))
        .child(list(pane, columns, is_active(pane, picker), still, t))
        .children(suggestions(pane, t));
    view.child(footer(pane, picker, t))
}

/// The open menus of the Files view: a pane's right-click menu and the left
/// pane's source. Each pane clips what it holds, so they go over the window.
pub fn menus(
    files: &Files,
    picker: &Picker,
    external: Option<&crate::external_terminal::Installed>,
    t: &Theme,
) -> Vec<El> {
    let mut menus: Vec<El> = files
        .panes()
        .filter_map(|pane| Some(super::menu::view(pane, pane.menu.as_ref()?, external, t)))
        .collect();
    menus.extend(source_menu(files.left(), picker, t));
    menus
}

/// Passes a key an open menu didn't use to its pane.
pub fn menu_key(s: &mut App, id: u64, event: &rune::KeyEvent, tx: &mut Tx) -> bool {
    let mut used = false;
    with_pane(s, id, tx, |pane, tx| used = pane.pane_key_event(event, tx));
    used
}

/// Follows a native drag of staged files over the panes.
fn native_drag_over(panes: El, id: u64) -> El {
    panes
        .on_drop_hover_within(move |s: &mut App, over: bool, tx: &mut Tx| {
            let point = tx.drop_point().filter(|_| over).map(|p| (p.x, p.y));
            if let Some(files) = s.ws.files_for_pane(id) {
                files.native_moved(point);
            }
        })
        .on_drop_move_within(move |s: &mut App, point: rune::PointerEvent, _: &mut Tx| {
            if let Some(files) = s.ws.files_for_pane(id) {
                files.native_moved(Some((point.x, point.y)));
            }
        })
        .on_hover_change(move |s: &mut App, over: bool, _: &mut Tx| {
            // The window hears the pointer only once a native drag is over.
            // Its end is reported to the dragged row, which may have gone.
            if over && let Some(files) = s.ws.files_for_pane(id) {
                files.end_native_drag();
            }
        })
}

/// The Files view of a connection: both panes with the split between them,
/// then the transfer strip.
pub fn view(
    files: &Files,
    server: &str,
    layout: &FileLayout,
    picker: &Picker,
    still: bool,
    t: &Theme,
) -> El {
    let ratio = layout.settings.effective_ratio(files.width);
    let remote = files.remote.id;
    let left = files.left();
    let split_active = layout
        .drag
        .as_ref()
        .is_some_and(|drag| drag.target == Target::Split);
    let panes = row()
        .key("file-panes")
        .grow(1.)
        .shrink()
        .min_h(0.)
        .w_full()
        .on_layout(move |s: &mut App, rect: [f32; 4]| {
            if let Some(files) = s.ws.files_for_pane(remote) {
                files.width = rect[2];
            }
        })
        .child(
            el().key("file-pane-left")
                .w_frac(ratio)
                .h_full()
                .min_w(0.)
                .border_sides([0., 1., 0., 0.], t.border)
                .child(pane_view(left, layout, Some(picker), still, t)),
        )
        .child(
            el().key("file-pane-right")
                .grow(1.)
                .shrink()
                .h_full()
                .min_w(0.)
                .child(pane_view(&files.remote, layout, None, still, t)),
        )
        .child(
            handle(
                "split-resize".into(),
                Target::Split,
                Some(remote),
                split_active,
                t,
            )
            .absolute(files.width * ratio - 4., 0.),
        );
    let panes = if NATIVE_DRAG {
        native_drag_over(panes, remote).children(files.native_chip(t))
    } else {
        panes
    };
    let _ = server;
    col().key("session-files").w_full().h_full().child(panes)
}

#[cfg(test)]
mod column_tests {
    use super::*;

    #[test]
    fn columns_hide_progressively_without_changing_saved_widths() {
        let widths = ColumnWidths::default();
        for (width, expected) in [
            (200., (false, false, false, false)),
            (250., (true, false, false, false)),
            (400., (true, true, false, false)),
            (500., (true, true, true, false)),
            (600., (true, true, true, true)),
        ] {
            let columns = Columns::for_width(width, widths, true);
            assert_eq!(
                (
                    columns.size,
                    columns.modified,
                    columns.permissions,
                    columns.owner
                ),
                expected,
                "{width}"
            );
            assert_eq!(columns.widths, widths);
            // Local panes never show Owner.
            let local = Columns::for_width(width, widths, false);
            assert_eq!(
                (local.size, local.modified, local.permissions, local.owner),
                (expected.0, expected.1, expected.2, false)
            );
        }
        let wide = ColumnWidths {
            size: 200.,
            modified: 250.,
            permissions: 200.,
            owner: 200.,
        };
        let columns = Columns::for_width(500., wide, true);
        assert!(columns.size);
        assert!(!columns.modified);
        assert!(!columns.permissions);
        assert!(!columns.owner);
        assert_eq!(columns.widths, wide);
        for w in 180..1300 {
            let c = Columns::for_width(w as f32, wide, true);
            assert!(w as f32 - 54. - c.used() >= 120.);
            assert!(!c.owner || c.permissions, "Owner hides first");
        }
    }
}
