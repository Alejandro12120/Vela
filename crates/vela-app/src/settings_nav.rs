//! The Settings modal: the section model, the nav column with its search and
//! the animated shell around the selected page.

use super::*;

use crate::components::{modal, motion};

const PANEL_MAX_WIDTH: f32 = 960.;
const PANEL_MAX_HEIGHT: f32 = 680.;
const PANEL_MARGIN: f32 = 24.;
const PANEL_RADIUS: f32 = 12.;
/// Corner radius inside the panel's 1 px border. `overflow_hidden` clips to
/// the rectangle, so children that paint a background at a panel corner round
/// it themselves.
const PANEL_INNER_RADIUS: f32 = PANEL_RADIUS - 1.;
const NARROW_PANEL: f32 = 720.;
const NAV_WIDTH: f32 = 208.;
const NAV_WIDTH_NARROW: f32 = 168.;
const PAGE_PADDING: f32 = 28.;
const PAGE_MAX_WIDTH: f32 = 680.;
const THREE_COLUMNS: f32 = 560.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::workspace) enum SettingsSection {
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
pub(super) enum NavGroup {
    Top,
    Connections,
    Agents,
    Footer,
}

impl NavGroup {
    const ALL: [Self; 4] = [Self::Top, Self::Connections, Self::Agents, Self::Footer];

    fn header(self) -> Option<&'static str> {
        match self {
            Self::Connections => Some("Connections"),
            Self::Agents => Some("Agents"),
            Self::Top | Self::Footer => None,
        }
    }
}

impl SettingsSection {
    pub(super) const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Interface,
        Self::Agent,
        Self::Editor,
        Self::Terminal,
        Self::Mcp,
        Self::Statistics,
        Self::Updates,
    ];

    pub(super) fn title(self) -> &'static str {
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

    fn group(self) -> NavGroup {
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

    pub(super) fn matches(self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || self.title().to_lowercase().contains(&query)
            || self
                .keywords()
                .iter()
                .any(|keyword| keyword.contains(&query))
    }

    /// Resolves the `VELA_DEV_SETTINGS` request that names a section.
    pub(super) fn from_dev(request: &str) -> Option<Self> {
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
pub(super) fn visible_sections(query: &str) -> Vec<SettingsSection> {
    SettingsSection::ALL
        .into_iter()
        .filter(|section| section.matches(query))
        .collect()
}

/// Panel, nav and page measurements for one window size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub(super) panel_width: f32,
    pub(super) panel_height: f32,
    pub(super) nav_width: f32,
    pub(super) columns: usize,
}

impl Layout {
    pub(super) fn new(window_width: f32, window_height: f32) -> Self {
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
    pub(super) fn settings_query(&self, cx: &gpui::App) -> String {
        self.settings_page.search.read(cx).value().to_owned()
    }

    pub(in crate::workspace) fn select_settings_section(
        &mut self,
        section: SettingsSection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_page.section == section {
            return;
        }
        self.settings_page.section = section;
        self.settings_page.section_switched = true;
        self.settings_page.section_generation += 1;
        self.settings_page.editor_menu_pending = false;
        // The menu belongs to the page that just went away.
        self.settings_page.settings_menu = None;
        self.settings_page.scroll.set_offset(point(px(0.), px(0.)));
        self.sync_statistics(cx);
        cx.notify();
    }

    /// Escape in the search field: clears the query before Settings closes.
    pub(in crate::workspace) fn clear_settings_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let search = self.settings_page.search.clone();
        let focused = search.read(cx).focus_handle(cx).is_focused(window);
        if !focused || search.read(cx).value().is_empty() {
            return false;
        }
        search.update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
        true
    }

    /// A click on the backdrop closes the innermost open layer first.
    fn dismiss_settings_layer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The menu or color picker already closed on this very press.
        if std::mem::take(&mut self.settings_page.pointer_consumed) {
            return;
        }
        if self.close_mcp_settings_popup(window, cx) {
            return;
        }
        if self
            .settings_page
            .settings_menu
            .as_ref()
            .is_some_and(|menu| !menu.closing)
        {
            self.close_settings_menu(true, window, cx);
            return;
        }
        if !self.dismiss_theme_editor(window, cx) {
            self.close_settings(window, cx);
        }
    }

    fn settings_tab(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .settings_page
            .settings_menu
            .as_ref()
            .is_some_and(|menu| !menu.closing)
        {
            // Tab dismisses the menu and leaves focus on its trigger.
            self.close_settings_menu(true, window, cx);
            return;
        }
        let scope = self.settings_page.focus.clone();
        let last = self.settings_page.last.clone();
        if backwards {
            window.focus_prev(cx);
            if !scope.contains_focused(window, cx) {
                last.focus(window, cx);
                window.focus_prev(cx);
            }
        } else {
            window.focus_next(cx);
            if !scope.contains_focused(window, cx) {
                scope.focus(window, cx);
                window.focus_next(cx);
            }
        }
    }

    fn move_in_settings_nav(
        &mut self,
        from: Option<SettingsSection>,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let query = self.settings_query(cx);
        let visible = visible_sections(&query);
        if visible.is_empty() {
            return false;
        }
        let current = from.and_then(|from| visible.iter().position(|item| *item == from));
        let next = match (key, current) {
            ("down", None) | ("home", _) => 0,
            ("down", Some(index)) => (index + 1).min(visible.len() - 1),
            ("up", Some(0)) => {
                let search = self.settings_page.search.read(cx).focus_handle(cx);
                search.focus(window, cx);
                return true;
            }
            ("up", Some(index)) => index - 1,
            ("up", None) | ("end", _) => visible.len() - 1,
            _ => return false,
        };
        let section = visible[next];
        self.select_settings_section(section, window, cx);
        self.settings_page.nav[section as usize].focus(window, cx);
        true
    }

    pub(in crate::workspace) fn render_settings_modal(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings_page.is_visible() {
            return None;
        }
        // Rendering resolves any press that a layer handled on its own.
        self.settings_page.pointer_consumed = false;
        let appearance = cx.global::<Appearance>();
        for theme in &appearance.themes {
            if !self.settings_page.themes.contains_key(&theme.id) {
                self.settings_page
                    .themes
                    .insert(theme.id.clone(), ThemeCardFocus::new(cx));
            }
        }
        if self.settings_page.themes.len() != cx.global::<Appearance>().themes.len() {
            let appearance = cx.global::<Appearance>();
            self.settings_page
                .themes
                .retain(|id, _| appearance.themes.iter().any(|theme| &theme.id == id));
        }

        let open = self.settings_page.is_open();
        let opening = self.settings_page.is_opening();
        let closing = self.settings_page.is_closing();
        let generation = self.settings_page.transition_generation();
        let viewport = window.viewport_size();
        let layout = Layout::new(
            viewport.width.as_f32(),
            viewport.height.as_f32() - super::super::titlebar_height(window).as_f32(),
        );
        let section = self.settings_page.section;
        let query = self.settings_query(cx);

        let page = match section {
            SettingsSection::Appearance => self.appearance_section(theme, layout.columns, cx),
            SettingsSection::Interface => self.render_interface(theme, cx),
            SettingsSection::Agent => self.agent_section(theme, cx),
            SettingsSection::Editor => self.editor_section(theme, cx),
            SettingsSection::Terminal => self.terminal_section(theme, window, cx),
            SettingsSection::Updates => self.updates_section(theme, cx),
            SettingsSection::Mcp => self.mcp_section(theme, cx),
            SettingsSection::Statistics => self.statistics_section(theme),
        };
        let page = if self.settings_page.section_switched && !cx.reduce_motion() {
            motion::appear(
                page,
                ("settings-section", self.settings_page.section_generation),
                4.,
                motion::FAST,
            )
            .into_any_element()
        } else {
            page.into_any_element()
        };

        let nav = self.settings_nav(theme, layout, &query, cx);
        let content = self.settings_content(theme, section, page, cx);

        let overlay = theme.overlay;
        let backdrop = div().absolute().inset_0().when(open, |backdrop| {
            backdrop.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.dismiss_settings_layer(window, cx);
                }),
            )
        });
        let backdrop = if opening {
            backdrop
                .with_animation(
                    ("settings-backdrop-open", generation),
                    Animation::new(motion::BASE).with_easing(ease_out_quint()),
                    move |backdrop, t| backdrop.bg(overlay.opacity(t)),
                )
                .into_any_element()
        } else if closing {
            backdrop
                .with_animation(
                    ("settings-backdrop-close", generation),
                    Animation::new(motion::FAST).with_easing(ease_out_quint()),
                    move |backdrop, t| backdrop.bg(overlay.opacity(1. - t)),
                )
                .into_any_element()
        } else {
            backdrop.bg(overlay).into_any_element()
        };

        let panel = div()
            .id("settings-modal")
            .debug_selector(|| "settings-modal".into())
            .role(Role::Dialog)
            .aria_label("Settings")
            .tab_index(-1)
            .tab_group()
            .tab_stop(false)
            .track_focus(&self.settings_page.focus)
            .key_context("SettingsModal")
            .on_action(cx.listener(|this, _: &modal::Next, window, cx| {
                this.settings_tab(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &modal::Previous, window, cx| {
                this.settings_tab(true, window, cx);
            }))
            .relative()
            .flex()
            .flex_none()
            .w(px(layout.panel_width))
            .h(px(layout.panel_height))
            .overflow_hidden()
            .rounded(px(PANEL_RADIUS))
            .border_1()
            .border_color(theme.border)
            .bg(theme.raised)
            .shadow(vec![gpui::BoxShadow {
                color: theme.overlay,
                inset: false,
                offset: point(px(0.), px(8.)),
                blur_radius: px(32.),
                spread_radius: px(0.),
            }])
            .when(open, |panel| panel.occlude())
            .child(nav)
            .child(content)
            .children(self.render_theme_editor(theme, layout.panel_width, window, cx))
            .children(self.render_picker(theme, cx))
            .child(
                div()
                    .size(px(0.))
                    .track_focus(&self.settings_page.last)
                    .flex_none(),
            );
        let panel = if opening {
            motion::appear(panel, ("settings-open", generation), 12., motion::BASE)
                .into_any_element()
        } else if closing {
            panel
                .with_animation(
                    ("settings-close", generation),
                    Animation::new(motion::FAST).with_easing(ease_out_quint()),
                    |panel, t| panel.opacity(1. - t).relative().top(px(6. * t)),
                )
                .into_any_element()
        } else {
            panel.into_any_element()
        };

        Some(
            div()
                .absolute()
                .inset_0()
                .p(px(PANEL_MARGIN))
                .flex()
                .items_center()
                .justify_center()
                .when(open, |layer| layer.occlude())
                .child(backdrop)
                .child(panel)
                .into_any_element(),
        )
    }

    fn settings_nav(&self, theme: Theme, layout: Layout, query: &str, cx: &Context<Self>) -> Div {
        let visible = visible_sections(query);
        let selected = self.settings_page.section;
        let search = div()
            .relative()
            .flex_none()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => {
                        let query = this.settings_query(cx);
                        if let Some(first) = visible_sections(&query).first().copied() {
                            cx.stop_propagation();
                            this.select_settings_section(first, window, cx);
                        }
                    }
                    "down" => {
                        cx.stop_propagation();
                        this.move_in_settings_nav(None, "down", window, cx);
                    }
                    _ => {}
                }
            }))
            .child(self.settings_page.search.clone())
            .child(
                icon(IconName::Search)
                    .absolute()
                    .left(px(9.))
                    .top(px(8.))
                    .size(px(14.))
                    .text_color(theme.secondary_text),
            );

        let mut list = div()
            .id("settings-nav-scroll")
            .role(Role::TabList)
            .aria_label("Settings sections")
            .aria_orientation(gpui::Orientation::Vertical)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        let mut any = false;
        for group in NavGroup::ALL {
            if group == NavGroup::Footer {
                continue;
            }
            let items: Vec<_> = visible
                .iter()
                .copied()
                .filter(|section| section.group() == group)
                .collect();
            if items.is_empty() {
                continue;
            }
            any = true;
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(2.))
                    .when_some(group.header(), |block, header| {
                        block.child(
                            div()
                                .px(px(8.))
                                .pt(px(12.))
                                .pb(px(4.))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.secondary_text)
                                .child(header),
                        )
                    })
                    .children(items.into_iter().map(|section| {
                        self.nav_item(section, section == selected, layout, theme, cx)
                    })),
            );
        }
        let footer: Vec<_> = visible
            .iter()
            .copied()
            .filter(|section| section.group() == NavGroup::Footer)
            .collect();
        if !footer.is_empty() {
            any = true;
        }
        if !any {
            list = list.child(
                div()
                    .debug_selector(|| "settings-no-match".into())
                    .px(px(8.))
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child("No matching settings"),
            );
        }
        list = list.child(div().flex_1().min_h(px(8.)));
        if !footer.is_empty() {
            list = list.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(theme.border)
                    .children(footer.into_iter().map(|section| {
                        self.nav_item(section, section == selected, layout, theme, cx)
                    })),
            );
        }

        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(8.))
            .w(px(layout.nav_width))
            .h_full()
            .p(px(8.))
            .rounded_tl(px(PANEL_INNER_RADIUS))
            .rounded_bl(px(PANEL_INNER_RADIUS))
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(search)
            .child(list)
    }

    fn nav_item(
        &self,
        section: SettingsSection,
        selected: bool,
        layout: Layout,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let focus = self.settings_page.nav[section as usize].clone();
        let version = (section == SettingsSection::Updates && layout.nav_width >= NAV_WIDTH)
            .then_some(concat!("v", env!("CARGO_PKG_VERSION")));
        div()
            .id(("settings-nav", section as usize))
            .debug_selector(move || format!("settings-nav-{}", section.title()))
            .role(Role::Tab)
            .aria_label(section.title())
            .aria_selected(selected)
            .tab_index(0)
            .track_focus(&focus)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(30.))
            .px(px(7.))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .text_size(px(13.))
            .cursor_pointer()
            .when(selected, |item| {
                item.bg(theme.selection).text_color(theme.text)
            })
            .when(!selected, |item| {
                item.text_color(theme.secondary_text)
                    .hover(move |style| style.bg(theme.hover))
            })
            .focus_visible(move |style| style.border_color(theme.accent))
            .child(
                icon(section.icon())
                    .size(px(16.))
                    .flex_none()
                    .text_color(if selected {
                        theme.text
                    } else {
                        theme.secondary_text
                    }),
            )
            .child(div().flex_1().min_w_0().truncate().child(section.title()))
            .children(version.map(|version| {
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(theme.secondary_text)
                    .child(version)
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_settings_section(section, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if matches!(key, "up" | "down" | "home" | "end")
                    && this.move_in_settings_nav(Some(section), key, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
    }

    fn settings_content(
        &self,
        theme: Theme,
        section: SettingsSection,
        page: AnyElement,
        cx: &Context<Self>,
    ) -> Div {
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(48.))
            .px(px(20.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(theme.secondary_text)
                    .child("Settings")
                    .child("/")
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(section.title()),
                    ),
            )
            .child(
                ghost_icon_button(
                    "settings-close",
                    "Close Settings",
                    IconName::Close,
                    theme,
                    cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                )
                .tooltip(crate::context_menu::tooltip("Close Settings")),
            );

        let viewport = self.settings_page.settings_viewport.clone();
        let picker = self
            .settings_page
            .settings_menu
            .as_ref()
            .filter(|menu| !menu.closing)
            .map(|menu| menu.picker);
        let weak = cx.weak_entity();
        let measure = canvas(
            move |rect, window, cx| {
                if viewport.replace(Some(rect)) != Some(rect)
                    && let Some(picker) = picker
                {
                    let weak = weak.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.update_settings_menu_placement(picker, window, cx);
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let body = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(measure)
            .child(
                div()
                    .id("settings-scroll")
                    .role(Role::TabPanel)
                    .aria_label(section.title())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex_col()
                    .items_center()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings_page.scroll)
                    .child(page),
            )
            .child(modal::scroll_indicator(
                &self.settings_page.scroll,
                theme,
                false,
            ));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_shows_every_section() {
        assert_eq!(visible_sections("").len(), SettingsSection::ALL.len());
        assert_eq!(visible_sections("   ").len(), SettingsSection::ALL.len());
    }

    #[test]
    fn matching_ignores_case_and_surrounding_space() {
        assert_eq!(
            visible_sections("  TERMINAL "),
            [SettingsSection::Interface, SettingsSection::Terminal]
        );
        assert_eq!(visible_sections("MCP"), [SettingsSection::Mcp]);
    }

    #[test]
    fn row_labels_find_their_section() {
        assert_eq!(visible_sections("font"), [SettingsSection::Terminal]);
        assert_eq!(visible_sections("opacity"), [SettingsSection::Interface]);
        assert_eq!(visible_sections("socket"), [SettingsSection::Agent]);
        assert_eq!(visible_sections("prereleases"), [SettingsSection::Updates]);
        assert_eq!(visible_sections("approval timeout"), [SettingsSection::Mcp]);
        assert_eq!(visible_sections("edit copies"), [SettingsSection::Editor]);
        for query in ["cpu", "RAM", "memory", "usage", "performance", "statistics"] {
            assert_eq!(visible_sections(query), [SettingsSection::Statistics]);
        }
        assert!(visible_sections("zzz").is_empty());
    }

    #[test]
    fn nav_order_matches_the_groups() {
        let groups: Vec<_> = SettingsSection::ALL
            .iter()
            .map(|section| section.group())
            .collect();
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
            SettingsSection::Appearance,
            SettingsSection::Interface,
            SettingsSection::Agent,
            SettingsSection::Editor,
            SettingsSection::Terminal,
            SettingsSection::Updates,
            SettingsSection::Mcp,
            SettingsSection::Statistics,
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
        assert_eq!(
            SettingsSection::from_dev("terminal-menu"),
            Some(SettingsSection::Terminal)
        );
        assert_eq!(
            SettingsSection::from_dev("picker:accent"),
            Some(SettingsSection::Appearance)
        );
        assert_eq!(
            SettingsSection::from_dev("statistics"),
            Some(SettingsSection::Statistics)
        );
        assert_eq!(SettingsSection::from_dev("nothing"), None);
    }
}
