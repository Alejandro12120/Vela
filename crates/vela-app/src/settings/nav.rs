//! The Settings sections, the nav column with its search and the panel's
//! measurements.

use rune::{Color, El, Key, Transition, Tx, col, el, row, text};

use super::{KEY, field, focused_field};
use crate::{
    App,
    components::text_input::{self, Edits as _},
    icons::{IconName, sized},
    theme::{Theme, type_},
    workspace::Workspace,
};

const PANEL_MAX_WIDTH: f32 = 960.;
const PANEL_MAX_HEIGHT: f32 = 680.;
pub const PANEL_MARGIN: f32 = 24.;
pub const PANEL_RADIUS: f32 = 12.;
/// Corner radius inside the panel's 1 px border, for the nav column's fill.
const PANEL_INNER_RADIUS: f32 = PANEL_RADIUS - 1.;
const NARROW_PANEL: f32 = 720.;
const NAV_WIDTH: f32 = 208.;
const NAV_WIDTH_NARROW: f32 = 168.;
const PAGE_PADDING: f32 = 28.;
const PAGE_MAX_WIDTH: f32 = 680.;
const THREE_COLUMNS: f32 = 560.;

pub const SEARCH: &str = "settings/search";
pub const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

pub fn item_key(section: Section) -> String {
    format!("settings/nav/{}", section.title())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Appearance,
    Interface,
    Agent,
    Editor,
    Terminal,
    Updates,
    Mcp,
    Statistics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavGroup {
    Top,
    Connections,
    Agents,
    Footer,
}

impl NavGroup {
    fn header(self) -> Option<&'static str> {
        match self {
            Self::Connections => Some("Connections"),
            Self::Agents => Some("Agents"),
            Self::Top | Self::Footer => None,
        }
    }
}

impl Section {
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Interface,
        Self::Agent,
        Self::Editor,
        Self::Terminal,
        Self::Mcp,
        Self::Statistics,
        Self::Updates,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Interface => "Interface",
            Self::Agent => "SSH Agent",
            Self::Editor => "Editor",
            Self::Terminal => "Terminal",
            Self::Updates => "Updates",
            Self::Mcp => "MCP",
            Self::Statistics => "Statistics",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Appearance => IconName::Palette,
            Self::Interface => IconName::Monitor,
            Self::Agent => IconName::Key,
            Self::Editor => IconName::Pencil,
            Self::Terminal => IconName::SquareTerminal,
            Self::Updates => IconName::CircleArrowDown,
            Self::Mcp => IconName::Plug,
            Self::Statistics => IconName::Activity,
        }
    }

    pub fn group(self) -> NavGroup {
        match self {
            Self::Appearance | Self::Interface => NavGroup::Top,
            Self::Agent | Self::Editor | Self::Terminal => NavGroup::Connections,
            Self::Mcp => NavGroup::Agents,
            // About Vela itself rather than a preference: pinned with Updates.
            Self::Statistics | Self::Updates => NavGroup::Footer,
        }
    }

    /// Words that find the section besides its title: its row labels and the
    /// terms people use for them.
    fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Appearance => &[
                "color scheme",
                "themes",
                "theme",
                "light",
                "dark",
                "system",
                "create theme",
                "add theme",
                "duplicate theme",
            ],
            Self::Interface => &[
                "frosted glass",
                "glass",
                "opacity",
                "transparency",
                "blur",
                "sidebar and header",
                "file lists and terminal",
            ],
            Self::Agent => &["ssh agent", "agent", "socket", "bitwarden", "keys"],
            Self::Editor => &[
                "open remote files with",
                "edit copies",
                "editor",
                "clear",
                "uploads",
            ],
            Self::Terminal => &[
                "external terminal",
                "configuration source",
                "configuration file",
                "font size",
                "copy on select",
                "font",
                "colors",
                "kitty",
                "ghostty",
                "reload",
            ],
            Self::Updates => &[
                "current version",
                "include prereleases",
                "update",
                "updates",
                "version",
                "prerelease",
            ],
            Self::Mcp => &[
                "connected agents",
                "connect agents",
                "local mcp server",
                "when vela is closed",
                "approval timeout",
                "hide server addresses",
                "share active folder",
                "rollback backups",
                "behavior and privacy",
                "permission profiles",
                "advanced",
                "model context protocol",
            ],
            Self::Statistics => &[
                "statistics",
                "cpu",
                "ram",
                "memory",
                "usage",
                "performance",
                "processes",
            ],
        }
    }

    pub fn matches(self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.title().to_lowercase().contains(&query)
            || self
                .keywords()
                .iter()
                .any(|keyword| keyword.contains(&query))
    }

    /// Resolves the `VELA_DEV_SETTINGS` request that names a section.
    pub fn from_dev(request: &str) -> Option<Self> {
        Some(match request {
            "appearance" | "focus-moon" | "create" | "create:terminal" | "create:contrast"
            | "create:dark" => Self::Appearance,
            "interface" => Self::Interface,
            "agent" => Self::Agent,
            "editor" => Self::Editor,
            "terminal" | "terminal-menu" | "terminal-config-menu" => Self::Terminal,
            "updates" => Self::Updates,
            "mcp" => Self::Mcp,
            "statistics" => Self::Statistics,
            other
                if other.starts_with("editor:")
                    || other.starts_with("picker:")
                    || other.starts_with("delete:") =>
            {
                Self::Appearance
            }
            _ => return None,
        })
    }
}

/// The sections whose title or keywords contain the query, in nav order.
pub fn visible_sections(query: &str) -> Vec<Section> {
    Section::ALL
        .into_iter()
        .filter(|section| section.matches(query))
        .collect()
}

/// Panel, nav and page measurements for one window size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub panel_width: f32,
    pub panel_height: f32,
    pub nav_width: f32,
    pub columns: usize,
}

impl Layout {
    pub fn new(window_width: f32, window_height: f32) -> Self {
        let panel_width = (window_width - 2. * PANEL_MARGIN).clamp(0., PANEL_MAX_WIDTH);
        let panel_height = (window_height - 2. * PANEL_MARGIN).clamp(0., PANEL_MAX_HEIGHT);
        let nav_width = if panel_width < NARROW_PANEL {
            NAV_WIDTH_NARROW
        } else {
            NAV_WIDTH
        };
        // One pixel for the nav column's right border.
        let content = (panel_width - nav_width - 1.).max(0.);
        let inner = (content - 2. * PAGE_PADDING).clamp(0., PAGE_MAX_WIDTH);
        Self {
            panel_width,
            panel_height,
            nav_width,
            columns: if inner >= THREE_COLUMNS { 3 } else { 2 },
        }
    }
}

impl Workspace {
    /// Arrow keys in the nav, or from the search field when `from` is `None`.
    /// They select as they move; Up from the first item reaches the search.
    fn move_in_settings_nav(&mut self, from: Option<Section>, key: &Key, tx: &mut Tx) -> bool {
        let visible = visible_sections(&self.settings_page.search.text);
        if visible.is_empty() {
            return false;
        }
        let current = from.and_then(|from| visible.iter().position(|item| *item == from));
        let next = match (key, current) {
            (Key::Down, None) | (Key::Home, _) => 0,
            (Key::Down, Some(index)) => (index + 1).min(visible.len() - 1),
            (Key::Up, Some(0)) => {
                tx.focus(SEARCH, true);
                return true;
            }
            (Key::Up, Some(index)) => index - 1,
            (Key::Up, None) | (Key::End, _) => visible.len() - 1,
            _ => return false,
        };
        self.select_settings_section(visible[next], tx);
        tx.focus(item_key(visible[next]), true);
        true
    }
}

pub fn view(ws: &Workspace, layout: Layout, t: &Theme) -> El {
    let page = &ws.settings_page;
    let visible = visible_sections(&page.search.text);
    let search = el()
        .w_full()
        .child(
            focused_field(
                text_input::field(
                    SEARCH,
                    "Search Settings",
                    &page.search,
                    "Search",
                    false,
                    page.focused.as_deref() == Some(SEARCH),
                    t,
                ),
                SEARCH,
            )
            .w_full()
            .pl(30.)
            .edits(|s: &mut App| Some(&mut s.ws.settings_page.search))
            .on_input_key(|s: &mut App, event, tx: &mut Tx| match event.key {
                Key::Enter => {
                    let first = visible_sections(&s.ws.settings_page.search.text)
                        .first()
                        .copied();
                    if let Some(first) = first {
                        s.ws.select_settings_section(first, tx);
                    }
                    first.is_some()
                }
                Key::Down => {
                    s.ws.move_in_settings_nav(None, &Key::Down, tx);
                    true
                }
                _ => false,
            }),
        )
        .child(
            el().absolute(9., 8.)
                .inert()
                .child(sized(IconName::Search, 14.).color(t.secondary_text)),
        );

    let items = |group: NavGroup| -> Vec<El> {
        visible
            .iter()
            .filter(|section| section.group() == group)
            .map(|&section| item(section, section == page.section, layout, t))
            .collect()
    };
    let mut list = col()
        .key("settings/nav")
        .role("tablist")
        .label("Settings sections")
        .child_exit(Transition::none())
        .orientation(rune::Orientation::Vertical)
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .scroll(rune::ScrollSpec::default());
    // The search hides sections and whole groups. What stays keeps its key, and
    // so its focus; what goes leaves at once, so it never fades over the rest.
    for (key, group) in [
        ("settings/nav/top", NavGroup::Top),
        ("settings/nav/connections", NavGroup::Connections),
        ("settings/nav/agents", NavGroup::Agents),
    ] {
        let items = items(group);
        if items.is_empty() {
            continue;
        }
        list = list.child(
            col()
                .key(key)
                .child_exit(Transition::none())
                .w_full()
                .gap(2.)
                .children(group.header().map(|header| {
                    el().key(format!("{key}/header"))
                        .px(8.)
                        .pt(12.)
                        .pb(4.)
                        .child(
                            text(header)
                                .font(type_::META_MEDIUM)
                                .color(t.secondary_text),
                        )
                }))
                .children(items),
        );
    }
    if visible.is_empty() {
        list = list.child(
            el().key("settings/no-match")
                .px(8.)
                .py(12.)
                .child(field::note("No matching settings", t)),
        );
    }
    list = list.child(el().key("settings/nav/space").grow(1.).min_h(8.));
    let footer = items(NavGroup::Footer);
    if !footer.is_empty() {
        list = list.child(
            col()
                .key("settings/nav/footer")
                .child_exit(Transition::none())
                .w_full()
                .gap(2.)
                .pt(8.)
                .border_sides([1., 0., 0., 0.], t.border)
                .border_layout()
                .children(footer),
        );
    }
    col()
        .key(format!("{KEY}/nav-column"))
        .w(layout.nav_width)
        .h_full()
        .gap(8.)
        .padding(8.)
        .corners([PANEL_INNER_RADIUS, 0., 0., PANEL_INNER_RADIUS])
        .border_sides([0., 1., 0., 0.], t.border)
        .border_layout()
        .fill(t.sidebar)
        .child(search)
        .child(list)
}

fn item(section: Section, selected: bool, layout: Layout, t: &Theme) -> El {
    let (ink, icon_color) = if selected {
        (t.text, t.text)
    } else {
        (t.secondary_text, t.secondary_text)
    };
    let item = row()
        .key(item_key(section))
        .role("tab")
        .label(section.title())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(30.)
        .px(7.)
        .gap(8.)
        .items_center()
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .border_layout()
        .focus_border(t.accent)
        .no_focus_ring()
        .child(sized(section.icon(), 16.).color(icon_color))
        .child(
            text(section.title())
                .font(type_::BODY)
                .color(ink)
                .grow(1.)
                .shrink()
                .truncate()
                .a11y_hidden(),
        )
        .children(
            (section == Section::Updates && layout.nav_width >= NAV_WIDTH)
                .then(|| text(VERSION).font(type_::META).color(t.secondary_text)),
        )
        .on_press(move |s: &mut App, tx: &mut Tx| s.ws.select_settings_section(section, tx))
        .on_key(move |s: &mut App, event, tx: &mut Tx| {
            matches!(event.key, Key::Up | Key::Down | Key::Home | Key::End)
                && s.ws.move_in_settings_nav(Some(section), &event.key, tx)
        });
    if selected {
        item.fill(t.selection)
    } else {
        item.hover_fill(t.hover)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_shows_every_section() {
        assert_eq!(visible_sections("").len(), Section::ALL.len());
        assert_eq!(visible_sections("   ").len(), Section::ALL.len());
    }

    #[test]
    fn matching_ignores_case_and_surrounding_space() {
        assert_eq!(
            visible_sections("  TERMINAL "),
            [Section::Interface, Section::Terminal]
        );
        assert_eq!(visible_sections("MCP"), [Section::Mcp]);
    }

    #[test]
    fn row_labels_find_their_section() {
        assert_eq!(visible_sections("font"), [Section::Terminal]);
        assert_eq!(visible_sections("opacity"), [Section::Interface]);
        assert_eq!(visible_sections("socket"), [Section::Agent]);
        assert_eq!(visible_sections("prereleases"), [Section::Updates]);
        assert_eq!(visible_sections("approval timeout"), [Section::Mcp]);
        assert_eq!(visible_sections("edit copies"), [Section::Editor]);
        for query in ["cpu", "RAM", "memory", "usage", "performance", "statistics"] {
            assert_eq!(visible_sections(query), [Section::Statistics]);
        }
        assert!(visible_sections("zzz").is_empty());
    }

    #[test]
    fn nav_order_matches_the_groups() {
        let groups: Vec<_> = Section::ALL.iter().map(|section| section.group()).collect();
        assert_eq!(
            groups,
            [
                NavGroup::Top,
                NavGroup::Top,
                NavGroup::Connections,
                NavGroup::Connections,
                NavGroup::Connections,
                NavGroup::Agents,
                NavGroup::Footer,
                NavGroup::Footer,
            ]
        );
    }

    #[test]
    fn nav_index_follows_the_enum() {
        for (index, section) in [
            Section::Appearance,
            Section::Interface,
            Section::Agent,
            Section::Editor,
            Section::Terminal,
            Section::Updates,
            Section::Mcp,
            Section::Statistics,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(section as usize, index);
        }
    }

    #[test]
    fn layout_shrinks_the_nav_and_columns_in_narrow_windows() {
        let wide = Layout::new(1280., 800.);
        assert_eq!(wide.panel_width, 960.);
        assert_eq!(wide.panel_height, 680.);
        assert_eq!(wide.nav_width, 208.);
        assert_eq!(wide.columns, 3);
        let narrow = Layout::new(640., 700.);
        assert_eq!(narrow.panel_width, 592.);
        assert_eq!(narrow.nav_width, 168.);
        assert_eq!(narrow.columns, 2);
    }

    #[test]
    fn dev_requests_name_their_section() {
        assert_eq!(Section::from_dev("terminal-menu"), Some(Section::Terminal));
        assert_eq!(
            Section::from_dev("picker:accent"),
            Some(Section::Appearance)
        );
        assert_eq!(Section::from_dev("statistics"), Some(Section::Statistics));
        assert_eq!(Section::from_dev("nothing"), None);
    }
}
