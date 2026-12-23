//! Typing over a file list filters it by name. The filter lives in the pane's
//! tree, so it goes with the folder it was typed over.

use std::{collections::HashMap, ops::Range, path::Path, sync::Arc};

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
