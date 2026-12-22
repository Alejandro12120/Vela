//! Parts of a view that come and go. Rune matches children without a key by
//! position, so one inserted before them makes the rest look new, and copies of
//! the old ones fade out where they no longer belong. Each test makes parts come
//! and go and checks, frame by frame, that nothing stays behind, that the first
//! frame holds the texts of the last one, and that Rune has nothing to say about
//! the keys.

use rune::{Key, KeyEvent, Mods, Runtime, TextEdit};
use vela_core::agent::{AgentError, AgentKey};

use crate::{
    App, dialogs, form,
    mcp::{self, tests::private_dir},
    settings::{
        self, menu,
        nav::{self, Section},
        pages, theme_editor,
        theme_tokens::Token,
    },
    tests::{runtime, server, settle},
    workspace::Dialog,
};

pub(crate) struct Watch {
    pub rt: Runtime<App>,
    /// The key of the element whose contents are watched.
    pub within: &'static str,
}

impl Watch {
    pub fn new(mut rt: Runtime<App>, within: &'static str) -> Self {
        rt.enable_key_warnings();
        let mut watch = Self { rt, within };
        watch.rest();
        watch
    }

    /// Ends what moves.
    fn rest(&mut self) {
        self.rt.frame(1.);
        self.rt.frame(1.);
    }

    /// What the watched element holds, except what has left and is no longer seen.
    fn drawn(&self) -> Vec<rune::ElementInfo> {
        let elements = self.rt.elements();
        let root = elements
            .iter()
            .find(|e| e.key.as_deref() == Some(self.within) && !e.exiting)
            .unwrap_or_else(|| panic!("no {}", self.within));
        let inside = format!("{}/", root.path);
        elements
            .iter()
            .filter(|e| e.path.starts_with(&inside) && (!e.exiting || e.opacity > 0.))
            .cloned()
            .collect()
    }

    fn texts(&self) -> Vec<String> {
        let mut texts: Vec<_> = self.drawn().into_iter().filter_map(|e| e.text).collect();
        texts.sort();
        texts
    }

    /// Checks the frames after a change, then lets it end.
    #[track_caller]
    pub fn check(&mut self, change: &str) {
        self.rt.frame(0.);
        let first = self.texts();
        for frame in 0..4 {
            let leaving: Vec<_> = self
                .drawn()
                .into_iter()
                .filter(|e| e.exiting)
                .map(|e| (e.path, e.text))
                .collect();
            assert!(leaving.is_empty(), "{change}, frame {frame}: {leaving:#?}");
            let warnings = self.rt.key_warnings().unwrap();
            assert!(warnings.is_empty(), "{change}: {warnings:#?}");
            self.rt.frame(1. / 60.);
        }
        self.rest();
        assert_eq!(first, self.texts(), "{change}");
    }

    #[track_caller]
    pub fn click(&mut self, key: &str) {
        self.rt.click(key);
        self.check(&format!("after a press on {key}"));
    }

    #[track_caller]
    pub fn update(&mut self, change: &str, f: impl FnOnce(&mut App)) {
        self.rt.update(|s, tx| {
            tx.animated();
            f(s);
        });
        self.check(change);
    }

    fn focus(&mut self, key: &str) {
        let key = key.to_owned();
        self.rt.update(move |_, tx| tx.focus(key, true));
        self.rest();
    }

    #[track_caller]
    fn press(&mut self, key: Key) {
        let change = format!("after {key:?}");
        self.rt.key(KeyEvent {
            key,
            mods: Mods::NONE,
        });
        self.check(&change);
    }
}

fn opened(section: Section, within: &'static str) -> (tempfile::TempDir, Watch) {
    let dir = private_dir();
    let mut rt = runtime(dir.path(), vec![server("a", "Alpha", false)]);
    rt.set_viewport((1100., 1600.), 1.);
    rt.update(|s, tx| s.ws.open_settings(tx));
    rt.frame(1.);
    rt.click(&nav::item_key(section));
    settle(&mut rt, |app| !app.ws.settings_page.busy);
    (dir, Watch::new(rt, within))
}

#[test]
fn the_settings_search_takes_sections_away_at_once() {
    let (_dir, mut w) = opened(Section::Appearance, "settings/nav");
    w.focus(nav::SEARCH);
    for text in ["f", "o", "nt", "zzz"] {
        w.press(Key::Text(text.into()));
        assert_eq!(w.rt.focused_key().as_deref(), Some(nav::SEARCH));
    }
    assert!(w.rt.find("settings/no-match").is_some());
    for text in ["mcp", "e", ""] {
        w.update(&format!("searching for {text:?}"), |s| {
            let mut search = TextEdit::default();
            search.text = text.into();
            s.ws.settings_page.search = search;
        });
    }
}

#[test]
fn the_theme_editor_brings_and_takes_rows_at_once() {
    let (_dir, mut w) = opened(Section::Appearance, theme_editor::EDITOR);
    w.within = settings::PANEL;
    w.rt.click(pages::CREATE_THEME);
    w.rest();
    w.within = theme_editor::EDITOR;
    // A name that is taken shows its error above the rest.
    w.focus(theme_editor::NAME);
    w.press(Key::Text("Vela".into()));
    w.press(Key::Text(" 2".into()));
    assert_eq!(w.rt.focused_key().as_deref(), Some(theme_editor::NAME));
    w.click(theme_editor::ADVANCED);
    w.focus(theme_editor::FILTER);
    for text in ["t", "e", "x", "zzz"] {
        w.press(Key::Text(text.into()));
        assert_eq!(w.rt.focused_key().as_deref(), Some(theme_editor::FILTER));
    }
    for _ in 0.."texzzz".len() {
        w.press(Key::Backspace);
    }
    w.click(theme_editor::ADVANCED);
    // Text on a background like it warns about the contrast.
    for value in ["#ffffff", "#000000"] {
        w.update(&format!("text {value}"), |s| {
            let editor = s.ws.settings_page.editor.as_mut().unwrap();
            editor.fields.get_mut(&Token::Text).unwrap().text = value.into();
            s.ws.edit_hex(Token::Text, false);
        });
    }
    for error in [Some("Couldn't save the theme."), None] {
        w.update("an error at the bottom", |s| {
            s.ws.settings_page.editor.as_mut().unwrap().error = error.map(str::to_owned);
        });
    }
}

#[test]
fn the_settings_pages_bring_and_take_parts_at_once() {
    let (_dir, mut w) = opened(Section::Appearance, settings::SCROLL);
    for error in [Some("Couldn't read the theme."), None] {
        w.update("a theme error", |s| {
            s.ws.settings_page.theme_error = error.map(str::to_owned);
        });
    }
    // The ring and the badge move to the theme that is chosen.
    let themes: Vec<_> = {
        let themes = w.rt.state.ws.appearance.themes.iter();
        themes.map(|theme| theme.id.clone()).take(3).collect()
    };
    for id in &themes {
        w.rt.click(&pages::card_key(id));
        settle(&mut w.rt, |app| !app.ws.settings_page.busy);
        w.check(id);
    }
    // One page replaces another at once.
    for section in Section::ALL {
        w.rt.click(&nav::item_key(section));
        w.rt.frame(0.);
        let leaving = w.drawn().into_iter().find(|e| e.exiting);
        assert!(leaving.is_none(), "{section:?}: {leaving:?}");
        settle(&mut w.rt, mcp::tests::idle);
        w.rest();
    }
    w.rt.click(&nav::item_key(Section::Agent));
    w.rest();
    w.click("settings/change-agent");
    w.click("settings/cancel-agent");
    for probe in [None, Some(Ok(2)), Some(Err(AgentError::Timeout))] {
        w.update("the agent probe", |s| {
            s.ws.settings_page.agent_probe = probe
        });
    }
    w.rt.click(&nav::item_key(Section::Terminal));
    w.rest();
    for error in [Some("Couldn't show the file."), None] {
        w.update("a page error", |s| {
            s.ws.settings_page.error = error.map(str::to_owned);
        });
    }
    w.within = settings::KEY;
    w.rt.click(menu::Picker::TerminalConfig.key());
    w.check("a menu over the page");
}

#[test]
fn the_server_form_brings_and_takes_fields_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut rt = runtime(dir.path(), vec![server("a", "Alpha", false)]);
    rt.set_viewport((1100., 1200.), 1.);
    rt.update(|s, tx| s.ws.open_form(None, tx));
    settle(&mut rt, |app| {
        matches!(&app.ws.dialog, Some(Dialog::Form(form))
            if !matches!(form.keys, form::Keys::Loading(_)))
    });
    let mut w = Watch::new(rt, "dialog/form");
    let (agent, password) = ("form-auth/0", "form-auth/1");
    // The press asks a thread for the keys. A newer request drops its answer,
    // which could come between two frames that are compared.
    let press_agent = |w: &mut Watch| {
        w.rt.click(agent);
        w.update("after a press on SSH Key", |s| {
            s.ws.editing().unwrap().begin_listing(999);
        });
        w.update("its list of keys", |s| {
            let form = s.ws.editing().unwrap();
            form.finish_listing(999, Err(AgentError::Unavailable));
        });
    };
    press_agent(&mut w);
    w.click("form/advanced");
    w.click(password);
    press_agent(&mut w);
    w.click("form/advanced");
    // Without a host or a key the form explains what is missing.
    w.click(dialogs::CONFIRM);
    assert!(w.texts().iter().any(|text| text == "Choose a key"));
    w.click(password);
    w.click("form/advanced");
    let host = form::input_key(form::Field::Host);
    w.focus(&host);
    w.press(Key::Text("host.example".into()));
    w.click(dialogs::CONFIRM);
    press_agent(&mut w);

    let key = AgentKey {
        key_type: "ssh-ed25519".into(),
        blob: b"\0\0\0\x0bssh-ed25519".to_vec(),
        comment: "test".into(),
    };
    let results: [Result<Vec<AgentKey>, AgentError>; 4] = [
        Ok(vec![key.clone(), key.clone()]),
        Err(AgentError::Unavailable),
        Ok(Vec::new()),
        Ok(vec![key]),
    ];
    for (request, result) in results.into_iter().enumerate() {
        let request = 1000 + request as u64;
        w.update("a list of keys being read", |s| {
            s.ws.editing().unwrap().begin_listing(request);
        });
        w.update("the list of keys", |s| {
            s.ws.editing().unwrap().finish_listing(request, result);
        });
    }
    // The focus stays in a field while parts above it come and go.
    w.focus(&host);
    for agent in [false, true] {
        w.update("the authentication", |s| {
            s.ws.editing().unwrap().set_agent(agent);
        });
        assert_eq!(w.rt.focused_key().as_deref(), Some(host.as_str()));
    }
}

#[test]
fn the_mcp_dialogs_bring_and_take_parts_at_once() {
    let dir = private_dir();
    let mut rt = runtime(dir.path(), vec![server("a", "Alpha", false)]);
    settle(&mut rt, |app| app.ws.mcp.snapshot.is_some());
    rt.set_viewport((1100., 2400.), 1.);
    rt.update(|s, tx| s.ws.open_mcp_server("a".into(), tx));
    settle(&mut rt, mcp::tests::idle);
    let mut w = Watch::new(rt, mcp::DIALOG);
    w.click(mcp::permissions::ADVANCED);
    for scope in [1, 0, 1] {
        w.click(&format!("{}/{scope}", mcp::permissions::FOLDERS));
    }
    for error in [Some("Couldn't read mcp.toml."), None] {
        w.update("a configuration error", |s| {
            s.ws.mcp.config_error = error.map(str::to_owned);
        });
    }
    let rule = vela_mcp_host::permissions::Rule::RemoteDeny;
    let field = mcp::permissions::rule_field_key(rule);
    for text in ["/srv/a", "/srv/b", "relative"] {
        w.focus(&field);
        w.press(Key::Text(text.into()));
        w.click(&mcp::permissions::rule_add_key(rule));
    }
    w.click(&mcp::permissions::rule_remove_key(rule, 0));
    // The question about the unsaved changes, and back.
    w.press(Key::Escape);
    w.click(mcp::CANCEL);
    w.press(Key::Escape);
    w.within = "root";
    w.rt.click(mcp::CONFIRM);
    w.rest();

    w.rt.update(|s, tx| s.ws.choose_mcp_preset(tx));
    w.rest();
    w.within = mcp::DIALOG;
    w.rt.update(|s, tx| s.ws.open_mcp_profile("development", true, tx));
    w.check("the profile chosen");
    w.click(mcp::permissions::PROFILE_ADVANCED);
    w.click(mcp::permissions::PROFILE_ADVANCED);
}
