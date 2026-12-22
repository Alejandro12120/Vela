//! The MCP dialogs and Settings page on Rune's headless runtime, ported from
//! GPUI's `mcp_view.rs`, `workspace.rs` and `settings_view.rs` tests.

use std::path::Path;

use rune::{Key, KeyEvent, Mods, Runtime};
use vela_core::config::Server;
use vela_mcp::Decision;
use vela_mcp_host::permissions::{FolderScope, Rule};

use super::{
    CANCEL, CONFIRM, Confirmation, HEADER, MENU, Select, View, menu_item_key,
    permissions::{self, rule_add_key},
    settings,
};
use crate::{
    App,
    settings::nav::{self, Section},
    sidebar,
    tests::{frames, runtime, server, settle},
};

/// A window that has read mcp.toml.
pub(super) fn settled(dir: &Path, servers: Vec<Server>) -> Runtime<App> {
    let mut rt = runtime(dir, servers);
    settle(&mut rt, |app| app.ws.mcp.snapshot.is_some());
    rt
}

/// A private directory with a short path: with MCP on, the broker's socket
/// goes there and needs both.
pub(super) fn private_dir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap()
    }
    #[cfg(windows)]
    tempfile::tempdir().unwrap()
}

/// Where the element was laid out: left, top, width and height.
#[track_caller]
pub(super) fn rect(rt: &Runtime<App>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element {key}"))
        .rect
}

fn press_with(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    let event = KeyEvent { key, mods };
    rt.key(event.clone());
    frames(rt, 2);
    rt.key_up(event);
    frames(rt, 2);
}

fn press(rt: &mut Runtime<App>, key: Key) {
    press_with(rt, key, Mods::NONE);
}

fn sheet(dir: &Path) -> Runtime<App> {
    let mut rt = settled(dir, vec![server("fixture", "Fixture", false)]);
    open_sheet(&mut rt);
    rt
}

/// Opens the sheet and waits for it to read mcp.toml again: until then Save
/// is disabled, and the draft is replaced when the read ends.
fn open_sheet(rt: &mut Runtime<App>) {
    rt.update(|s, tx| s.ws.open_mcp_server("fixture".into(), tx));
    settle(rt, |app| !app.ws.mcp.loading);
    frames(rt, 30);
}

fn saved(rt: &mut Runtime<App>) {
    settle(rt, |app| !app.ws.mcp.saving);
    assert_eq!(rt.state.ws.mcp.config_error, None);
}

#[test]
fn connect_agents_opens_with_apply_disabled_and_closes_with_escape() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = settled(dir.path(), vec![]);
    rt.update(|s, tx| s.ws.open_mcp_harnesses(tx));
    settle(&mut rt, |app| !app.ws.mcp.scanning);
    assert!(matches!(rt.state.ws.mcp.dialog, Some(View::Harnesses)));
    assert!(!rt.state.ws.mcp.pending.can_apply(false));
    assert!(rt.find(CONFIRM).is_none());
    // Return presses nothing: the panel has the focus.
    press(&mut rt, Key::Enter);
    assert!(rt.state.ws.mcp.is_open());
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ws.mcp.is_open());
}

#[test]
fn the_global_switch_updates_the_header_and_the_menu_without_a_restart() {
    let dir = private_dir();
    let mut rt = settled(dir.path(), vec![server("fixture", "Fixture", false)]);
    assert!(rt.find(HEADER).is_none());
    for enabled in [true, false, true] {
        rt.update(move |s, tx| s.ws.save_mcp(false, tx, |config| config.enabled = enabled));
        saved(&mut rt);
        assert_eq!(rt.find(HEADER).is_some(), enabled);
        rt.update(|s, tx| s.ws.open_row_menu("fixture", 100., 100., tx));
        frames(&mut rt, 30);
        let item = |index: usize| format!("{}/{index}", sidebar::MENU_KEY);
        assert_eq!(rt.find_by_role("menuitem", "MCP Access…").is_ok(), enabled);
        let last = if enabled { 5 } else { 4 };
        assert!(rt.find(&item(last)).is_some());
        assert!(rt.find(&item(last + 1)).is_none());
        // Tab goes round inside the menu.
        assert_eq!(rt.focused_key(), Some(item(0)));
        let shift = Mods {
            shift: true,
            ..Mods::NONE
        };
        press_with(&mut rt, Key::Tab, shift);
        assert_eq!(rt.focused_key(), Some(item(last)));
        press(&mut rt, Key::Tab);
        assert_eq!(rt.focused_key(), Some(item(0)));
        press(&mut rt, Key::Escape);
        frames(&mut rt, 30);
    }
    rt.update(|s, tx| s.ws.open_row_menu("fixture", 100., 100., tx));
    frames(&mut rt, 30);
    for _ in 0..3 {
        press(&mut rt, Key::Tab);
    }
    press(&mut rt, Key::Enter);
    assert!(matches!(rt.state.ws.mcp.dialog, Some(View::Server(_))));
}

#[test]
fn the_server_sheet_needs_changes_and_confirms_a_discard() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = sheet(dir.path());
    let draft = rt.state.ws.mcp.server_draft().unwrap();
    assert_eq!(draft.policy.allowed_remote_paths, ["/**"]);
    assert_eq!(draft.policy.profile_id, "readonly");
    assert!(!rt.state.ws.mcp_has_draft_changes());
    assert!(rt.find(CONFIRM).is_none(), "nothing to save");
    press(&mut rt, Key::Escape);
    assert!(!rt.state.ws.mcp.is_open());

    open_sheet(&mut rt);
    let draft = rt.state.ws.mcp.server_draft().unwrap();
    draft.policy.hide_server_identity = Some(false);
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    assert!(rt.find(CONFIRM).is_some());
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.ws.mcp.confirmation, Some(Confirmation::Discard));
    // Cancel goes back to the sheet with the changes.
    rt.click(CANCEL);
    frames(&mut rt, 2);
    assert_eq!(rt.state.ws.mcp.confirmation, None);
    assert!(rt.state.ws.mcp_has_draft_changes());
    press(&mut rt, Key::Escape);
    rt.click(CONFIRM);
    frames(&mut rt, 2);
    assert!(!rt.state.ws.mcp.is_open());
    assert!(!dir.path().join(vela_mcp::config::CONFIG_FILE_NAME).exists());
}

#[test]
fn the_sheet_menus_float_and_give_the_focus_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = sheet(dir.path());
    rt.set_viewport((640., 560.), 1.);
    frames(&mut rt, 30);
    let trigger = Select::ServerProfile.key();
    let (at, folders) = (rect(&rt, trigger), rect(&rt, permissions::FOLDERS));
    rt.click(trigger);
    frames(&mut rt, 30);
    let menu = rect(&rt, MENU);
    assert!(menu[1] >= 0. && menu[1] + menu[3] <= 560., "{menu:?}");
    assert_eq!(rect(&rt, trigger), at);
    assert_eq!(rect(&rt, permissions::FOLDERS), folders);
    assert_eq!(rt.focused_key(), Some(menu_item_key(0)));
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    let draft = rt.state.ws.mcp.server_draft().unwrap();
    assert_eq!(draft.policy.profile_id, "supervised");
    assert_eq!(rt.focused_key().as_deref(), Some(trigger));
    assert_eq!(rt.state.ws.mcp.select, None);

    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(rt.state.ws.mcp.select, Some(Select::ServerProfile));
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.ws.mcp.select, None);
    assert!(rt.state.ws.mcp.is_open());
    assert_eq!(rt.focused_key().as_deref(), Some(trigger));

    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.ws.mcp.select, Some(Select::ServerProfile));
    rt.pointer_move(5., 5.);
    rt.pointer_down(5., 5.);
    rt.pointer_up(5., 5.);
    frames(&mut rt, 2);
    assert_eq!(rt.state.ws.mcp.select, None);
    assert!(rt.state.ws.mcp.is_open());
    assert_eq!(rt.focused_key().as_deref(), Some(trigger));
}

#[test]
fn the_folder_scope_shows_the_editor_and_advanced_starts_closed() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = sheet(dir.path());
    rt.set_viewport((1100., 1000.), 1.);
    frames(&mut rt, 30);
    let folder = |index: usize| format!("{}/{index}", permissions::FOLDERS);
    let add = rule_add_key(Rule::RemoteAllow);
    assert!(rt.find(Select::Exec.key()).is_none());
    rt.click(permissions::ADVANCED);
    frames(&mut rt, 2);
    assert!(rt.find(Select::Exec.key()).is_some());
    assert!(rt.find(&rule_add_key(Rule::CommandAllow)).is_some());
    rt.update(|_, tx| tx.focus(permissions::ADVANCED, true));
    frames(&mut rt, 2);
    press(&mut rt, Key::Text(" ".into()));
    assert!(rt.find(Select::Exec.key()).is_none());
    assert!(!rt.state.ws.mcp_has_draft_changes());

    assert!(rt.find(&add).is_none());
    let index = |scope| {
        FolderScope::OPTIONS
            .iter()
            .position(|option| *option == scope)
            .unwrap()
    };
    rt.click(&folder(index(FolderScope::SelectedFolders)));
    frames(&mut rt, 2);
    assert!(rt.find(&add).is_some());
    assert!(rt.state.ws.mcp_has_draft_changes());
    rt.click(&folder(index(FolderScope::EntireServer)));
    frames(&mut rt, 2);
    assert!(rt.find(&add).is_none());
    assert!(!rt.state.ws.mcp_has_draft_changes());
}

fn middle(rect: [f32; 4]) -> f32 {
    rect[1] + rect[3] / 2.
}

#[test]
fn rows_put_the_text_beside_the_control_and_wrap_when_narrow() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = sheet(dir.path());
    let rows = [
        ("Permission", Select::ServerProfile.key()),
        ("Folders", permissions::FOLDERS),
    ];
    let measure = |rt: &Runtime<App>, row: &str, control: &str| {
        (
            rect(rt, &permissions::row_key(row)),
            rect(rt, &permissions::row_text_key(row)),
            rect(rt, control),
        )
    };
    for (row, control) in rows {
        let (all, text, control) = measure(&rt, row, control);
        assert!(text[3] > 30., "{row} has a description");
        assert!(
            control[0] >= text[0] + text[2],
            "{row}: {text:?} {control:?}"
        );
        assert!((middle(control) - middle(text)).abs() <= 1.);
        assert!(control[0] + control[2] <= all[0] + all[2]);
    }
    rt.set_viewport((430., 900.), 1.);
    frames(&mut rt, 30);
    for (row, control) in rows {
        let (all, text, control) = measure(&rt, row, control);
        assert!(
            control[1] >= text[1] + text[3],
            "{row}: {text:?} {control:?}"
        );
        assert!(control[0] >= all[0]);
        let gap = all[0] + all[2] - (control[0] + control[2]);
        assert!((0. ..=13.).contains(&gap), "{row}: {gap}");
    }
}

#[test]
fn the_profile_editor_uses_the_same_rows() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = settled(dir.path(), vec![server("fixture", "Fixture", false)]);
    rt.update(|s, tx| s.ws.open_mcp_profile("development", true, tx));
    frames(&mut rt, 30);
    let draft = rt.state.ws.mcp.profile_draft().unwrap();
    draft.profile.fs_write = Decision::Ask;
    rt.update(|_, _| {});
    frames(&mut rt, 2);
    let row = rect(&rt, &permissions::row_key("Change files"));
    let text = rect(&rt, &permissions::row_text_key("Change files"));
    let control = rect(&rt, "mcp-category-change");
    assert!(text[3] > 30., "{text:?}");
    assert!(control[0] >= text[0] + text[2], "{text:?} {control:?}");
    assert!((middle(control) - middle(text)).abs() <= 1.);
    assert!(control[0] + control[2] <= row[0] + row[2]);
    assert!(rt.find("fs_write").is_none());
    rt.click(permissions::PROFILE_ADVANCED);
    frames(&mut rt, 2);
    assert!(rt.find("fs_write").is_some());
}

#[test]
fn settings_disclosures_open_on_their_own() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = settled(dir.path(), vec![server("fixture", "Fixture", false)]);
    press(&mut rt, Key::Command(','));
    frames(&mut rt, 40);
    rt.click(&nav::item_key(Section::Mcp));
    frames(&mut rt, 40);
    settle(&mut rt, |app| !app.ws.mcp.scanning && !app.ws.mcp.loading);
    let open = |rt: &Runtime<App>| {
        (
            rt.find(settings::SIMULATOR).is_some(),
            rt.find(settings::SOCKET).is_some(),
        )
    };
    let toggle = |rt: &mut Runtime<App>, key: &'static str, with: Key| {
        rt.update(move |_, tx| tx.focus(key, true));
        frames(rt, 10);
        press(rt, with);
        frames(rt, 10);
    };
    assert_eq!(open(&rt), (false, false));
    toggle(&mut rt, settings::TEST_RULE, Key::Enter);
    assert_eq!(open(&rt), (true, false));
    toggle(&mut rt, settings::TEST_RULE, Key::Text(" ".into()));
    assert_eq!(open(&rt), (false, false));
    toggle(&mut rt, settings::STORAGE, Key::Text(" ".into()));
    assert_eq!(open(&rt), (false, true));
    toggle(&mut rt, settings::STORAGE, Key::Enter);
    assert_eq!(open(&rt), (false, false));
}

/// Changes on the page reach mcp.toml and stay in GPUI's format.
#[test]
fn the_page_saves_what_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = settled(dir.path(), vec![server("fixture", "Fixture", false)]);
    press(&mut rt, Key::Command(','));
    frames(&mut rt, 40);
    rt.click(&nav::item_key(Section::Mcp));
    frames(&mut rt, 40);
    settle(&mut rt, |app| !app.ws.mcp.scanning && !app.ws.mcp.loading);
    let before = rt.state.ws.mcp.config().unwrap().share_ui_context;
    rt.click(settings::CONTEXT);
    saved(&mut rt);
    let config = vela_mcp::config::load(dir.path()).unwrap();
    assert_eq!(config.share_ui_context, !before);
    assert!(!config.enabled);
    assert_eq!(rt.state.ws.mcp.config(), Some(&config));
}
