//! Settings: an animated modal over the workspace with a searchable nav column
//! and one page per section. The state lives in [`SettingsPage`]; changes apply
//! at once and settings.toml is written off the UI thread, one save at a time.

pub mod color_picker;
pub mod field;
pub mod glass;
pub mod interface;
pub mod menu;
pub mod nav;
pub mod pages;
pub mod statistics;
pub mod theme_editor;
pub mod theme_tokens;

use std::{
    io,
    path::{Path, PathBuf},
};

use rune::{El, Key, TextEdit, Transition, Tx, col, el, row, text};
use vela_core::{
    agent::AgentError,
    appearance::{
        Scheme, ThemeDef, delete_user_theme, import_theme, load_user_themes, save_user_theme,
        unused_theme_id,
    },
    path::abbreviate_path,
    settings::{Settings, TerminalConfigSource},
    usage::Snapshot,
};

use crate::{
    App,
    components::{button::ghost_icon_button, modal, motion},
    dev,
    icons::IconName,
    theme::{Theme, Variant, type_},
    worker::block_on,
    workspace::{self, Dialog, Workspace},
};
use menu::{Menu, Picker};
use nav::{Layout, Section};
use theme_editor::ThemeEditor;

pub const KEY: &str = "settings";
pub const PANEL: &str = "settings/panel";
pub const SCROLL: &str = "settings/scroll";
/// Between the page's scroll bar and the modal's edges.
const BAR_INSET: f32 = 4.;
pub const VIEWPORT: &str = "settings/viewport";
pub const CLOSE: &str = "settings/close";
pub const AGENT_INPUT: &str = "settings/agent-socket";

const EDITORS: [(&str, &str); 7] = [
    ("Visual Studio Code", "Visual Studio Code.app"),
    ("Cursor", "Cursor.app"),
    ("Zed", "Zed.app"),
    ("Sublime Text", "Sublime Text.app"),
    ("BBEdit", "BBEdit.app"),
    ("Nova", "Nova.app"),
    ("TextEdit", "TextEdit.app"),
];

/// Installed editor bundles, in menu order. Only paths that exist are
/// returned.
pub fn installed_editors(roots: &[PathBuf]) -> Vec<(&'static str, PathBuf)> {
    EDITORS
        .iter()
        .filter_map(|(name, bundle)| {
            roots
                .iter()
                .map(|root| root.join(bundle))
                .find(|path| path.is_dir())
                .map(|path| (*name, path))
        })
        .collect()
}

type AgentProbe = Result<usize, AgentError>;

/// Files, bytes and whether the cache folder exists.
type EditCopies = (usize, u64, bool);

/// What to do once a change to the theme files has landed.
pub enum ThemeChange {
    /// A copy to open in the editor.
    Duplicated(String),
    Removed(String),
    Imported,
    /// The editor's draft, saved under this id.
    Saved(String),
}

type UserThemes = (Vec<ThemeDef>, Vec<String>);

/// Background results for this page.
pub enum Event {
    Saved(Box<Settings>, io::Result<()>),
    Themes(io::Result<(ThemeChange, UserThemes)>),
    AgentKind {
        generation: u64,
        bitwarden: bool,
        tooltip: String,
    },
    AgentProbed(u64, AgentProbe),
    EditCopies(EditCopies),
    Editors(u64, Vec<(&'static str, PathBuf)>),
    /// The installed family behind the configured terminal font.
    Family {
        requested: String,
        resolved: String,
    },
    Sample(u64, io::Result<Snapshot>),
    Exported(Result<(), String>),
    Error(String),
}

#[derive(Default)]
pub struct SettingsPage {
    pub open: bool,
    pub section: Section,
    /// Counts page switches since Settings opened; the first page of an
    /// opening does not animate on its own.
    switches: u64,
    generation: u64,
    pub search: TextEdit,
    /// The search as last followed, to tell a longer one from a shorter one.
    searched: String,
    /// The text field with the focus, which draws the accent border.
    pub focused: Option<String>,
    /// The page's scroll offset, overflow and viewport height.
    scroll: [f32; 3],
    /// A change to settings.toml or the themes is being written.
    pub busy: bool,
    /// Settings changed while `busy` or during a slider drag: save once more.
    save_again: bool,
    pub error: Option<String>,
    pub theme_error: Option<String>,
    pub editor: Option<ThemeEditor>,
    pub glass_drag: Option<glass::Zone>,
    pub agent_probe: Option<AgentProbe>,
    agent_generation: u64,
    pub bitwarden: bool,
    /// What "Use Bitwarden Socket" switches to.
    pub bitwarden_tooltip: Option<String>,
    /// The socket editor, while open.
    pub agent_input: Option<TextEdit>,
    pub menu: Option<Menu>,
    pub edit_copies: Option<EditCopies>,
    pub editors: Option<Vec<(&'static str, PathBuf)>>,
    /// The editor menu was asked for before the scan finished.
    editor_menu_pending: bool,
    family: Option<(String, String)>,
    /// Counts samplers started, so a stopped one's last reading is ignored.
    samplers: u64,
    /// Live sampling while Statistics is on screen; `None` costs nothing.
    pub statistics: Option<statistics::Statistics>,
}

impl SettingsPage {
    fn clear_search(&mut self) {
        self.search = TextEdit::default();
        self.searched.clear();
    }
}

fn bitwarden_tooltip(socket: Option<&Path>) -> String {
    match socket {
        Some(path) => format!("Switches to {}", abbreviate_path(path, 52)),
        None => "No Bitwarden socket found".into(),
    }
}

/// Files and bytes under the edit cache, without its own bookkeeping.
fn measure_copies(root: &Path) -> EditCopies {
    fn walk(dir: &Path, count: &mut usize, bytes: &mut u64) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let name = entry.file_name();
            if metadata.is_dir() {
                walk(&entry.path(), count, bytes);
            } else if metadata.is_file() && name != "edits.toml" && name != ".lock" {
                *count += 1;
                *bytes += metadata.len();
            }
        }
    }
    let (mut count, mut bytes) = (0, 0);
    let exists = root.is_dir();
    if exists {
        walk(root, &mut count, &mut bytes);
    }
    (count, bytes, exists)
}

pub fn names_match(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Workspace {
    fn spawn_settings(&self, name: &str, job: impl FnOnce() -> Event + Send + 'static) {
        self.inbox
            .spawn(name, move || workspace::Event::Settings(job()));
    }

    /// Cmd/Ctrl+, and the sidebar's gear: opens Settings, or closes it.
    pub fn open_settings(&mut self, tx: &mut Tx) {
        if self.dir.is_none() || self.dialog.is_some() || self.mcp.is_open() || self.quitting {
            return;
        }
        if self.settings_page.open {
            self.close_settings(tx);
            return;
        }
        self.row_menu = None;
        self.edits_popover = false;
        let page = &mut self.settings_page;
        page.open = true;
        page.switches = 0;
        page.generation += 1;
        page.scroll = [0.; 3];
        // The panel itself, so no field looks active until it is used.
        tx.focus_when_shown(PANEL, false);
        self.probe_agent();
        self.scan_edit_copies();
        self.scan_editors();
        self.resolve_terminal_family();
        self.scan_mcp_harnesses();
        self.load_mcp();
        self.sync_statistics();
    }

    pub fn close_settings(&mut self, tx: &mut Tx) {
        self.finish_glass_drag();
        self.close_theme_editor(tx);
        let page = &mut self.settings_page;
        page.open = false;
        page.menu = None;
        self.mcp.select = None;
        let page = &mut self.settings_page;
        page.editor_menu_pending = false;
        page.agent_input = None;
        page.focused = None;
        page.clear_search();
        self.sync_statistics();
    }

    pub fn select_settings_section(&mut self, section: Section, tx: &mut Tx) {
        let page = &mut self.settings_page;
        if page.section == section {
            return;
        }
        page.section = section;
        page.switches += 1;
        page.editor_menu_pending = false;
        // The menu belongs to the page that just went away.
        page.menu = None;
        self.mcp.select = None;
        page.scroll = [0.; 3];
        tx.scroll_to_instant(SCROLL, 0., 0.);
        self.sync_statistics();
    }

    /// The search changed: opens its first match. Taking text away, up to an
    /// empty search, leaves the page as it is, since that page still matches.
    pub fn follow_settings_search(&mut self, tx: &mut Tx) {
        let page = &mut self.settings_page;
        let query = page.search.text.trim().to_lowercase();
        let shorter = page.searched.contains(&query);
        page.searched.clone_from(&query);
        if !shorter && let Some(first) = nav::first_match(&query) {
            self.select_settings_section(first, tx);
        }
    }

    /// Closes the innermost layer. The dropdown and the colour picker are
    /// modals of their own and answer Escape before this. Escape clears the
    /// search before Settings closes; a click on the backdrop does not.
    pub fn dismiss_settings_layer(&mut self, escape: bool, tx: &mut Tx) {
        if escape && self.close_mcp_denial(tx) {
            return;
        }
        if self.close_theme_editor(tx) {
            return;
        }
        let page = &mut self.settings_page;
        if escape && page.focused.as_deref() == Some(nav::SEARCH) && !page.search.text.is_empty() {
            page.clear_search();
            return;
        }
        self.close_settings(tx);
    }

    pub fn settings_event(&mut self, event: Event, tx: &mut Tx) {
        let page = &mut self.settings_page;
        match event {
            Event::Saved(settings, result) => self.settings_saved(*settings, result),
            Event::Themes(result) => self.themes_changed(result, tx),
            Event::AgentKind {
                generation,
                bitwarden,
                tooltip,
            } if generation == page.agent_generation => {
                page.bitwarden = bitwarden;
                page.bitwarden_tooltip = Some(tooltip);
            }
            Event::AgentProbed(generation, result) if generation == page.agent_generation => {
                page.agent_probe = Some(result);
            }
            Event::AgentKind { .. } | Event::AgentProbed(..) => {}
            Event::EditCopies(copies) => page.edit_copies = Some(copies),
            Event::Editors(generation, editors) if generation == page.generation => {
                page.editors = Some(editors);
                if std::mem::take(&mut page.editor_menu_pending) {
                    self.open_settings_menu(Picker::Editor, tx);
                }
            }
            Event::Editors(..) => {}
            Event::Family {
                requested,
                resolved,
            } => page.family = Some((requested, resolved)),
            Event::Sample(generation, result) => self.record_statistics(generation, result),
            Event::Exported(result) => {
                if let Some(editor) = &mut page.editor {
                    editor.error = result.err();
                }
            }
            Event::Error(error) => page.error = Some(error),
        }
    }

    // ----- Saving -----

    /// Applies `next` and writes settings.toml. A save in flight or a slider
    /// drag keeps the newest settings waiting for its end.
    pub fn save_settings(&mut self, next: Settings) {
        let Some(dir) = self.dir.clone() else { return };
        let external_changed = self.settings.external_terminal != next.external_terminal;
        let config_changed = self.settings.terminal_config != next.terminal_config
            || (external_changed && next.terminal_config == TerminalConfigSource::Auto);
        let colors_changed = self.settings.terminal_colors != next.terminal_colors;
        if external_changed {
            self.terminals_shared.external.preferred = next.external_terminal.clone();
        }
        self.settings = next.clone();
        self.terminals_shared.copy_on_select = next.terminal_copy_on_select;
        if colors_changed {
            self.set_color_source(next.terminal_colors);
        }
        if config_changed {
            self.read_terminal_config();
        }
        let page = &mut self.settings_page;
        if page.busy || page.glass_drag.is_some() {
            page.save_again = true;
            return;
        }
        page.busy = true;
        page.error = None;
        self.spawn_settings("save-settings", move || {
            let result = next.save(&dir);
            Event::Saved(Box::new(next), result)
        });
    }

    fn settings_saved(&mut self, saved: Settings, result: io::Result<()>) {
        self.settings_page.busy = false;
        self.appearance.glass_preview = None;
        match result {
            Ok(()) => {
                if self.settings.appearance == saved.appearance {
                    self.appearance.settings = saved.appearance;
                }
            }
            Err(error) => {
                dev::log(format_args!("Settings: couldn't save: {error}"));
                self.settings_page.error = Some(format!("Couldn't save settings.toml: {error}"));
            }
        }
        self.save_waiting_settings();
    }

    /// Saves what changed while a save, a theme change or a glass drag was
    /// under way. It takes the settings as they are now, so a change made
    /// after the save was put off is kept too.
    fn save_waiting_settings(&mut self) {
        if !self.settings_page.busy && std::mem::take(&mut self.settings_page.save_again) {
            self.save_settings(self.settings.clone());
        }
    }

    // ----- Themes -----

    pub fn set_scheme(&mut self, scheme: Scheme) {
        if self.settings_page.editor.is_some() {
            return;
        }
        let mut next = self.settings.clone();
        next.appearance.scheme = scheme;
        self.save_settings(next);
    }

    /// Uses the theme in one mode, or in both for `None`.
    pub fn activate_theme(&mut self, id: &str, variant: Option<Variant>) {
        let mut next = self.settings.clone();
        if variant != Some(Variant::Dark) {
            next.appearance.light_theme = id.into();
        }
        if variant != Some(Variant::Light) {
            next.appearance.dark_theme = id.into();
        }
        self.save_settings(next);
    }

    /// Changes the theme files off the UI thread and reads them back.
    fn change_themes(
        &mut self,
        operation: impl FnOnce(&Path) -> io::Result<ThemeChange> + Send + 'static,
    ) {
        let Some(dir) = self.dir.clone() else { return };
        let page = &mut self.settings_page;
        if page.busy || page.glass_drag.is_some() {
            return;
        }
        page.busy = true;
        page.theme_error = None;
        self.spawn_settings("themes", move || {
            Event::Themes(operation(&dir).map(|change| (change, load_user_themes(&dir))))
        });
    }

    fn themes_changed(&mut self, result: io::Result<(ThemeChange, UserThemes)>, tx: &mut Tx) {
        self.settings_page.busy = false;
        match result {
            Ok((change, (users, errors))) => {
                self.appearance.replace_users(users, errors);
                match change {
                    ThemeChange::Duplicated(id) => self.open_theme_editor(Some(&id), tx),
                    ThemeChange::Removed(id) => {
                        let mut next = self.settings.clone();
                        for selection in [
                            &mut next.appearance.light_theme,
                            &mut next.appearance.dark_theme,
                        ] {
                            if *selection == id {
                                *selection = "vela".into();
                            }
                        }
                        if next.appearance != self.settings.appearance {
                            self.save_settings(next);
                        }
                    }
                    ThemeChange::Imported => {}
                    ThemeChange::Saved(id) => {
                        self.activate_theme(&id, None);
                        self.close_theme_editor(tx);
                    }
                }
            }
            Err(error) => self.settings_page.theme_error = Some(error.to_string()),
        }
        // Settings saved meanwhile (a pane's columns, the font size) waited.
        self.save_waiting_settings();
    }

    pub fn duplicate_theme(&mut self, id: &str) {
        let themes = &self.appearance.themes;
        let Some(mut copy) = themes.iter().find(|theme| theme.id == id).cloned() else {
            return;
        };
        let base = format!("{} copy", copy.name);
        copy.name = base.clone();
        for suffix in 2.. {
            if !themes
                .iter()
                .any(|theme| names_match(&theme.name, &copy.name))
            {
                break;
            }
            copy.name = format!("{base} {suffix}");
        }
        copy.builtin = false;
        self.change_themes(move |dir| {
            copy.id = unused_theme_id(dir, &copy.name)?;
            save_user_theme(dir, &copy)?;
            Ok(ThemeChange::Duplicated(copy.id))
        });
    }

    pub fn remove_theme(&mut self, id: String, tx: &mut Tx) {
        self.finish_dialog(tx);
        self.change_themes(move |dir| {
            delete_user_theme(dir, &id)?;
            Ok(ThemeChange::Removed(id))
        });
    }

    pub fn save_theme(&mut self, mut draft: ThemeDef, creating: bool) {
        self.change_themes(move |dir| {
            if creating {
                draft.id = unused_theme_id(dir, &draft.name)?;
            }
            save_user_theme(dir, &draft)?;
            Ok(ThemeChange::Saved(draft.id))
        });
    }

    pub fn import_theme(&mut self, path: PathBuf) {
        self.change_themes(move |dir| {
            import_theme(dir, &path)?;
            Ok(ThemeChange::Imported)
        });
    }

    /// Settings → Appearance → Add Theme: imports a theme file.
    pub fn add_theme(&mut self, tx: &mut Tx) {
        if self.settings_page.busy || self.settings_page.editor.is_some() {
            return;
        }
        let options = rune::FileDialogOptions {
            title: "Add Theme".into(),
            confirm_label: Some("Add Theme".into()),
            ..Default::default()
        };
        tx.open_file(options, |s: &mut App, answer, _: &mut Tx| {
            if !s.ws.settings_page.open {
                return;
            }
            match answer {
                Ok(Some(path)) => s.ws.import_theme(path),
                Ok(None) => {}
                Err(_) => {
                    s.ws.settings_page.theme_error = Some("Couldn't open the file picker.".into());
                }
            }
        });
    }

    // ----- SSH agent -----

    /// Asks the agent in use whether it answers and holds keys.
    pub fn probe_agent(&mut self) {
        let path = self.effective_socket().map(Path::to_owned);
        let client = self.client.clone();
        let page = &mut self.settings_page;
        page.agent_generation += 1;
        let generation = page.agent_generation;
        let Some(path) = path else {
            page.agent_probe = Some(Err(AgentError::Unavailable));
            page.bitwarden = false;
            page.bitwarden_tooltip = None;
            return;
        };
        page.agent_probe = None;
        self.inbox.spawn_with("agent-probe", move |inbox| {
            let push = |event| inbox.push(workspace::Event::Settings(event));
            let sockets = vela_core::bitwarden_agent_sockets();
            push(Event::AgentKind {
                generation,
                bitwarden: sockets.contains(&path),
                tooltip: bitwarden_tooltip(sockets.first().map(PathBuf::as_path)),
            });
            let result = match client {
                Some(client) => block_on(client.list_agent_keys(path)).map(|keys| keys.len()),
                None => Err(AgentError::Unavailable),
            };
            push(Event::AgentProbed(generation, result));
        });
    }

    pub fn edit_agent_socket(&mut self, tx: &mut Tx) {
        let current = self
            .effective_socket()
            .map_or_else(String::new, |path| path.to_string_lossy().into_owned());
        self.settings_page.agent_input = Some(TextEdit::new(current.as_str()));
        tx.focus_when_shown(AGENT_INPUT, false);
    }

    pub fn commit_agent_socket(&mut self) {
        let Some(input) = self.settings_page.agent_input.take() else {
            return;
        };
        let value = input.text.trim();
        let mut next = self.settings.clone();
        next.agent_socket = (!value.is_empty()).then(|| PathBuf::from(value));
        self.save_settings(next);
        self.probe_agent();
    }

    pub fn use_bitwarden_socket(&mut self) {
        let mut next = self.settings.clone();
        next.agent_socket = None;
        self.save_settings(next);
        self.probe_agent();
    }

    // ----- Editor and terminal -----

    pub fn scan_edit_copies(&self) {
        if !self.settings_page.open {
            return;
        }
        let root = dev::edit_root();
        self.spawn_settings("edit-copies", move || {
            Event::EditCopies(root.map_or((0, 0, false), |root| measure_copies(&root)))
        });
    }

    fn scan_editors(&mut self) {
        self.settings_page.editors = None;
        let generation = self.settings_page.generation;
        let roots = dev::editor_roots();
        self.spawn_settings("editors", move || {
            Event::Editors(generation, installed_editors(&roots))
        });
    }

    /// Shows a file or folder in the file manager; `failure` starts the
    /// message when that fails.
    pub fn reveal_from_settings(&self, path: PathBuf, failure: &'static str) {
        self.inbox
            .spawn("reveal", move || match crate::files::edits::reveal(&path) {
                Ok(()) => workspace::Event::Tick,
                Err(error) => {
                    workspace::Event::Settings(Event::Error(format!("{failure}: {error}")))
                }
            });
    }

    #[cfg(target_os = "macos")]
    pub fn choose_editor(&mut self, tx: &mut Tx) {
        let options = rune::FileDialogOptions {
            title: "Choose Application".into(),
            directory: Some("/Applications".into()),
            confirm_label: Some("Choose Application".into()),
            ..Default::default()
        };
        tx.open_file(options, |s: &mut App, answer, _: &mut Tx| {
            if !s.ws.settings_page.open {
                return;
            }
            match answer {
                Ok(Some(path)) if is_application(&path) => {
                    let mut next = s.ws.settings.clone();
                    next.editor = Some(path);
                    s.ws.save_settings(next);
                }
                Ok(Some(_)) => {
                    s.ws.settings_page.error = Some("Choose an application (.app).".into());
                }
                Ok(None) => {}
                Err(_) => {
                    s.ws.settings_page.error = Some("Couldn't open the application picker.".into());
                }
            }
        });
    }

    /// Finds the installed family behind the configured terminal font. The
    /// font list is slow to read the first time, so a thread does it.
    pub fn resolve_terminal_family(&self) {
        let config = self.terminals_shared.imported.clone();
        if !self.settings_page.open
            || self
                .settings_page
                .family
                .as_ref()
                .is_some_and(|(requested, _)| *requested == config.family)
        {
            return;
        }
        let config = (*config).clone();
        self.spawn_settings("font-names", move || Event::Family {
            resolved: config
                .resolved_family(crate::terminal::font_names())
                .to_owned(),
            requested: config.family,
        });
    }

    /// The family the terminal draws with, or the configured one until the
    /// installed fonts have been read.
    pub fn terminal_family(&self) -> &str {
        let requested = &self.terminals_shared.imported.family;
        match &self.settings_page.family {
            Some((known, resolved)) if known == requested => resolved,
            _ => requested,
        }
    }

    // ----- Development -----

    /// `VELA_DEV_SETTINGS` and the hooks that open part of Settings.
    pub fn dev_open_settings(&mut self, tx: &mut Tx) {
        let request = dev::settings_page();
        let request = request.as_deref();
        if request.is_some()
            || dev::edit_view().as_deref() == Some("settings")
            || dev::agent_edit()
            || dev::editor_menu()
        {
            self.open_settings(tx);
        }
        if let Some(section) = request.and_then(Section::from_dev) {
            self.settings_page.section = section;
        }
        if let Some(request) = request {
            self.dev_theme_editor(request, tx);
        }
        if request == Some("focus-moon") {
            tx.focus_when_shown(pages::orb_key("vela", Variant::Dark), true);
        }
        if let Some(query) = dev::settings_search() {
            self.settings_page.search = TextEdit::new(query.as_str());
            self.follow_settings_search(tx);
        }
        if dev::agent_edit() {
            self.settings_page.section = Section::Agent;
            self.edit_agent_socket(tx);
        }
        let picker = match request {
            _ if dev::editor_menu() => {
                self.settings_page.section = Section::Editor;
                Some(Picker::Editor)
            }
            Some("terminal-menu") => Some(Picker::ExternalTerminal),
            Some("terminal-config-menu") => Some(Picker::TerminalConfig),
            _ => None,
        };
        if let Some(picker) = picker {
            self.open_settings_menu(picker, tx);
        }
        self.sync_statistics();
        if dev::empty_confirm() && self.dialog.is_none() {
            self.open_dialog(Dialog::EmptyEdits, tx);
        }
        if let Some(id) = request.and_then(|request| request.strip_prefix("delete:"))
            && self
                .appearance
                .themes
                .iter()
                .any(|theme| theme.id == id && !theme.builtin)
        {
            self.open_dialog(Dialog::DeleteTheme(id.into()), tx);
        }
    }
}

#[cfg(target_os = "macos")]
fn is_application(path: &Path) -> bool {
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        && path.join("Contents/Info.plist").is_file()
}

/// Tracks the focus of a Settings text field for its accent border.
pub fn focused_field(el: El, key: impl Into<String>) -> El {
    let key = key.into();
    el.on_focus_change(move |s: &mut App, focused, _: &mut Tx| {
        let current = &mut s.ws.settings_page.focused;
        if focused {
            *current = Some(key.clone());
        } else if current.as_ref() == Some(&key) {
            *current = None;
        }
    })
}

// ----- View -----

/// The backdrop, the modal and the dropdown or colour picker above it.
pub fn view(ws: &Workspace, t: &Theme) -> Vec<El> {
    let page = &ws.settings_page;
    if !page.open {
        return Vec::new();
    }
    let window = ws.environment.get();
    let layout = Layout::new(window.width, window.height);
    let backdrop = el()
        .key("settings/backdrop")
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .fill(t.overlay);
    let backdrop = motion::dim(modal::over_titlebar(backdrop, t), t.still);
    let panel = row()
        .key(PANEL)
        .role("dialog")
        .label("Settings")
        .focusable(true)
        .tab_index(-1)
        .autofocus()
        .no_focus_ring()
        .on_escape(|s: &mut App, tx: &mut Tx| s.ws.dismiss_settings_layer(true, tx))
        .modal_tx(true, |s: &mut App, tx: &mut Tx| {
            s.ws.dismiss_settings_layer(false, tx)
        })
        .w(layout.panel_width)
        .h(layout.panel_height)
        .radius(nav::PANEL_RADIUS)
        .border(1., t.border)
        .border_layout()
        .fill(t.raised)
        .shadow(8., 32., t.overlay)
        .child(nav::view(ws, layout, t))
        .child(content(ws, layout, t))
        .children(theme_editor::view(ws, layout.panel_width, t));
    let layer = col()
        .key(KEY)
        .absolute(0., 0.)
        .w_full()
        .h_full()
        .center()
        .child(panel);
    let mut layers = vec![
        backdrop,
        motion::rise(layer, 12., motion::BASE, 6., motion::FAST, t.still),
    ];
    layers.extend(menu::view(ws, t));
    layers.extend(color_picker::view(ws, t));
    layers
}

fn content(ws: &Workspace, layout: Layout, t: &Theme) -> El {
    let page = &ws.settings_page;
    let title = page.section.title();
    let header = row()
        .w_full()
        .h(48.)
        .px(20.)
        .items_center()
        .justify_between()
        .border_sides([0., 0., 1., 0.], t.border)
        .child(
            row()
                .items_center()
                .gap(6.)
                .shrink()
                .min_w(0.)
                .child(text("Settings").font(type_::BODY).color(t.secondary_text))
                .child(text("/").font(type_::BODY).color(t.secondary_text))
                .child(
                    text(title)
                        .font(type_::BODY_MEDIUM)
                        .color(t.text)
                        .shrink()
                        .truncate(),
                ),
        )
        .child(
            ghost_icon_button(CLOSE, "Close Settings", IconName::Close, t)
                .help("Close Settings")
                .on_press(|s: &mut App, tx: &mut Tx| s.ws.close_settings(tx)),
        );
    let body = match page.section {
        Section::Appearance => pages::appearance(ws, layout.columns, t),
        Section::Interface => interface::view(ws, t),
        Section::Agent => pages::agent(ws, t),
        Section::Editor => pages::editor(ws, t),
        Section::Terminal => pages::terminal(ws, t),
        Section::Updates => pages::updates(ws, t),
        Section::Mcp => crate::mcp::settings::page(ws, t),
        Section::Statistics => statistics::view(ws, t),
    }
    .key(format!("settings/page/{}", page.switches));
    let body = if page.switches > 0 {
        motion::enter(body, 4., motion::FAST, t.still)
    } else {
        body
    };
    let scroller = col()
        .key(SCROLL)
        .child_exit(Transition::none())
        .role("tabpanel")
        .label(title)
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .items_center()
        .scroll(rune::ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut App, pos: rune::ScrollPos, _: &mut Tx| {
            s.ws.settings_page.scroll = [pos.offset[1], pos.max[1], pos.viewport[1]];
        })
        .child(body);
    col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .h_full()
        .child(header)
        .child(
            col()
                .key(VIEWPORT)
                .w_full()
                .grow(1.)
                .shrink()
                .min_h(0.)
                .child(scroller)
                .child(
                    // Clear of the modal's rounded corner.
                    el().pin(None, Some(BAR_INSET), Some(BAR_INSET), Some(BAR_INSET))
                        .w(4.)
                        .inert()
                        .children(modal::scroll_bar(
                            [
                                page.scroll[0],
                                page.scroll[1],
                                page.scroll[2] - 2. * BAR_INSET,
                            ],
                            t,
                        )),
                ),
        )
}

/// Where an arrow key goes in a grid of `len` items in `columns`.
pub fn arrow_target(index: usize, columns: usize, len: usize, key: &Key) -> Option<usize> {
    let next = match key {
        Key::Left if !index.is_multiple_of(columns) || columns == 1 => index.checked_sub(1)?,
        Key::Right if !(index + 1).is_multiple_of(columns) || columns == 1 => index + 1,
        Key::Up => index.checked_sub(columns)?,
        Key::Down => index + columns,
        _ => return None,
    };
    (next < len).then_some(next)
}

#[cfg(test)]
mod tests;
