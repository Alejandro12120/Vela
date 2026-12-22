//! The theme editor: a panel pinned inside the Settings modal that previews its
//! draft on the whole app until it is saved or closed.

use std::{collections::HashMap, ffi::OsStr, path::Path};

use rune::{El, Key, TextEdit, Transition, Tx, col, el, row, text};
use vela_core::appearance::{
    Colors, TerminalColors, ThemeDef, VELA_LIGHT, contrast, export_theme, hex, new_theme_id,
    parse_hex,
};
use vela_terminal::colors::Palette;

use super::{
    Event, PANEL,
    color_picker::{self, ColorPicker},
    focused_field, names_match,
    theme_tokens::{BASIC, TOKENS, Token},
};
use crate::{
    App,
    components::{
        button::{Variant as Button, button, icon_button, icon_text_button, small_button},
        switch::switch,
        text_input::{self, Edits as _},
    },
    icons::{IconName, sized},
    theme::{Appearance, Theme, Variant, color, type_},
    workspace::Workspace,
};

pub const EDITOR: &str = "settings/editor";
pub const CLOSE: &str = "settings/editor/close";
pub const NAME: &str = "settings/editor/name";
pub const FILTER: &str = "settings/editor/filter";
pub const ADVANCED: &str = "settings/editor/advanced";
pub const SCROLL: &str = "settings/editor/scroll";
pub const EXPORT: &str = "settings/editor/export";
pub const CANCEL: &str = "settings/editor/cancel";
pub const SAVE: &str = "settings/editor/save";
const TERMINAL_GROUP: &str = "settings/editor/terminal-group";
pub const CLEAR_TERMINAL: &str = "settings/editor/clear-terminal";
pub const IMPORT_TERMINAL: &str = "settings/editor/import-terminal";

const WIDTH: f32 = 420.;
/// Space around the editor inside the Settings panel.
const INSET: f32 = 12.;

pub fn swatch_key(token: Token) -> String {
    format!("{EDITOR}/{}/swatch", token.key())
}

pub fn hex_key(token: Token) -> String {
    format!("{EDITOR}/{}/hex", token.key())
}

pub fn variant_key(variant: Variant) -> &'static str {
    match variant {
        Variant::Light => "settings/editor/light",
        Variant::Dark => "settings/editor/dark",
    }
}

pub struct ThemeEditor {
    pub draft: ThemeDef,
    creating: bool,
    pub variant: Variant,
    pub name: TextEdit,
    filter: TextEdit,
    advanced: bool,
    /// What each hex field shows; it may hold text that is not a colour yet.
    pub fields: HashMap<Token, TextEdit>,
    /// What had the focus before the editor opened.
    return_focus: Option<String>,
    pub picker: Option<ColorPicker>,
    pub error: Option<String>,
}

impl ThemeEditor {
    pub fn colors(&self) -> &Colors {
        self.variant.colors(&self.draft)
    }

    pub fn colors_mut(&mut self) -> &mut Colors {
        match self.variant {
            Variant::Light => &mut self.draft.light,
            Variant::Dark => &mut self.draft.dark,
        }
    }

    fn title(&self) -> &'static str {
        if self.creating {
            "Create Theme"
        } else {
            "Edit Theme"
        }
    }

    pub fn name_error(&self, appearance: &Appearance) -> Option<&'static str> {
        let name = self.name.text.trim();
        if name.is_empty() {
            Some("Enter a name.")
        } else if appearance.themes.iter().any(|theme| {
            (self.creating || theme.id != self.draft.id) && names_match(&theme.name, name)
        }) {
            Some("A theme with that name already exists.")
        } else {
            None
        }
    }

    fn editable_theme(&self, appearance: &Appearance) -> Option<ThemeDef> {
        if self.name_error(appearance).is_some() {
            return None;
        }
        let mut theme = self.draft.clone();
        theme.name = self.name.text.trim().into();
        Some(theme)
    }

    fn sync_fields(&mut self, tokens: &[Token]) {
        for &token in tokens {
            let value = current_hex(token, self.colors());
            let field = self.fields.entry(token).or_default();
            if field.text != value {
                *field = TextEdit::new(value.as_str());
            }
        }
    }
}

pub fn valid_hex(token: Token, value: &str) -> bool {
    parse_hex(value).is_some() || (token.terminal() && value.is_empty())
}

pub fn current_hex(token: Token, colors: &Colors) -> String {
    token.get(colors).map(hex).unwrap_or_default()
}

/// The colour a token without a value of its own draws with.
pub fn fallback_color(token: Token, defaults: &TerminalColors) -> u32 {
    let mut colors = VELA_LIGHT;
    colors.terminal = *defaults;
    token.get(&colors).unwrap_or_else(|| match token {
        Token::Cursor | Token::SelectionText => defaults.foreground.unwrap_or(0xffffffff),
        _ => defaults.background.unwrap_or(0x000000ff),
    })
}

/// Lowercase without accents, so "Selección" finds "seleccion" typed with
/// precomposed vowels or with combining marks.
fn search_key(text: &str) -> String {
    text.chars()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            'ñ' => 'n',
            _ => c,
        })
        .collect()
}

fn contrast_warning(token: Token, colors: &Colors, effective: &TerminalColors) -> Option<String> {
    let ratio = match token {
        Token::Text | Token::SecondaryText => {
            let ink = token.get(colors)?;
            [colors.background, colors.sidebar, colors.panel]
                .into_iter()
                .map(|surface| contrast(ink, surface))
                .fold(f32::INFINITY, f32::min)
        }
        Token::PrimaryText => contrast(colors.primary_text, colors.primary),
        Token::TerminalText => contrast(
            fallback_color(Token::TerminalText, effective),
            fallback_color(Token::TerminalBackground, effective),
        ),
        _ => return None,
    };
    (ratio < 4.5).then(|| format_ratio(ratio))
}

fn format_ratio(ratio: f32) -> String {
    format!("{ratio:.1}:1")
}

impl Workspace {
    /// The imported terminal palette, or Vela's when there is none.
    pub fn editor_palette(&self) -> Palette {
        let imported = &self.terminals_shared.imported;
        if imported.has_palette() {
            imported.palette
        } else {
            Palette::default()
        }
    }

    /// Opens the editor on a user theme, or on a copy of the themes in use
    /// for `None`.
    pub fn open_theme_editor(&mut self, id: Option<&str>, tx: &mut Tx) {
        let page = &self.settings_page;
        if !page.open || page.busy || page.editor.is_some() {
            return;
        }
        let appearance = &self.appearance;
        let variant = appearance.variant(self.environment.get().dark);
        let draft = match id {
            Some(id) => {
                let Some(theme) = appearance
                    .themes
                    .iter()
                    .find(|theme| theme.id == id && !theme.builtin)
                else {
                    return;
                };
                theme.clone()
            }
            None => ThemeDef {
                id: String::new(),
                name: String::new(),
                light: appearance.selected(Variant::Light).light,
                dark: appearance.selected(Variant::Dark).dark,
                builtin: false,
            },
        };
        let mut editor = ThemeEditor {
            name: TextEdit::new(draft.name.as_str()),
            draft,
            creating: id.is_none(),
            variant,
            filter: TextEdit::default(),
            advanced: false,
            fields: HashMap::new(),
            return_focus: tx.focused().map(str::to_owned),
            picker: None,
            error: None,
        };
        editor.sync_fields(TOKENS);
        self.settings_page.theme_error = None;
        self.settings_page.editor = Some(editor);
        tx.focus_when_shown(NAME, false);
        self.update_preview();
    }

    /// Paints the draft on the whole app, or the saved theme once the editor
    /// is gone.
    pub fn update_preview(&mut self) {
        self.appearance.preview = self
            .settings_page
            .editor
            .as_ref()
            .map(|editor| (editor.draft.clone(), editor.variant));
    }

    pub fn close_theme_editor(&mut self, tx: &mut Tx) -> bool {
        let Some(editor) = self.settings_page.editor.take() else {
            return false;
        };
        tx.return_focus(editor.return_focus.unwrap_or_else(|| PANEL.into()), false);
        self.update_preview();
        true
    }

    pub fn set_editor_variant(&mut self, variant: Variant) {
        let Some(editor) = &mut self.settings_page.editor else {
            return;
        };
        editor.variant = variant;
        editor.picker = None;
        editor.sync_fields(TOKENS);
        self.update_preview();
    }

    /// Takes the text of a hex field (the picker's own with `popup`). Text
    /// that is not a colour keeps the last valid one.
    pub fn edit_hex(&mut self, token: Token, popup: bool) {
        let Some(editor) = &mut self.settings_page.editor else {
            return;
        };
        let picker = editor
            .picker
            .as_ref()
            .filter(|picker| picker.token == token);
        let source = match picker {
            Some(picker) if popup => &picker.hex,
            _ => match editor.fields.get(&token) {
                Some(field) => field,
                None => return,
            },
        };
        let value = parse_hex(&source.text);
        if !valid_hex(token, &source.text) || token.get(editor.colors()) == value {
            return;
        }
        token.set(editor.colors_mut(), value);
        let shown = TextEdit::new(value.map(hex).unwrap_or_default().as_str());
        if let Some(picker) = editor
            .picker
            .as_mut()
            .filter(|picker| picker.token == token)
        {
            picker.update_color(value.unwrap_or(picker.fallback));
            if popup {
                editor.fields.insert(token, shown);
            } else {
                picker.hex = shown;
            }
        }
        self.update_preview();
    }

    /// Copies the imported terminal colours into the draft, or clears the
    /// draft's own.
    fn apply_config_colors(&mut self, copy: bool) {
        let palette = self.editor_palette();
        let found = self.terminals_shared.imported.has_palette();
        let Some(editor) = &mut self.settings_page.editor else {
            return;
        };
        if copy && !found {
            return;
        }
        editor.colors_mut().terminal = if copy {
            palette.as_theme()
        } else {
            TerminalColors::default()
        };
        editor.picker = None;
        editor.sync_fields(TOKENS);
        self.update_preview();
    }

    pub fn save_theme_draft(&mut self) {
        if let Some(editor) = &self.settings_page.editor
            && let Some(draft) = editor.editable_theme(&self.appearance)
        {
            let creating = editor.creating;
            self.save_theme(draft, creating);
        }
    }

    fn export_theme_draft(&mut self, tx: &mut Tx) {
        let Some(editor) = &self.settings_page.editor else {
            return;
        };
        let Some(draft) = editor.editable_theme(&self.appearance) else {
            return;
        };
        let id = if editor.creating {
            new_theme_id(
                &draft.name,
                self.appearance.themes.iter().map(|theme| theme.id.as_str()),
            )
        } else {
            draft.id.clone()
        };
        let options = rune::FileDialogOptions {
            title: "Export Theme".into(),
            directory: self.dir.clone(),
            file_name: Some(format!("{id}.toml")),
            ..Default::default()
        };
        tx.save_file(
            options,
            move |s: &mut App, answer, _: &mut Tx| match answer {
                Ok(Some(path)) => {
                    let draft = draft.clone();
                    s.ws.spawn_settings("export-theme", move || {
                        Event::Exported(
                            export_theme(&draft, &path).map_err(|error| error.to_string()),
                        )
                    });
                }
                Ok(None) => {}
                Err(_) => {
                    if let Some(editor) = &mut s.ws.settings_page.editor {
                        editor.error = Some("Couldn't open the file picker.".into());
                    }
                }
            },
        );
    }

    /// Tab stays inside the editor.
    fn editor_tab(&mut self, backwards: bool, tx: &mut Tx) -> bool {
        let last = if self.draft_is_valid() { SAVE } else { CANCEL };
        let (edge, target) = if backwards {
            (CLOSE, last)
        } else {
            (last, CLOSE)
        };
        let at_edge = tx.focused() == Some(edge);
        if at_edge {
            tx.focus(target, true);
        }
        at_edge
    }

    fn draft_is_valid(&self) -> bool {
        !self.settings_page.busy
            && self
                .settings_page
                .editor
                .as_ref()
                .is_some_and(|editor| editor.name_error(&self.appearance).is_none())
    }

    // ----- Development -----

    /// The `create`, `editor:` and `picker:` requests of `VELA_DEV_SETTINGS`.
    pub fn dev_theme_editor(&mut self, request: &str, tx: &mut Tx) {
        match request.split_once(':') {
            Some(("editor", id)) => self.open_theme_editor(Some(id), tx),
            Some(("picker", key)) => {
                self.open_theme_editor(None, tx);
                let token = TOKENS.iter().copied().find(|token| token.key() == key);
                if let Some(token) = token {
                    if let Some(editor) = &mut self.settings_page.editor {
                        editor.advanced |= !BASIC.contains(&token);
                    }
                    tx.scroll_into_view_in(SCROLL, swatch_key(token));
                    self.open_color_picker(token);
                }
            }
            Some(("create", page)) => {
                self.open_theme_editor(None, tx);
                match page {
                    "terminal" => {
                        if let Some(editor) = &mut self.settings_page.editor {
                            editor.advanced = true;
                        }
                        tx.scroll_key_to(TERMINAL_GROUP, -8.);
                    }
                    "contrast" => {
                        self.set_editor_variant(Variant::Light);
                        if let Some(editor) = &mut self.settings_page.editor {
                            editor
                                .fields
                                .insert(Token::SecondaryText, TextEdit::new("#888888"));
                        }
                        self.edit_hex(Token::SecondaryText, false);
                    }
                    "dark" => self.set_editor_variant(Variant::Dark),
                    _ => {}
                }
            }
            None if request == "create" => self.open_theme_editor(None, tx),
            _ => {}
        }
    }
}

// ----- View -----

pub fn view(ws: &Workspace, panel_width: f32, t: &Theme) -> Option<El> {
    let editor = ws.settings_page.editor.as_ref()?;
    let valid = ws.draft_is_valid();
    let header = row()
        .key("settings/editor/header")
        .w_full()
        .items_center()
        .justify_between()
        .padding(12.)
        .border_sides([0., 0., 1., 0.], t.border)
        .border_layout()
        .child(
            col()
                .items_start()
                .gap(4.)
                .child(
                    text(editor.title())
                        .font(rune::TextStyle::new(14., 500.).lh(type_::LINE))
                        .color(t.text),
                )
                .child(
                    text("Choose a color")
                        .font(type_::META)
                        .color(t.secondary_text),
                ),
        )
        .child(
            icon_button(CLOSE, "Close", IconName::Close, Button::Secondary, t)
                .help("Close")
                .size(26., 26.)
                .px(0.)
                .on_press(|s: &mut App, tx: &mut Tx| {
                    s.ws.close_theme_editor(tx);
                }),
        );
    let error = editor
        .error
        .as_ref()
        .or(ws.settings_page.theme_error.as_ref())
        .map(|error| {
            el().key("settings/editor/error").w_full().px(12.).child(
                text(error.as_str())
                    .font(type_::META)
                    .color(t.danger)
                    .wrap(),
            )
        });
    Some(
        col()
            .key(EDITOR)
            .child_exit(Transition::none())
            .role("dialog")
            .label(editor.title())
            .pin(None, Some(INSET), Some(INSET), Some(INSET))
            .w((panel_width - 2. * INSET).clamp(0., WIDTH))
            .radius(12.)
            .border(1., t.border)
            .border_layout()
            .fill(t.raised)
            .shadow(4., 16., t.overlay)
            // A press on the panel itself must not reach the page below.
            .on_press(|_: &mut App, _: &mut Tx| {})
            .focusable(false)
            .on_key_preview(|s: &mut App, event, tx: &mut Tx| {
                event.key == Key::Tab && s.ws.editor_tab(event.mods.shift, tx)
            })
            .child(header)
            .child(body(ws, editor, t))
            .children(error)
            .child(footer(editor, valid, t)),
    )
}

/// A button that a draft without a valid name dims.
fn gated(button: El, valid: bool) -> El {
    if valid {
        button
    } else {
        button.focusable(false).disabled(true).opacity(0.4)
    }
}

fn footer(editor: &ThemeEditor, valid: bool, t: &Theme) -> El {
    let mut export = gated(button(EXPORT, "Export…", Button::Secondary, t), valid);
    let label = if editor.creating {
        "Create Theme"
    } else {
        "Save"
    };
    let mut save = gated(
        icon_text_button(SAVE, IconName::Palette, label, Button::Primary, None, t),
        valid,
    );
    if valid {
        export = export.on_press(|s: &mut App, tx: &mut Tx| s.ws.export_theme_draft(tx));
        save = save.on_press(|s: &mut App, _: &mut Tx| s.ws.save_theme_draft());
    }
    row()
        .key("settings/editor/footer")
        .w_full()
        .items_center()
        .justify_between()
        .gap(4.)
        .padding(12.)
        .border_sides([1., 0., 0., 0.], t.border)
        .border_layout()
        .child(export)
        .child(
            row()
                .gap(8.)
                .child(button(CANCEL, "Cancel", Button::Secondary, t).on_press(
                    |s: &mut App, tx: &mut Tx| {
                        s.ws.close_theme_editor(tx);
                    },
                ))
                .child(save),
        )
}

fn editor_row(label: &str, control: El, t: &Theme) -> El {
    row()
        .key(format!("settings/editor/row/{label}"))
        .w_full()
        .items_center()
        .gap(8.)
        .child(text(label).font(type_::BODY).color(t.text).w(132.))
        .child(row().grow(1.).shrink().min_w(0.).child(control))
}

fn body(ws: &Workspace, editor: &ThemeEditor, t: &Theme) -> El {
    let focused = ws.settings_page.focused.as_deref();
    let name_error = editor
        .name_error(&ws.appearance)
        .filter(|_| !editor.name.text.is_empty());
    let name = focused_field(
        text_input::field(
            NAME,
            "Name",
            &editor.name,
            "e.g. Aurora",
            false,
            focused == Some(NAME),
            t,
        ),
        NAME,
    )
    .w_full()
    .edits(|s: &mut App| {
        s.ws.settings_page
            .editor
            .as_mut()
            .map(|editor| &mut editor.name)
    });
    let variants =
        row()
            .gap(4.)
            .children([(Variant::Light, "Light"), (Variant::Dark, "Dark")].map(
                |(variant, label)| {
                    let selected = editor.variant == variant;
                    let style = if selected {
                        Button::Selected
                    } else {
                        Button::Secondary
                    };
                    button(variant_key(variant), label, style, t)
                        .h(24.)
                        .checked(selected)
                        .on_press(move |s: &mut App, _: &mut Tx| s.ws.set_editor_variant(variant))
                },
            ));
    let filter = focused_field(
        text_input::compact(text_input::field(
            FILTER,
            "Filter Colors",
            &editor.filter,
            "Filter Colors",
            false,
            focused == Some(FILTER),
            t,
        )),
        FILTER,
    )
    .grow(1.)
    .shrink()
    .min_w(0.)
    .edits(|s: &mut App| {
        s.ws.settings_page
            .editor
            .as_mut()
            .map(|editor| &mut editor.filter)
    });
    let filters = row()
        .key("settings/editor/filters")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.)
        .child(
            row()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .items_center()
                .gap(8.)
                .child(sized(IconName::Search, 14.).color(t.secondary_text))
                .child(filter),
        )
        .child(
            row()
                .items_center()
                .gap(8.)
                .child(text("Advanced").font(type_::BODY).color(t.text))
                .child(
                    switch(ADVANCED, "Advanced", editor.advanced, true, t).on_press(
                        |s: &mut App, _: &mut Tx| {
                            if let Some(editor) = &mut s.ws.settings_page.editor {
                                editor.picker = None;
                                editor.advanced = !editor.advanced;
                            }
                        },
                    ),
                ),
        );
    col()
        .key(SCROLL)
        // The name's error, the filter and Advanced bring and take rows. Each
        // has a key and goes at once, so none fades over the row in its place.
        .child_exit(Transition::none())
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .gap(8.)
        .padding(12.)
        .scroll(rune::ScrollSpec::default())
        .child(editor_row("Name", name, t))
        .children(name_error.map(|message| {
            text(message)
                .key("settings/editor/name-error")
                .font(type_::META)
                .color(t.danger)
        }))
        .child(editor_row("Appearance", variants, t))
        .child(
            el().key("settings/editor/colors")
                .pt(8.)
                .child(text("Colors").font(type_::BODY_MEDIUM).color(t.text)),
        )
        .child(filters)
        .children(color_list(ws, editor, t))
}

fn color_list(ws: &Workspace, editor: &ThemeEditor, t: &Theme) -> Vec<El> {
    let filter = search_key(editor.filter.text.trim());
    let imported = &ws.terminals_shared.imported;
    let file = imported
        .has_palette()
        .then_some(imported.path.as_deref())
        .flatten()
        .and_then(Path::file_name);
    let defaults = ws
        .editor_palette()
        .with_theme(editor.colors().terminal)
        .as_theme();
    let mut group = "";
    let mut list = Vec::new();
    for &token in if editor.advanced { TOKENS } else { BASIC } {
        if !search_key(token.label()).contains(&filter) {
            continue;
        }
        if editor.advanced && token.group() != group {
            group = token.group();
            let key = if token.terminal() {
                TERMINAL_GROUP.to_owned()
            } else {
                format!("settings/editor/group/{group}")
            };
            list.push(
                el().key(key)
                    .pt(16.)
                    .child(text(group).font(type_::META_MEDIUM).color(t.secondary_text)),
            );
            if token.terminal() {
                list.push(terminal_actions(file, t));
            }
        }
        list.push(color_row(ws, editor, token, &defaults, t));
    }
    list
}

fn terminal_actions(file: Option<&OsStr>, t: &Theme) -> El {
    let label = file.map_or_else(
        || "Import Configuration Colors".into(),
        |file| format!("Import from {}", file.to_string_lossy()),
    );
    let mut import = gated(
        small_button(IMPORT_TERMINAL, &label, Button::Secondary, t).px(8.),
        file.is_some(),
    );
    if file.is_some() {
        import = import.on_press(|s: &mut App, _: &mut Tx| s.ws.apply_config_colors(true));
    }
    row()
        .key("settings/editor/terminal-actions")
        .child_exit(Transition::none())
        .w_full()
        .flex_wrap()
        .gap(4.)
        .child(
            small_button(
                CLEAR_TERMINAL,
                "Clear Terminal Color Overrides",
                Button::Secondary,
                t,
            )
            .px(8.)
            .on_press(|s: &mut App, _: &mut Tx| s.ws.apply_config_colors(false)),
        )
        .child(import)
        .children(file.is_none().then(|| {
            text("Imported colors unavailable")
                .key("settings/editor/no-import")
                .font(type_::META)
                .color(t.secondary_text)
        }))
}

/// A compact monospace field for one colour.
pub fn hex_field(key: String, token: Token, edit: &TextEdit, ws: &Workspace, t: &Theme) -> El {
    let focused = ws.settings_page.focused.as_deref() == Some(key.as_str());
    let field = text_input::compact(text_input::field(
        key.clone(),
        token.label(),
        edit,
        if token.terminal() {
            "Default"
        } else {
            "#rrggbb"
        },
        !valid_hex(token, &edit.text),
        focused,
        t,
    ))
    .font(type_::BODY.mono())
    .w(96.);
    focused_field(field, key)
}

fn color_row(
    ws: &Workspace,
    editor: &ThemeEditor,
    token: Token,
    defaults: &TerminalColors,
    t: &Theme,
) -> El {
    let own = token.get(editor.colors());
    let shown = own.unwrap_or_else(|| fallback_color(token, defaults));
    let mut swatch = el()
        .key(swatch_key(token))
        .child_exit(Transition::none())
        .role("button")
        .label(token.label())
        .focusable(true)
        .size(20., 20.)
        .radius(10.)
        .clip_rounded(10.)
        .border(
            1.,
            if own.is_none() {
                t.secondary_text
            } else {
                t.border
            },
        )
        .focus_border(t.accent)
        .no_focus_ring()
        .on_press(move |s: &mut App, _: &mut Tx| s.ws.open_color_picker(token));
    if shown & 255 != 255 {
        swatch = swatch
            .child(color_picker::checkerboard(18., 18., t.secondary_text).key("checkerboard"))
            .child(
                el().key("shade")
                    .absolute(0., 0.)
                    .size(18., 18.)
                    .fill(color(shown)),
            );
    } else {
        swatch = swatch.fill(color(shown));
    }
    let empty = TextEdit::default();
    let field = hex_field(
        hex_key(token),
        token,
        editor.fields.get(&token).unwrap_or(&empty),
        ws,
        t,
    )
    .edits(move |s: &mut App| {
        s.ws.settings_page
            .editor
            .as_mut()
            .and_then(|editor| editor.fields.get_mut(&token))
    })
    .on_input_change(move |s: &mut App, _: &mut Tx| s.ws.edit_hex(token, false));
    let warning = contrast_warning(token, editor.colors(), defaults).map(|warning| {
        row()
            .key("contrast")
            .items_center()
            .gap(4.)
            .child(sized(IconName::Warning, 12.).color(t.warning))
            .child(text(warning).font(type_::META).color(t.warning))
    });
    row()
        .key(format!("{}/row", swatch_key(token)))
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.)
        .child(
            row()
                .child_exit(Transition::none())
                .shrink()
                .min_w(0.)
                .items_center()
                .gap(4.)
                .child(text(token.label()).font(type_::BODY).color(t.text))
                .children(warning),
        )
        .child(row().items_center().gap(8.).child(swatch).child(field))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_contrast_and_normalizes_search() {
        assert_eq!(format_ratio(3.2), "3.2:1");
        assert_eq!(search_key("SELECTION"), "selection");
        assert_eq!(search_key("seleccio\u{301}n"), "seleccion");
        assert_eq!(search_key("Selección"), "seleccion");
    }
}
