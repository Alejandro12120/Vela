//! Settings on Rune's headless runtime.

use std::path::{Path, PathBuf};

use rune::{Key, Mods, Runtime, TextEdit};
use vela_core::{
    agent::AgentError,
    appearance::{Scheme, builtin_themes, load_user_themes, save_user_theme},
    settings::{McpHeader, ServerListStyle, Settings},
    updater::CheckOutcome,
};

use super::{
    AGENT_INPUT, PANEL, SCROLL, bitwarden_tooltip,
    color_picker::{self, Axis},
    glass::{self, Zone},
    installed_editors, interface,
    menu::{self, Picker},
    nav::{self, Section},
    pages::{self, action_key, card_key, orb_key, scheme_key},
    theme_editor::{self, hex_key, swatch_key},
    theme_tokens::Token,
};
use crate::{
    App, dev, dialogs,
    tests::{focus, frames, press as press_with, rect, runtime, server, settle},
    theme::{Appearance, Variant},
    workspace::{Dialog, Event, UpdateState, fake_release},
};

fn press(rt: &mut Runtime<App>, key: Key) {
    press_with(rt, key, Mods::NONE);
}

fn shift_tab(rt: &mut Runtime<App>) {
    let mods = Mods {
        shift: true,
        ..Mods::NONE
    };
    press_with(rt, Key::Tab, mods);
}

#[track_caller]
fn assert_focused(rt: &Runtime<App>, key: &str) {
    assert_eq!(rt.focused_key().as_deref(), Some(key));
}

/// Long enough for every Settings transition to end.
fn rest(rt: &mut Runtime<App>) {
    frames(rt, 40);
}

/// A window with Settings closed that uses the settings saved in `dir`.
fn closed(dir: &Path) -> Runtime<App> {
    dev::TEST_UPDATE_BASE_URL
        .with(|url| *url.borrow_mut() = Some(format!("file://{}", dir.display())));
    let mut rt = runtime(dir, vec![server("a", "Alpha", false)]);
    let (appearance, settings, error) = Appearance::load(Some(dir));
    assert_eq!(error, None);
    rt.state.ws.appearance = appearance;
    rt.state.ws.settings = settings;
    frames(&mut rt, 2);
    rt
}

fn open(dir: &Path) -> Runtime<App> {
    let mut rt = closed(dir);
    press(&mut rt, Key::Command(','));
    rest(&mut rt);
    assert!(rt.state.ws.settings_page.open);
    rt
}

fn open_at(dir: &Path, section: Section) -> Runtime<App> {
    let mut rt = open(dir);
    rt.click(&nav::item_key(section));
    rest(&mut rt);
    assert_eq!(rt.state.ws.settings_page.section, section);
    rt
}

fn saved(rt: &mut Runtime<App>, dir: &Path) -> Settings {
    settle(rt, |app| !app.ws.settings_page.busy);
    assert_eq!(rt.state.ws.settings_page.error, None);
    Settings::load(dir).unwrap()
}

fn search(rt: &mut Runtime<App>, text: &str) {
    rt.update(|s, tx| {
        s.ws.settings_page.search = TextEdit::default();
        tx.focus(nav::SEARCH, false);
    });
    frames(rt, 2);
    press(rt, Key::Text(text.into()));
}

/// The top left corner of the window, outside the panel.
const BACKDROP: (f32, f32) = (6., 6.);

fn click_at(rt: &mut Runtime<App>, at: (f32, f32)) {
    crate::tests::click_at(rt, at);
    rest(rt);
}

// ----- Panel -----

#[test]
fn the_shortcut_opens_and_closes_settings_also_while_it_closes() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    assert!(rt.find(PANEL).is_some());
    press(&mut rt, Key::Command(','));
    press(&mut rt, Key::Command(','));
    assert!(rt.state.ws.settings_page.open);
    rest(&mut rt);
    assert!(rt.find(PANEL).is_some(), "opened again halfway");
    press(&mut rt, Key::Command(','));
    rest(&mut rt);
    assert!(!rt.state.ws.settings_page.open);
    assert!(rt.find(PANEL).is_none());
}

#[test]
fn a_nav_item_switches_the_page_and_the_choice_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    assert!(rt.find(pages::CREATE_THEME).is_some());
    assert!(rt.find(pages::COPY_ON_SELECT).is_none());

    rt.click(&nav::item_key(Section::Terminal));
    rest(&mut rt);
    // Only the selected page is built.
    assert!(rt.find(pages::COPY_ON_SELECT).is_some());
    assert!(rt.find(pages::CREATE_THEME).is_none());

    press(&mut rt, Key::Command(','));
    rest(&mut rt);
    press(&mut rt, Key::Command(','));
    rest(&mut rt);
    assert_eq!(rt.state.ws.settings_page.section, Section::Terminal);
    assert!(rt.find(pages::COPY_ON_SELECT).is_some());
}

#[test]
fn arrows_move_between_the_visible_nav_items() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    focus(&mut rt, &nav::item_key(Section::Appearance));
    for (key, section) in [
        (Key::Down, Section::Interface),
        (Key::Down, Section::Agent),
        (Key::Up, Section::Interface),
        (Key::End, Section::Updates),
        (Key::Down, Section::Updates),
        (Key::Home, Section::Appearance),
    ] {
        press(&mut rt, key);
        assert_eq!(rt.state.ws.settings_page.section, section);
        assert_focused(&rt, &nav::item_key(section));
    }
    // Up from the first item returns to the search field.
    press(&mut rt, Key::Up);
    assert_focused(&rt, nav::SEARCH);
}

#[test]
fn the_search_opens_its_first_match_while_the_field_keeps_the_focus() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    focus(&mut rt, nav::SEARCH);
    let section = |rt: &Runtime<App>| rt.state.ws.settings_page.section;
    let mut opened = Vec::new();
    for letter in "keys".chars() {
        press(&mut rt, Key::Text(letter.into()));
        let first = nav::first_match(&rt.state.ws.settings_page.search.text).unwrap();
        assert_eq!(section(&rt), first);
        assert_focused(&rt, nav::SEARCH);
        opened.push(first);
    }
    assert_ne!(opened.first(), opened.last());
    assert!(rt.find("settings/change-agent").is_some());
    // Neither no match nor taking the text away again moves.
    press(&mut rt, Key::Text("zzz".into()));
    assert!(rt.find("settings/no-match").is_some());
    assert_eq!(section(&rt), Section::Agent);
    while !rt.state.ws.settings_page.search.text.is_empty() {
        press(&mut rt, Key::Backspace);
        assert_eq!(section(&rt), Section::Agent);
    }
    // The same word again is a new search.
    rt.click(&nav::item_key(Section::Editor));
    search(&mut rt, "font");
    assert_eq!(section(&rt), Section::Terminal);
    press(&mut rt, Key::Escape);
    assert_eq!(section(&rt), Section::Terminal);
    rt.click(&nav::item_key(Section::Editor));
    search(&mut rt, "font");
    assert_eq!(section(&rt), Section::Terminal);
}

#[test]
fn enter_in_the_search_selects_the_first_match() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    search(&mut rt, "font");
    // Another page chosen since: Enter goes back to the match.
    rt.update(|s, tx| s.ws.select_settings_section(Section::Editor, tx));
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.ws.settings_page.section, Section::Terminal);
    // Down moves from the search to the first visible nav item.
    search(&mut rt, "update");
    press(&mut rt, Key::Down);
    assert_eq!(rt.state.ws.settings_page.section, Section::Updates);
}

#[test]
fn the_search_filters_the_nav_and_shows_an_empty_state() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    let shown = |rt: &Runtime<App>, section| rt.find(&nav::item_key(section)).is_some();
    assert!(shown(&rt, Section::Appearance));
    assert!(rt.find("settings/no-match").is_none());

    search(&mut rt, "font");
    assert!(shown(&rt, Section::Terminal));
    for section in [Section::Appearance, Section::Agent, Section::Updates] {
        assert!(!shown(&rt, section), "{section:?}");
    }
    search(&mut rt, "zzz");
    assert!(!shown(&rt, Section::Terminal));
    assert!(rt.find("settings/no-match").is_some());

    // Closing Settings clears the query.
    press(&mut rt, Key::Command(','));
    assert_eq!(rt.state.ws.settings_page.search.text, "");
}

#[test]
fn escape_clears_the_search_before_it_closes_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    search(&mut rt, "font");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.ws.settings_page.search.text, "");
    assert!(rt.state.ws.settings_page.open);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ws.settings_page.open);
}

#[test]
fn a_backdrop_click_closes_settings_and_a_panel_click_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    // Blank header, between the breadcrumb and Close.
    let (x, _) = rt.find(PANEL).unwrap();
    let (_, y) = rt.find(super::CLOSE).unwrap();
    click_at(&mut rt, (x, y));
    assert!(rt.state.ws.settings_page.open);
    // The search text does not hold the backdrop back.
    search(&mut rt, "font");
    click_at(&mut rt, BACKDROP);
    assert!(!rt.state.ws.settings_page.open);
}

#[test]
fn tab_stays_inside_the_panel() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Updates);
    focus(&mut rt, nav::SEARCH);
    shift_tab(&mut rt);
    let last = rt.focused_key().unwrap();
    assert!(last.starts_with("settings/"), "{last}");
    assert_ne!(last, nav::SEARCH);
    press(&mut rt, Key::Tab);
    assert_focused(&rt, nav::SEARCH);
}

// ----- Appearance -----

#[test]
fn arrows_and_enter_choose_the_scheme_and_a_theme() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    focus(&mut rt, &scheme_key(0));
    press(&mut rt, Key::Right);
    assert_focused(&rt, &scheme_key(1));
    press(&mut rt, Key::Enter);
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.appearance.scheme, Scheme::Light);

    focus(&mut rt, &card_key("vela"));
    press(&mut rt, Key::Right);
    assert_focused(&rt, &card_key("frambuesa"));
    press(&mut rt, Key::Text(" ".into()));
    let settings = saved(&mut rt, dir.path()).appearance;
    assert_eq!(settings.light_theme, "frambuesa");
    assert_eq!(settings.dark_theme, "frambuesa");
}

#[test]
fn the_orbs_choose_light_and_dark_independently() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.appearance.scheme = Scheme::Dark;
    settings.save(dir.path()).unwrap();
    let mut rt = open(dir.path());
    focus(&mut rt, &card_key("oceano"));
    press(&mut rt, Key::Tab);
    assert_focused(&rt, &orb_key("oceano", Variant::Light));
    press(&mut rt, Key::Enter);
    let settings = saved(&mut rt, dir.path()).appearance;
    assert_eq!(settings.light_theme, "oceano");
    assert_eq!(settings.dark_theme, "vela");
    assert_eq!(settings.scheme, Scheme::Dark);

    press(&mut rt, Key::Tab);
    assert_focused(&rt, &orb_key("oceano", Variant::Dark));
    press(&mut rt, Key::Tab);
    assert_focused(&rt, &action_key("oceano", "duplicate"));
    press(&mut rt, Key::Tab);
    assert_focused(&rt, &card_key("ambar"));
    rt.click(&orb_key("ambar", Variant::Dark));
    let settings = saved(&mut rt, dir.path()).appearance;
    assert_eq!(settings.light_theme, "oceano");
    assert_eq!(settings.dark_theme, "ambar");
}

#[test]
fn duplicating_a_theme_saves_a_copy_and_opens_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    rt.click(&action_key("vela", "duplicate"));
    settle(&mut rt, |app| app.ws.settings_page.editor.is_some());
    let (themes, errors) = load_user_themes(dir.path());
    assert!(errors.is_empty());
    assert_eq!(themes[0].name, "Vela copy");
    let editor = rt.state.ws.settings_page.editor.as_ref().unwrap();
    assert_eq!(editor.draft.id, themes[0].id);
    assert_focused(&rt, theme_editor::NAME);
}

#[test]
fn deleting_the_dark_theme_asks_first_and_keeps_the_light_choice() {
    let dir = tempfile::tempdir().unwrap();
    let mut theme = builtin_themes().remove(0);
    theme.id = "noche".into();
    theme.name = "Night".into();
    theme.builtin = false;
    save_user_theme(dir.path(), &theme).unwrap();
    let mut settings = Settings::default();
    settings.appearance.light_theme = "oceano".into();
    settings.appearance.dark_theme = theme.id.clone();
    settings.save(dir.path()).unwrap();
    let mut rt = open(dir.path());
    rt.update(|s, tx| s.ws.open_dialog(Dialog::DeleteTheme("noche".into()), tx));
    rest(&mut rt);
    assert_eq!(load_user_themes(dir.path()).0.len(), 1);
    // Escape closes the question and leaves Settings open.
    press(&mut rt, Key::Escape);
    rest(&mut rt);
    assert!(rt.state.ws.dialog.is_none());
    assert!(rt.state.ws.settings_page.open);

    rt.update(|s, tx| s.ws.open_dialog(Dialog::DeleteTheme("noche".into()), tx));
    rest(&mut rt);
    rt.click(dialogs::CONFIRM);
    settle(&mut rt, |app| {
        !app.ws.settings_page.busy && app.ws.dialog.is_none()
    });
    let settings = saved(&mut rt, dir.path()).appearance;
    assert_eq!(settings.light_theme, "oceano");
    assert_eq!(settings.dark_theme, "vela");
    assert!(load_user_themes(dir.path()).0.is_empty());
}

#[test]
fn creating_a_theme_saves_activates_and_keeps_the_editor_preference() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings {
        editor: Some("/Applications/Editor.app".into()),
        ..Default::default()
    };
    settings.save(dir.path()).unwrap();
    let mut rt = open(dir.path());
    rt.click(pages::CREATE_THEME);
    rest(&mut rt);
    assert_focused(&rt, theme_editor::NAME);
    // Nothing to save without a name.
    rt.click(theme_editor::SAVE);
    rest(&mut rt);
    assert!(rt.state.ws.settings_page.editor.is_some());

    focus(&mut rt, theme_editor::NAME);
    press(&mut rt, Key::Text("Aurora".into()));
    rt.click(theme_editor::SAVE);
    settle(&mut rt, |app| app.ws.settings_page.editor.is_none());
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.appearance.light_theme, "aurora");
    assert_eq!(settings.appearance.dark_theme, "aurora");
    assert_eq!(settings.editor, Some("/Applications/Editor.app".into()));
    let (themes, errors) = load_user_themes(dir.path());
    assert!(errors.is_empty());
    assert_eq!(themes[0].name, "Aurora");
    let appearance = &rt.state.ws.appearance;
    assert!(appearance.preview.is_none());
    assert_eq!(appearance.selected(Variant::Light).id, "aurora");
    assert_eq!(appearance.selected(Variant::Dark).id, "aurora");
}

#[test]
fn the_live_preview_ignores_the_scheme_and_escape_restores_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.appearance.scheme = Scheme::Light;
    settings.save(dir.path()).unwrap();
    let mut rt = open(dir.path());
    let background = |rt: &Runtime<App>| rt.state.ws.appearance.current(false, false).background;
    let active = background(&rt);
    rt.click(pages::CREATE_THEME);
    rest(&mut rt);
    rt.click(&format!("{}/1", theme_editor::VARIANTS));
    frames(&mut rt, 2);
    assert_ne!(background(&rt), active);
    press(&mut rt, Key::Escape);
    rest(&mut rt);
    assert!(rt.state.ws.settings_page.editor.is_none());
    assert!(rt.state.ws.settings_page.open);
    assert_eq!(background(&rt), active);
    assert_focused(&rt, pages::CREATE_THEME);
    assert!(!dir.path().join("themes").exists());
}

fn replace_text(rt: &mut Runtime<App>, key: &str, text: &str) {
    focus(rt, key);
    press_with(rt, Key::Command('a'), Mods::NONE);
    press(rt, Key::Text(text.into()));
}

#[test]
fn invalid_hex_keeps_the_last_valid_colour_and_duplicate_names_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    rt.click(pages::CREATE_THEME);
    rest(&mut rt);
    press(&mut rt, Key::Text("raSPberRy".into()));
    let editor = |rt: &Runtime<App>, check: &dyn Fn(&theme_editor::ThemeEditor)| {
        check(rt.state.ws.settings_page.editor.as_ref().unwrap());
    };
    assert_eq!(
        rt.state
            .ws
            .settings_page
            .editor
            .as_ref()
            .unwrap()
            .name_error(&rt.state.ws.appearance),
        Some("A theme with that name already exists.")
    );
    let accent = hex_key(Token::Accent);
    replace_text(&mut rt, &accent, "#135");
    editor(&rt, &|editor| {
        assert_eq!(editor.colors().accent, 0x113355ff);
    });
    replace_text(&mut rt, &accent, "#w");
    editor(&rt, &|editor| {
        assert_eq!(editor.fields[&Token::Accent].text, "#w");
        assert_eq!(editor.colors().accent, 0x113355ff);
    });
    rt.click(theme_editor::SAVE);
    rest(&mut rt);
    assert!(!dir.path().join("themes").exists());
}

#[test]
fn tab_wraps_inside_the_theme_editor() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    rt.click(pages::CREATE_THEME);
    rest(&mut rt);
    focus(&mut rt, theme_editor::CLOSE);
    shift_tab(&mut rt);
    // Create Theme is dimmed until the theme has a name.
    assert_focused(&rt, theme_editor::CANCEL);
    press(&mut rt, Key::Tab);
    assert_focused(&rt, theme_editor::CLOSE);
    press(&mut rt, Key::Tab);
    assert_focused(&rt, theme_editor::NAME);
}

#[test]
fn the_colour_picker_edits_the_draft_and_closes_before_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    rt.click(pages::CREATE_THEME);
    rest(&mut rt);
    let swatch = swatch_key(Token::Accent);
    rt.click(&swatch);
    rest(&mut rt);
    assert_focused(&rt, Axis::Saturation.key());
    let accent = |rt: &Runtime<App>| {
        let editor = rt.state.ws.settings_page.editor.as_ref().unwrap();
        editor.colors().accent
    };
    // The bottom left corner of the square is black, whatever the hue.
    let (x, y) = rt.find(Axis::Saturation.key()).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 300., y + 300.);
    rt.pointer_up(x - 300., y + 300.);
    frames(&mut rt, 2);
    assert_eq!(accent(&rt), 0x000000ff);
    replace_text(&mut rt, color_picker::HEX, "#00ff00");
    assert_eq!(accent(&rt), 0x00ff00ff);
    let editor = rt.state.ws.settings_page.editor.as_ref().unwrap();
    assert_eq!(editor.fields[&Token::Accent].text, "#00ff00");

    press(&mut rt, Key::Escape);
    rest(&mut rt);
    let editor = rt.state.ws.settings_page.editor.as_ref().unwrap();
    assert!(editor.picker.is_none());
    assert_focused(&rt, &swatch);
    press(&mut rt, Key::Escape);
    assert!(rt.state.ws.settings_page.editor.is_none());
    assert!(rt.state.ws.settings_page.open);
}

// ----- Interface -----

#[test]
fn the_server_list_and_the_mcp_header_settings_are_found_and_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    // The MCP page comes first until the words are only this row's.
    search(&mut rt, "mcp");
    assert_eq!(rt.state.ws.settings_page.section, Section::Mcp);
    search(&mut rt, "mcp access in");
    assert_eq!(rt.state.ws.settings_page.section, Section::Interface);
    focus(&mut rt, interface::SERVER_LIST);
    press(&mut rt, Key::Right);
    assert_eq!(rt.state.ws.settings.server_list, ServerListStyle::Compact);
    assert_eq!(
        saved(&mut rt, dir.path()).server_list,
        ServerListStyle::Compact
    );
    rt.click(&format!("{}/2", interface::MCP_HEADER));
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.mcp_header, McpHeader::Never);
    assert_eq!(settings.server_list, ServerListStyle::Compact);
}

#[test]
fn glass_previews_until_release_and_respects_reduce_transparency() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Interface);
    rt.click(glass::ENABLED);
    assert!(saved(&mut rt, dir.path()).appearance.glass.enabled);
    let chrome = |rt: &Runtime<App>, reduced| {
        let theme = rt.state.ws.appearance.current(false, reduced);
        theme.chrome(theme.background).a
    };
    assert!((chrome(&rt, false) - 0.7).abs() < 1e-3);
    let (x, y) = rt.find(Zone::Chrome.key()).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    frames(&mut rt, 2);
    // Half way between 30 and 100.
    assert!((chrome(&rt, false) - 0.65).abs() < 1e-3);
    let glass = Settings::load(dir.path()).unwrap().appearance.glass;
    assert_eq!(glass.chrome, 70);
    rt.pointer_up(x, y);
    // The release reaches the slider on the next frame.
    frames(&mut rt, 2);
    assert_eq!(saved(&mut rt, dir.path()).appearance.glass.chrome, 65);
    assert_eq!(chrome(&rt, true), 1.);
}

/// Without this layer a transparent window shows the desktop sharp.
#[cfg(target_os = "macos")]
#[test]
fn glass_blurs_the_whole_window_only_while_it_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Interface);
    assert!(rt.system_materials().is_empty());
    rt.click(glass::ENABLED);
    rest(&mut rt);
    assert_eq!(rt.system_materials().len(), 1);
    assert_eq!(rect(&rt, "glass"), rect(&rt, "root"));
    rt.update(|s, _| s.ws.appearance.reduce_transparency = Some(true));
    rest(&mut rt);
    assert!(rt.system_materials().is_empty());
}

// ----- SSH Agent -----

#[test]
fn the_bitwarden_tooltip_names_the_socket_or_says_none_was_found() {
    assert_eq!(
        bitwarden_tooltip(Some(Path::new("/run/bw/agent.sock"))),
        "Switches to /run/bw/agent.sock"
    );
    assert_eq!(bitwarden_tooltip(None), "No Bitwarden socket found");
}

#[test]
fn a_typed_agent_socket_is_saved_and_probed() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Agent);
    settle(&mut rt, |app| app.ws.settings_page.agent_probe.is_some());
    rt.click("settings/change-agent");
    rest(&mut rt);
    // Tab goes the way the row reads.
    for key in [AGENT_INPUT, "settings/cancel-agent", "settings/save-agent"] {
        assert_focused(&rt, key);
        press(&mut rt, Key::Tab);
    }
    focus(&mut rt, AGENT_INPUT);
    // Escape only leaves the field.
    press(&mut rt, Key::Escape);
    assert!(rt.state.ws.settings_page.agent_input.is_none());
    assert!(rt.state.ws.settings_page.open);

    rt.click("settings/change-agent");
    rest(&mut rt);
    let missing = dir.path().join("missing.sock");
    replace_text(&mut rt, AGENT_INPUT, &missing.to_string_lossy());
    press(&mut rt, Key::Enter);
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.agent_socket, Some(missing));
    settle(&mut rt, |app| app.ws.settings_page.agent_probe.is_some());
    assert_eq!(
        rt.state.ws.settings_page.agent_probe,
        Some(Err(AgentError::Unavailable))
    );
    rt.click("settings/use-bitwarden");
    assert_eq!(saved(&mut rt, dir.path()).agent_socket, None);
}

// ----- Editor -----

#[test]
fn only_installed_editor_bundles_are_listed_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for bundle in ["Zed.app", "Visual Studio Code.app", "Otro.app"] {
        std::fs::create_dir(root.join(bundle)).unwrap();
    }
    let found = installed_editors(&[root.to_path_buf()]);
    assert_eq!(
        found.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        ["Visual Studio Code", "Zed"]
    );
    assert_eq!(found[0].1, root.join("Visual Studio Code.app"));
    assert!(installed_editors(&[]).is_empty());
}

#[test]
fn copy_sizes_use_a_decimal_point() {
    assert_eq!(pages::format_copies_size(1_200_000), "1.2 MB");
    assert_eq!(pages::format_copies_size(999), "1.0 KB");
}

/// Settings on the Editor page with a picker listing only Zed.
fn editor_page() -> (tempfile::TempDir, Runtime<App>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("apps");
    std::fs::create_dir_all(root.join("Zed.app")).unwrap();
    dev::TEST_EDITORS.with(|editors| *editors.borrow_mut() = Some(root));
    let mut rt = open_at(dir.path(), Section::Editor);
    settle(&mut rt, |app| app.ws.settings_page.editors.is_some());
    focus(&mut rt, Picker::Editor.key());
    (dir, rt)
}

fn editor_menu() -> (tempfile::TempDir, Runtime<App>) {
    let (dir, mut rt) = editor_page();
    press(&mut rt, Key::Enter);
    rest(&mut rt);
    assert!(rt.state.ws.settings_page.menu.is_some());
    (dir, rt)
}

#[test]
fn the_editor_menu_opens_on_the_checked_item_and_closes_on_its_trigger() {
    let (_dir, mut rt) = editor_menu();
    for key in [Key::Escape, Key::Tab] {
        assert_focused(&rt, &menu::item_key(0));
        press(&mut rt, key.clone());
        rest(&mut rt);
        assert!(rt.state.ws.settings_page.menu.is_none(), "{key:?}");
        assert!(rt.state.ws.settings_page.open, "{key:?}");
        assert_focused(&rt, Picker::Editor.key());
        press(&mut rt, Key::Enter);
        rest(&mut rt);
    }
}

#[test]
fn down_and_enter_choose_the_editor() {
    let (dir, mut rt) = editor_menu();
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.editor, Some(dir.path().join("apps/Zed.app")));
}

#[test]
fn a_click_outside_the_menu_closes_only_the_menu() {
    let (_dir, mut rt) = editor_menu();
    let trigger = rt.find(Picker::Editor.key()).unwrap();
    for point in [BACKDROP, trigger] {
        if rt.state.ws.settings_page.menu.is_none() {
            rt.update(|s, tx| s.ws.open_settings_menu(Picker::Editor, tx));
            rest(&mut rt);
        }
        click_at(&mut rt, point);
        assert!(rt.state.ws.settings_page.menu.is_none());
        assert!(rt.state.ws.settings_page.open);
    }
    // With nothing else open the next click closes Settings.
    click_at(&mut rt, BACKDROP);
    assert!(!rt.state.ws.settings_page.open);
}

#[test]
fn switching_pages_closes_the_menu_and_returns_to_the_top() {
    let (_dir, mut rt) = editor_menu();
    // Nine themes, so the Appearance page overflows.
    let extra = rt.state.ws.appearance.themes[..3].to_vec();
    rt.state.ws.appearance.replace_users(extra, Vec::new());
    rt.update(|s, tx| s.ws.select_settings_section(Section::Appearance, tx));
    rest(&mut rt);
    assert!(rt.state.ws.settings_page.menu.is_none());
    let top = rt.find(pages::CREATE_THEME).unwrap().1;
    rt.update(|_, tx| tx.scroll_to_instant(SCROLL, 0., 20.));
    rest(&mut rt);
    assert!(rt.find(pages::CREATE_THEME).unwrap().1 < top);
    let [bar, panel] = ["bar", PANEL].map(|key| rect(&rt, key));
    let gap = panel[0] + panel[2] - (bar[0] + bar[2]);
    assert!((4. ..=5.).contains(&gap), "{gap} px beside the scroll bar");
    rt.update(|s, tx| s.ws.select_settings_section(Section::Updates, tx));
    rest(&mut rt);
    rt.update(|s, tx| s.ws.select_settings_section(Section::Appearance, tx));
    rest(&mut rt);
    assert_eq!(rt.find(pages::CREATE_THEME).unwrap().1, top);
}

// ----- Terminal -----

#[test]
fn font_size_theme_and_agent_changes_share_one_settings_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Terminal);
    let base = rt.state.ws.terminals_shared.imported.size;
    rt.update(|s, _| {
        s.ws.activate_theme("oceano", Some(Variant::Light));
        let mut next = s.ws.settings.clone();
        next.agent_socket = Some("/tmp/agente-de-prueba.sock".into());
        s.ws.save_settings(next);
    });
    frames(&mut rt, 2);
    rt.click("settings/font-larger");
    frames(&mut rt, 2);
    let start = std::time::Instant::now();
    while Settings::load(dir.path())
        .unwrap()
        .terminal_font_size
        .is_none()
    {
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(20));
        frames(&mut rt, 1);
    }
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.appearance.light_theme, "oceano");
    assert_eq!(settings.terminal_font_size, Some(base + 1.));
    assert_eq!(
        settings.agent_socket,
        Some(PathBuf::from("/tmp/agente-de-prueba.sock"))
    );
    // Reset only appears while a size of our own is set.
    rt.click("settings/reset-font-size");
    frames(&mut rt, 2);
    assert_eq!(rt.state.ws.settings.terminal_font_size, None);
    assert!(rt.find("settings/reset-font-size").is_none());
}

#[test]
fn a_font_size_changed_while_a_save_waits_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Terminal);
    let base = rt.state.ws.terminals_shared.imported.size;
    rt.update(move |s, tx| {
        s.ws.activate_theme("oceano", Some(Variant::Light));
        let mut next = s.ws.settings.clone();
        next.agent_socket = Some("/tmp/agente-de-prueba.sock".into());
        s.ws.save_settings(next);
        assert!(s.ws.settings_page.busy && s.ws.settings_page.save_again);
        assert!(s.ws.terminals_shared.adjust(base, 1.));
        s.ws.apply_font_size(tx);
    });
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.appearance.light_theme, "oceano");
    assert_eq!(settings.terminal_font_size, Some(base + 1.));
}

#[test]
fn copy_on_select_is_saved_and_reaches_the_terminals() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Terminal);
    let imported = rt.state.ws.terminals_shared.imported.copy_on_select;
    rt.click(pages::COPY_ON_SELECT);
    let settings = saved(&mut rt, dir.path());
    assert_eq!(settings.terminal_copy_on_select, Some(!imported));
    assert_eq!(
        rt.state.ws.terminals_shared.copy_on_select(imported),
        !imported
    );
}

// ----- Statistics -----

#[test]
fn statistics_sample_only_while_their_page_is_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open(dir.path());
    let sampling = |rt: &Runtime<App>| rt.state.ws.settings_page.statistics.is_some();
    assert!(!sampling(&rt));
    rt.click(&nav::item_key(Section::Statistics));
    assert!(sampling(&rt));
    // The first sample arrives without waiting for the interval.
    settle(&mut rt, |app| {
        let statistics = app.ws.settings_page.statistics.as_ref().unwrap();
        statistics.reading_memory().is_some_and(|memory| memory > 0)
    });
    assert!(rt.find("settings/statistics-cpu").is_some());
    assert!(rt.find("settings/statistics-memory").is_some());

    rt.click(&nav::item_key(Section::Updates));
    assert!(!sampling(&rt));
    rt.click(&nav::item_key(Section::Statistics));
    assert!(sampling(&rt));
    press(&mut rt, Key::Command(','));
    assert!(!sampling(&rt));
    rest(&mut rt);
    // Reopening returns to Statistics and resumes sampling.
    press(&mut rt, Key::Command(','));
    assert_eq!(rt.state.ws.settings_page.section, Section::Statistics);
    assert!(sampling(&rt));
}

// ----- Updates -----

#[test]
fn toggling_prereleases_saves_the_setting_and_starts_a_check() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Updates);
    for enabled in [true, false] {
        rt.click(pages::PRERELEASES);
        assert_eq!(rt.state.ws.settings.include_prereleases, enabled);
        assert!(matches!(rt.state.ws.update_state, UpdateState::Checking));
        assert_eq!(saved(&mut rt, dir.path()).include_prereleases, enabled);
        settle(&mut rt, |app| {
            !matches!(app.ws.update_state, UpdateState::Checking)
        });
    }
}

#[test]
fn check_now_tells_how_the_check_ended_and_never_runs_two() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = open_at(dir.path(), Section::Updates);
    let status = |rt: &Runtime<App>| pages::update_status(&rt.state.ws);
    assert_eq!(status(&rt), ("Not checked yet.".into(), false));
    focus(&mut rt, pages::CHECK_NOW);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.ws.update_checks, 1);
    assert_focused(&rt, pages::CHECK_NOW);
    // There is no manifest in the test's folder.
    settle(&mut rt, |app| !app.ws.updating());
    assert!(status(&rt).1, "{:?}", status(&rt));

    // While one runs, neither the button nor what it calls starts another.
    rt.state.ws.update_state = UpdateState::Checking;
    rest(&mut rt);
    assert_eq!(status(&rt), ("Checking for updates…".into(), false));
    rt.click(pages::CHECK_NOW);
    press(&mut rt, Key::Enter);
    rt.update(|s, _| s.ws.check_now());
    assert_eq!(rt.state.ws.update_checks, 1);
    assert_focused(&rt, pages::CHECK_NOW);
    rt.update(|s, tx| {
        let answer = Event::UpdateChecked(1, Ok(CheckOutcome::UpToDate));
        s.ws.apply(answer, tx);
    });
    assert_eq!(status(&rt), ("Vela is up to date.".into(), false));

    let release = fake_release();
    rt.state.ws.update_state = UpdateState::Installing {
        release: release.clone(),
        progress: 0.45,
    };
    rest(&mut rt);
    rt.click(pages::CHECK_NOW);
    assert_eq!(rt.state.ws.update_checks, 1);
    assert_eq!(status(&rt), ("Installing v0.2.0… 45%".into(), false));
    let failed = UpdateState::Available {
        release,
        error: Some("No space left.".into()),
    };
    rt.state.ws.update_state = failed;
    assert_eq!(status(&rt), ("No space left.".into(), true));
}
