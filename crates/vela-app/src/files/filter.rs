//! Typing over a file list filters it by name. The filter lives in the pane's
//! tree, so it goes with the folder it was typed over.

use std::{collections::HashMap, ops::Range, path::Path, sync::Arc};

use rune::{El, Ime, Key, KeyEvent, Tx, el, row, text};

use super::Pane;
use crate::{
    App,
    components::button,
    icons::{IconName, sized},
    theme::{Theme, type_},
    workspace::{Connection, Workspace},
};

pub struct Filter {
    text: String,
    /// `text` in lower case.
    needle: String,
    /// The folders opened or closed by hand since the text last changed. One
    /// opened shows all it holds.
    pub folders: HashMap<Arc<Path>, bool>,
}

impl Filter {
    /// None for an empty text, which hides nothing.
    pub fn new(text: &str) -> Option<Self> {
        (!text.is_empty()).then(|| Self {
            text: text.to_owned(),
            needle: text.to_lowercase(),
            folders: HashMap::new(),
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn needle(&self) -> &str {
        &self.needle
    }

    /// Where `name` first holds the text, whatever the case of either.
    pub fn found_in(&self, name: &str) -> Option<Range<usize>> {
        name.char_indices().find_map(|(start, _)| {
            let mut rest = self.needle.as_str();
            for (at, c) in name[start..].char_indices() {
                for c in c.to_lowercase() {
                    // A letter whose lower case is several can end the text early.
                    if !rest.is_empty() {
                        rest = rest.strip_prefix(c)?;
                    }
                }
                if rest.is_empty() {
                    return Some(start..start + at + c.len_utf8());
                }
            }
            None
        })
    }
}

/// The text a key types over the list. Space keeps what it does in a list.
fn typed(event: &KeyEvent) -> Option<&str> {
    let Key::Text(text) = &event.key else {
        return None;
    };
    let mods = event.mods;
    // Option types characters on macOS, and AltGr is Ctrl+Alt on Windows.
    let plain = !mods.cmd && !mods.ctrl && (!mods.alt || cfg!(target_os = "macos"));
    let alt_gr = cfg!(windows) && mods.ctrl && mods.alt;
    ((plain || alt_gr) && !mods.logo && typable(text)).then_some(text)
}

fn typable(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains(char::is_control)
}

impl Pane {
    pub fn set_filter(&mut self, text: &str, tx: &mut Tx) {
        self.marquee = None;
        self.expansion = None;
        self.tree.set_filter(text);
        self.check_copy_selection();
        self.scroll_to_cursor(tx);
        self.report_rows();
    }

    fn extend_filter(&mut self, typed: &str, tx: &mut Tx) {
        let text = self.tree.filter().map_or("", Filter::text).to_owned() + typed;
        self.set_filter(&text, tx);
    }

    /// The list's keys that write the filter.
    pub fn filter_key_event(&mut self, event: &KeyEvent, tx: &mut Tx) -> bool {
        if self.rename.is_some() {
            return false;
        }
        if let Some(text) = typed(event) {
            self.extend_filter(text, tx);
            return true;
        }
        let mods = event.mods;
        if event.key != Key::Backspace || mods.cmd || mods.ctrl || mods.alt || mods.logo {
            return false;
        }
        let Some(filter) = self.tree.filter() else {
            return false;
        };
        let mut text = filter.text().to_owned();
        text.pop();
        self.set_filter(&text, tx);
        true
    }

    /// Whether typing goes to the filter.
    fn filters(&self) -> bool {
        self.list_focused && self.rename.is_none() && self.menu.is_none()
    }
}

impl Workspace {
    /// What an input method composes and writes over a focused file list.
    pub fn filter_ime(&mut self, ime: &Ime, tx: &mut Tx) -> bool {
        let Some(id) = self.selected.as_ref() else {
            return false;
        };
        let Some(Connection::Connected { files, .. }) = self.connections.get_mut(id) else {
            return false;
        };
        let shown = files.left().id;
        let Some(pane) = files
            .panes_mut()
            .find(|pane| (pane.id == shown || !pane.left) && pane.filters())
        else {
            return false;
        };
        match ime {
            Ime::Preedit(text, ..) => pane.composing = text.clone(),
            Ime::Commit(text) => {
                pane.composing.clear();
                if typable(text) {
                    pane.extend_filter(text, tx);
                }
            }
            Ime::Disabled => pane.composing.clear(),
            _ => return false,
        }
        true
    }
}

/// Turns the input method on over a list without a filter yet, for dead keys
/// and scripts that need one. Its window opens at the bottom of the list, where
/// the bar comes.
pub fn input_method(pane: &Pane) -> Option<El> {
    (pane.filters() && !shown(pane)).then(|| {
        el().key("input-method")
            .pin(None, None, Some(0.), Some(8.))
            .size(1., type_::LINE)
            .transition(rune::Transition::none())
            .ime_cursor()
            .inert()
    })
}

fn shown(pane: &Pane) -> bool {
    pane.tree.filter().is_some() || !pane.composing.is_empty()
}

/// The typed text, between the list and the footer.
pub fn bar(pane: &Pane, t: &Theme) -> Option<El> {
    if !shown(pane) {
        return None;
    }
    let id = pane.id;
    let typed = pane.tree.filter().map_or("", Filter::text);
    let mut content = text(format!("{typed}{}", pane.composing))
        .key("text")
        .font(type_::BODY_MEDIUM)
        .color(t.text)
        .shrink()
        .min_w(0.)
        .truncate_head();
    if !pane.composing.is_empty() {
        content = content.text_decoration(rune::TextDecoration::underline(
            typed.len()..typed.len() + pane.composing.len(),
        ));
    }
    let mut bar = row()
        .key(format!("{}/filter", pane.key()))
        .role("status")
        .label(format!("Filter: {typed}"))
        .child_exit(rune::Transition::none())
        .transition(rune::Transition::none())
        .h(27.)
        .w_full()
        .items_center()
        .pl(8.)
        .pr(4.)
        .border_sides([1., 0., 0., 0.], t.border)
        .child(
            sized(IconName::Search, 14.)
                .key("icon")
                .color(t.secondary_text)
                .mr(6.),
        )
        .child(
            text("Find:")
                .key("label")
                .font(type_::BODY)
                .color(t.secondary_text)
                .mr(4.)
                .a11y_hidden(),
        )
        .child(content)
        .children(pane.filters().then(|| {
            el().key("caret")
                .ml(1.)
                .size(1., 14.)
                .fill(t.accent)
                .ime_cursor()
        }))
        .child(el().key("space").grow(1.))
        .child(
            button::tab_icon_button(
                format!("{}/filter-clear", pane.key()),
                "Clear Filter",
                IconName::Close,
                t,
            )
            .help("Clear Filter · Esc")
            .on_press(move |s: &mut App, tx: &mut Tx| {
                if let Some(pane) = s.ws.file_pane_mut(id) {
                    pane.composing.clear();
                    pane.set_filter("", tx);
                    tx.focus(pane.list_key(), false);
                }
            }),
        );
    if t.glassy {
        bar = bar.fill(t.content(t.panel));
    }
    Some(bar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_is_found_whatever_the_case_and_the_bytes() {
        let found = |text: &str, name: &str| Filter::new(text).unwrap().found_in(name);
        assert_eq!(found("NG", "nginx-ng"), Some(0..2));
        assert_eq!(found("aab", "aaab"), Some(1..4));
        assert_eq!(found("é", "CAFÉ.txt"), Some(3..5));
        assert_eq!(found("x", "İx"), Some(2..3));
        assert_eq!(found("z", "abc"), None);
        assert!(Filter::new("").is_none());
    }
}
