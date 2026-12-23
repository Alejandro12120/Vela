//! Finding a server by what the user types, for the sidebar and the palette.

use vela_core::config::Server;

/// The words of a search. A server matches when each of them is in its name or
/// its `user@host`, in any case and order.
#[derive(Default)]
pub struct ServerQuery(Vec<String>);

impl ServerQuery {
    pub fn new(text: &str) -> Self {
        Self(text.split_whitespace().map(str::to_lowercase).collect())
    }

    /// Nothing typed: every server matches.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, server: &Server) -> bool {
        if self.is_empty() {
            return true;
        }
        let name = server.display_name().to_lowercase();
        let endpoint = format!("{}@{}", server.user, server.host).to_lowercase();
        self.0
            .iter()
            .all(|word| name.contains(word) || endpoint.contains(word))
    }
}

#[cfg(test)]
mod tests {
    use super::ServerQuery;
    use crate::tests::server;

    #[test]
    fn every_word_is_in_the_name_the_user_or_the_host() {
        // ana@web-1.example
        let server = server("web-1", "Ñandú Shop", false);
        for (query, found) in [
            ("", true),
            ("  ", true),
            ("shop", true),
            ("ÑAND", true),
            ("ana@web", true),
            ("web-1.ex", true),
            ("example shop", true),
            ("shop db", false),
            ("shopweb", false),
        ] {
            assert_eq!(ServerQuery::new(query).matches(&server), found, "{query:?}");
        }
    }
}
