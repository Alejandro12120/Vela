//! The curated sidebar icons a server can show (user change a), stored by
//! id in `servers.toml` as `icon`. A missing or unknown id shows `server`.

use rune::{El, Icon, icon};

use crate::icons::svg;

/// The id saved when the user keeps the default.
pub const DEFAULT: &str = "server";

/// `(id, accessible name, icon)` in picker order.
pub static ALL: [(&str, &str, &Icon); 12] = [
    ("server", "Server", &svg::SERVER),
    ("monitor", "Monitor", &svg::MONITOR),
    ("database", "Database", &svg::DATABASE),
    ("cloud", "Cloud", &svg::CLOUD),
    ("container", "Container", &svg::CONTAINER),
    ("router", "Router", &svg::ROUTER),
    ("house", "House", &svg::HOUSE),
    ("laptop", "Laptop", &svg::LAPTOP),
    ("cpu", "Processor", &svg::CPU),
    ("globe", "Globe", &svg::GLOBE),
    ("hard-drive", "Hard Drive", &svg::HARD_DRIVE),
    ("terminal", "Terminal", &svg::TERMINAL),
];

/// The id to show for a stored value: known ids as they are, anything else
/// as the default.
pub fn resolve(id: Option<&str>) -> &'static str {
    id.and_then(|id| ALL.iter().find(|(known, ..)| *known == id))
        .map_or(DEFAULT, |(known, ..)| known)
}

pub fn glyph(id: Option<&str>) -> &'static Icon {
    let id = resolve(id);
    ALL.iter()
        .find(|(known, ..)| *known == id)
        .map_or(&svg::SERVER, |(_, _, icon)| icon)
}

pub fn name(id: Option<&str>) -> &'static str {
    let id = resolve(id);
    ALL.iter()
        .find(|(known, ..)| *known == id)
        .map_or("Server", |(_, name, _)| name)
}

/// The icon at `size` px.
pub fn view(id: Option<&str>, size: f32) -> El {
    icon(glyph(id), size)
}

/// The value to save: `None` for the default, so untouched servers keep a
/// file without the key.
pub fn stored(id: &str) -> Option<String> {
    (resolve(Some(id)) != DEFAULT).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_missing_ids_fall_back_to_server() {
        assert_eq!(resolve(None), "server");
        assert_eq!(resolve(Some("toaster")), "server");
        assert_eq!(resolve(Some("database")), "database");
        assert_eq!(name(Some("hard-drive")), "Hard Drive");
        assert_eq!(stored("server"), None);
        assert_eq!(stored("toaster"), None);
        assert_eq!(stored("cloud").as_deref(), Some("cloud"));
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<_> = ALL.iter().map(|(id, ..)| *id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ALL.len());
    }
}
