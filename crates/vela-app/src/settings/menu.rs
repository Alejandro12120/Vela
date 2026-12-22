//! The dropdown pickers of the Editor and Terminal pages: a trigger naming the
//! choice and a menu fitted to the page's viewport.

use std::path::{Path, PathBuf};

use rune::{Align, El, Key, Side, Tx, el, text};
use vela_core::settings::TerminalConfigSource;
use vela_terminal::imported::SOURCES;

use super::{VIEWPORT, field};
use crate::{
    App,
    components::{
        button::{self, Variant},
        dropdown, motion,
    },
    icons::{IconName, sized},
    theme::{Theme, type_},
    workspace::Workspace,
};

pub const MENU: &str = "settings/menu";

pub fn item_key(index: usize) -> String {
    format!("{MENU}/{index}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Editor,
    ExternalTerminal,
    TerminalConfig,
}

impl Picker {
    fn label(self) -> &'static str {
        match self {
            Self::Editor => "Editor",
            Self::ExternalTerminal => "External Terminal",
            Self::TerminalConfig => "Configuration Source",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Editor => "settings/editor-picker",
            Self::ExternalTerminal => "settings/external-terminal-picker",
            Self::TerminalConfig => "settings/terminal-config-picker",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Editor(Option<PathBuf>),
    OtherEditor,
    External(Option<&'static str>),
    Config(TerminalConfigSource),
}

pub struct Menu {
    pub picker: Picker,
    pub entries: Vec<(&'static str, Value)>,
}

impl Workspace {
    fn picker_entries(&self, picker: Picker) -> Vec<(&'static str, Value)> {
        match picker {
            Picker::Editor => {
                let mut entries = vec![("System Default", Value::Editor(None))];
                entries.extend(
                    self.settings_page
                        .editors
                        .iter()
                        .flatten()
                        .map(|(name, path)| (*name, Value::Editor(Some(path.clone())))),
                );
                if cfg!(target_os = "macos") {
                    entries.push(("Other Application…", Value::OtherEditor));
                }
                entries
            }
            Picker::ExternalTerminal => {
                let mut entries = vec![("Automatic", Value::External(None))];
                entries.extend(
                    self.terminals_shared
                        .external
                        .installed
                        .iter()
                        .map(|terminal| {
                            (
                                terminal.preset.name,
                                Value::External(Some(terminal.preset.id)),
                            )
                        }),
                );
                entries
            }
            Picker::TerminalConfig => SOURCES
                .iter()
                .map(|&(source, label)| (label, Value::Config(source)))
                .collect(),
        }
    }

    fn picker_selection(&self, picker: Picker) -> Value {
        match picker {
            Picker::Editor => Value::Editor(self.settings.editor.clone()),
            Picker::ExternalTerminal => {
                let preferred = self.settings.external_terminal.as_deref();
                let id = self
                    .terminals_shared
                    .external
                    .selected()
                    .map(|terminal| terminal.preset.id);
                Value::External(id.filter(|id| Some(*id) == preferred))
            }
            Picker::TerminalConfig => Value::Config(self.settings.terminal_config),
        }
    }

    /// The trigger: opens the menu on the current choice, or closes it.
    pub fn open_settings_menu(&mut self, picker: Picker, tx: &mut Tx) {
        let page = &mut self.settings_page;
        if picker == Picker::Editor && page.editors.is_none() {
            page.editor_menu_pending = !page.editor_menu_pending;
            return;
        }
        page.editor_menu_pending = false;
        if page.menu.as_ref().is_some_and(|menu| menu.picker == picker) {
            self.close_settings_menu(tx);
            return;
        }
        let entries = self.picker_entries(picker);
        let selected = self.picker_selection(picker);
        let focus = entries
            .iter()
            .position(|(_, value)| *value == selected)
            .unwrap_or(0);
        self.settings_page.menu = Some(Menu { picker, entries });
        tx.focus_when_shown(item_key(focus), true);
    }

    /// The terminals installed here were found: an open menu lists them.
    pub fn refresh_terminal_menu(&mut self) {
        let entries = self.picker_entries(Picker::ExternalTerminal);
        if let Some(menu) = &mut self.settings_page.menu
            && menu.picker == Picker::ExternalTerminal
        {
            menu.entries = entries;
        }
    }

    pub fn close_settings_menu(&mut self, tx: &mut Tx) {
        if let Some(menu) = self.settings_page.menu.take() {
            tx.focus(menu.picker.key(), true);
        }
    }

    pub fn apply_picker_value(&mut self, value: Value, tx: &mut Tx) {
        self.close_settings_menu(tx);
        let mut next = self.settings.clone();
        match value {
            Value::Editor(editor) => next.editor = editor,
            Value::External(id) => next.external_terminal = id.map(str::to_owned),
            Value::Config(source) => next.terminal_config = source,
            Value::OtherEditor => {
                #[cfg(target_os = "macos")]
                self.choose_editor(tx);
                return;
            }
        }
        if next != self.settings {
            self.save_settings(next);
        }
    }

    /// The menu's keys: arrows wrap, Home and End jump, Tab closes.
    fn settings_menu_key(&mut self, index: usize, key: &Key, tx: &mut Tx) -> bool {
        let Some(menu) = &self.settings_page.menu else {
            return false;
        };
        let len = menu.entries.len();
        let next = match key {
            Key::Down => (index + 1) % len,
            Key::Up => (index + len - 1) % len,
            Key::Home => 0,
            Key::End => len - 1,
            Key::Tab | Key::Escape => {
                self.close_settings_menu(tx);
                return true;
            }
            _ => return false,
        };
        tx.focus(item_key(next), true);
        true
    }
}

/// The control that names the current choice and opens its menu.
pub fn trigger(ws: &Workspace, picker: Picker, t: &Theme) -> El {
    if picker == Picker::Editor && !crate::dev::editor_picker() {
        return text(if cfg!(windows) {
            "Default application"
        } else {
            "Default application (xdg-open)"
        })
        .font(type_::BODY)
        .color(t.secondary_text);
    }
    let label = match ws.picker_selection(picker) {
        Value::Editor(path) => path.as_deref().and_then(Path::file_stem).map_or_else(
            || "System Default".into(),
            |name| name.to_string_lossy().into_owned(),
        ),
        Value::External(Some(_)) => ws
            .terminals_shared
            .external
            .selected()
            .map_or("Automatic", |terminal| terminal.preset.name)
            .into(),
        Value::Config(source) => SOURCES
            .iter()
            .find(|(id, _)| *id == source)
            .map_or("Automatic", |(_, label)| label)
            .into(),
        _ => "Automatic".to_owned(),
    };
    let open = ws
        .settings_page
        .menu
        .as_ref()
        .is_some_and(|menu| menu.picker == picker);
    button::shell(
        picker.key(),
        if open {
            Variant::Selected
        } else {
            Variant::Secondary
        },
        t,
    )
    .label(format!("{}: {label}", picker.label()))
    .h(28.)
    .min_w(190.)
    .px(10.)
    .gap(10.)
    .justify_between()
    .child(text(label).font(type_::BODY).color(t.text).a11y_hidden())
    .child(sized(IconName::ChevronsUpDown, 14.).color(t.secondary_text))
    .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_settings_menu(picker, tx))
    .on_key(move |s: &mut App, event, tx: &mut Tx| {
        let down = matches!(event.key, Key::Down);
        if down {
            s.ws.open_settings_menu(picker, tx);
        }
        down
    })
}

/// The open menu, above the whole modal so the page doesn't clip it.
pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let menu = ws.settings_page.menu.as_ref()?;
    let checked = ws.picker_selection(menu.picker);
    let mut panel = dropdown::panel(MENU, t)
        .role("menu")
        .label(menu.picker.label())
        .scroll(rune::ScrollSpec::default())
        .anchored_fit(menu.picker.key(), Side::Bottom, Align::Start, dropdown::GAP)
        .anchored_in(VIEWPORT)
        .anchored_margin(0.)
        .modal_tx(true, |s: &mut App, tx: &mut Tx| {
            s.ws.close_settings_menu(tx)
        });
    for (index, (label, value)) in menu.entries.iter().enumerate() {
        if *value == Value::OtherEditor {
            panel = panel.child(
                el().key(format!("{MENU}/separator"))
                    .w_full()
                    .h(9.)
                    .py(4.)
                    .child(el().w_full().h(1.).fill(t.border)),
            );
        }
        let choice = value.clone();
        panel = panel.child(
            dropdown::item(item_key(index), label, *value == checked, t)
                .on_press(move |s: &mut App, tx: &mut Tx| {
                    s.ws.apply_picker_value(choice.clone(), tx)
                })
                .on_key(move |s: &mut App, event, tx: &mut Tx| {
                    s.ws.settings_menu_key(index, &event.key, tx)
                }),
        );
    }
    Some(motion::rise(panel, -4., motion::FAST, -4., motion::FAST))
}

/// The page's error line, shared by Editor and Terminal.
pub fn error(ws: &Workspace, t: &Theme) -> Option<El> {
    ws.settings_page
        .error
        .as_deref()
        .map(|error| field::error(error, t).key("settings/page-error"))
}
