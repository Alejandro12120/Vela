//! Settings → Interface: frosted glass and its two opacity sliders, as
//! GPUI's `glass_settings.rs`. Moving a slider previews live; settings.toml
//! is written when the drag ends.

use rune::{El, Phase, Tx, el, row, text};
use vela_core::appearance::Glass;

use super::field::{group, note, row_with, section};
use crate::{
    App,
    components::{slider, switch::switch},
    theme::{Theme, type_},
    workspace::Workspace,
};

pub const ENABLED: &str = "settings/glass-enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    Chrome,
    Content,
}

impl Zone {
    pub fn key(self) -> &'static str {
        match self {
            Self::Chrome => "settings/glass-chrome",
            Self::Content => "settings/glass-content",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Sidebar and Header",
            Self::Content => "File Lists and Terminal",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Chrome => "How much of the desktop shows through the sidebar and headers.",
            Self::Content => "How much of the desktop shows through file lists and terminals.",
        }
    }

    fn value(self, glass: Glass) -> u8 {
        match self {
            Self::Chrome => glass.chrome,
            Self::Content => glass.content,
        }
    }

    fn set(self, glass: &mut Glass, value: u8) {
        match self {
            Self::Chrome => glass.chrome = value,
            Self::Content => glass.content = value,
        }
    }
}

impl Workspace {
    pub fn toggle_glass(&mut self) {
        if self.settings_page.busy || self.settings_page.glass_drag.is_some() {
            return;
        }
        let mut glass = self.appearance.glass();
        glass.enabled = !glass.enabled;
        self.appearance.glass_preview = Some(glass);
        self.save_glass();
    }

    fn update_glass_slider(&mut self, zone: Zone, value: u8) {
        let mut glass = self.appearance.glass();
        if zone.value(glass) != value {
            zone.set(&mut glass, value);
            self.appearance.glass_preview = Some(glass);
        }
    }

    /// Keeps the previewed glass: for the run with `VELA_DEV_GLASS`, else in
    /// settings.toml.
    fn save_glass(&mut self) {
        let glass = self.appearance.glass();
        if let Some(run) = &mut self.appearance.dev_glass {
            *run = glass;
            self.appearance.glass_preview = None;
        } else if self.settings.appearance.glass == glass {
            self.appearance.glass_preview = None;
        } else {
            let mut next = self.settings.clone();
            next.appearance.glass = glass;
            self.save_settings(next);
        }
    }

    pub fn finish_glass_drag(&mut self) {
        if self.settings_page.glass_drag.take().is_some() {
            self.save_glass();
            // Settings that waited for the drag's end; `save_glass` may have
            // queued behind a save in flight or saved nothing.
            if !self.settings_page.busy
                && let Some(mut pending) = self.settings_page.pending.take()
            {
                pending.appearance.glass = self.settings.appearance.glass;
                self.save_settings(pending);
            }
        }
    }
}

pub fn view(ws: &Workspace, t: &Theme) -> El {
    let glass = ws.appearance.glass();
    let reduced = ws
        .appearance
        .reduced(ws.environment.get().reduced_transparency);
    let enabled = glass.enabled && !reduced && !ws.settings_page.busy;
    let mut rows = vec![row_with(
        "Frosted Glass",
        Some("Let the desktop show through the window."),
        switch(ENABLED, "Frosted Glass", glass.enabled, true, t)
            .on_press(|s: &mut App, _: &mut Tx| s.ws.toggle_glass()),
        t,
    )];
    rows.extend([Zone::Chrome, Zone::Content].map(|zone| zone_row(zone, glass, enabled, t)));
    section().child(group(rows, t)).children(reduced.then(|| {
        note(
            "Reduce Transparency is on in macOS. The window stays opaque.",
            t,
        )
    }))
}

fn zone_row(zone: Zone, glass: Glass, enabled: bool, t: &Theme) -> El {
    let value = zone.value(glass);
    let mut control = slider::slider(zone.key(), zone.label(), value, enabled, t).range_value(
        value.into(),
        slider::MIN.into(),
        slider::MAX.into(),
    );
    if enabled {
        control = control
            .on_drag(move |s: &mut App, drag, _: &mut Tx| {
                if drag.phase == Phase::Down {
                    s.ws.settings_page.glass_drag = Some(zone);
                }
                if s.ws.settings_page.glass_drag != Some(zone) {
                    return;
                }
                s.ws.update_glass_slider(zone, slider::value_at(drag.x, slider::WIDTH));
                if drag.phase == Phase::Up {
                    s.ws.finish_glass_drag();
                }
            })
            .on_key(move |s: &mut App, event, _: &mut Tx| {
                let next = slider::step(&event.key, zone.value(s.ws.appearance.glass()));
                if let Some(next) = next {
                    s.ws.update_glass_slider(zone, next);
                    s.ws.save_glass();
                }
                next.is_some()
            });
    }
    let line = row_with(
        zone.label(),
        Some(zone.description()),
        row()
            .items_center()
            .gap(12.)
            .child(
                el().w(48.).justify_center().radius(6.).fill(t.hover).child(
                    text(format!("{value} %"))
                        .font(type_::MONO_META)
                        .color(t.text),
                ),
            )
            .child(control),
        t,
    );
    if enabled { line } else { line.opacity(0.4) }
}
