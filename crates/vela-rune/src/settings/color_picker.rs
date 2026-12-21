//! The theme editor's colour picker, as GPUI's `theme_picker.rs`: saturation
//! and brightness, hue, opacity for the colours that take it, and a hex
//! field.

use std::f32::consts::PI;

use rune::{Align, Color, El, Key, Side, TextEdit, Tx, col, el, row};
use vela_core::appearance::{Hsv, hex};

use super::{
    theme_editor::{current_hex, fallback_color, hex_field, swatch_key},
    theme_tokens::Token,
};
use crate::{
    App,
    components::button::{Variant as Button, button},
    theme::{Theme, color},
    workspace::Workspace,
};

pub const PICKER: &str = "settings/picker";
pub const DONE: &str = "settings/picker/done";
pub const HEX: &str = "settings/picker/hex";

const WIDTH: f32 = 208.;
const SQUARE_HEIGHT: f32 = 140.;
const BAR_HEIGHT: f32 = 12.;
const THUMB: f32 = 12.;
const CHECK: f32 = 4.;

pub struct ColorPicker {
    pub token: Token,
    pub hex: TextEdit,
    pub fallback: u32,
    color: Hsv,
    alpha: f32,
    show_alpha: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Saturation,
    Hue,
    Opacity,
}

impl Axis {
    pub fn key(self) -> &'static str {
        match self {
            Self::Saturation => "settings/picker/saturation",
            Self::Hue => "settings/picker/hue",
            Self::Opacity => "settings/picker/opacity",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Saturation => "Saturation and Brightness",
            Self::Hue => "Hue",
            Self::Opacity => "Opacity",
        }
    }
}

impl ColorPicker {
    /// Follows a colour typed in a hex field. A grey keeps the hue the
    /// picker had.
    pub fn update_color(&mut self, color: u32) {
        let hsv = Hsv::from_rgba(color);
        if hsv.saturation != 0. {
            self.color.hue = hsv.hue;
        }
        self.color.saturation = hsv.saturation;
        self.color.value = hsv.value;
        self.alpha = f32::from(color as u8) / 255.;
        self.show_alpha |= self.token.has_alpha(color);
    }

    fn rgba(&self) -> u32 {
        self.color.rgba((self.alpha * 255.).round() as u8)
    }

    /// Puts an axis at fractions of its control, from the top left.
    fn set(&mut self, axis: Axis, x: f32, y: f32) {
        let (x, y) = (x.clamp(0., 1.), y.clamp(0., 1.));
        match axis {
            Axis::Saturation => {
                self.color.saturation = x;
                self.color.value = 1. - y;
            }
            Axis::Hue => self.color.hue = x * 359.99,
            Axis::Opacity => self.alpha = x,
        }
    }

    /// Moves an axis by one arrow key, ten times as far with Shift.
    fn step(&mut self, axis: Axis, key: &Key, shift: bool) -> bool {
        let square = axis == Axis::Saturation;
        let (x, y) = match key {
            Key::Left => (-1., 0.),
            Key::Right => (1., 0.),
            Key::Up if square => (0., 1.),
            Key::Down if square => (0., -1.),
            _ => return false,
        };
        let step = if shift { 10. } else { 1. };
        match axis {
            Axis::Saturation => {
                self.color.saturation = (self.color.saturation + x * step / 100.).clamp(0., 1.);
                self.color.value = (self.color.value + y * step / 100.).clamp(0., 1.);
            }
            Axis::Hue => self.color.hue = (self.color.hue + x * step).rem_euclid(360.),
            Axis::Opacity => self.alpha = (self.alpha + x * step / 100.).clamp(0., 1.),
        }
        true
    }
}

impl Workspace {
    pub fn open_color_picker(&mut self, token: Token) {
        let defaults = self.editor_palette().as_theme();
        let Some(editor) = &mut self.settings_page.editor else {
            return;
        };
        let fallback = fallback_color(token, &defaults);
        let shown = token.get(editor.colors()).unwrap_or(fallback);
        editor.picker = Some(ColorPicker {
            token,
            hex: TextEdit::new(current_hex(token, editor.colors()).as_str()),
            fallback,
            color: Hsv::from_rgba(shown),
            alpha: f32::from(shown as u8) / 255.,
            show_alpha: token.has_alpha(shown),
        });
    }

    pub fn close_color_picker(&mut self, tx: &mut Tx) {
        if let Some(editor) = &mut self.settings_page.editor
            && let Some(picker) = editor.picker.take()
        {
            tx.return_focus(swatch_key(picker.token), false);
        }
    }

    /// Changes the picker's colour and shows it everywhere it appears.
    fn change_picker(&mut self, change: impl FnOnce(&mut ColorPicker) -> bool) -> bool {
        let Some(editor) = &mut self.settings_page.editor else {
            return false;
        };
        let Some(picker) = &mut editor.picker else {
            return false;
        };
        if !change(picker) {
            return false;
        }
        let (token, value) = (picker.token, picker.rgba());
        let shown = hex(value);
        picker.hex = TextEdit::new(shown.as_str());
        editor.fields.insert(token, TextEdit::new(shown.as_str()));
        token.set(editor.colors_mut(), Some(value));
        self.update_preview();
        true
    }
}

pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let picker = ws.settings_page.editor.as_ref()?.picker.as_ref()?;
    let token = picker.token;
    let hsv = picker.color;
    let opaque = hsv.rgba(255);
    let pure = Hsv {
        saturation: 1.,
        value: 1.,
        ..hsv
    }
    .rgba(255);
    let layer = |height: f32, radius: f32| {
        el().absolute(0., 0.)
            .size(WIDTH, height)
            .radius(radius)
            .inert()
    };
    let square = control(Axis::Saturation, SQUARE_HEIGHT, 6., t)
        .fill(color(pure))
        .child(
            layer(SQUARE_HEIGHT, 6.)
                .linear_gradient(PI / 2., [(0., color(0xffffffff)), (1., color(0xffffff00))]),
        )
        .child(
            layer(SQUARE_HEIGHT, 6.)
                .linear_gradient(PI, [(0., color(0x00000000)), (1., color(0x000000ff))]),
        )
        .child(thumb(hsv.saturation, 1. - hsv.value, SQUARE_HEIGHT, opaque));
    let wheel = [
        0xff0000ff, 0xffff00ff, 0x00ff00ff, 0x00ffffff, 0x0000ffff, 0xff00ffff, 0xff0000ff,
    ];
    let stops: Vec<(f32, Color)> = wheel
        .iter()
        .enumerate()
        .map(|(index, &rgba)| (index as f32 / 6., color(rgba)))
        .collect();
    let hue = control(Axis::Hue, BAR_HEIGHT, 6., t)
        .range_value(hsv.hue.into(), 0., 360.)
        .child(layer(BAR_HEIGHT, 6.).linear_gradient(PI / 2., stops))
        .child(thumb(hsv.hue / 360., 0.5, BAR_HEIGHT, pure));
    let opacity = picker.show_alpha.then(|| {
        control(Axis::Opacity, BAR_HEIGHT, 6., t)
            .range_value((picker.alpha * 100.).into(), 0., 100.)
            .child(layer(BAR_HEIGHT, 6.).clip_rounded(6.).child(checkerboard(
                WIDTH,
                BAR_HEIGHT,
                t.secondary_text,
            )))
            .child(
                layer(BAR_HEIGHT, 6.)
                    .linear_gradient(PI / 2., [(0., color(opaque & !255)), (1., color(opaque))]),
            )
            .child(thumb(picker.alpha, 0.5, BAR_HEIGHT, opaque))
    });
    let field = hex_field(HEX.into(), token, &picker.hex, ws, t)
        .on_edit_opt(|s: &mut App| {
            s.ws.settings_page
                .editor
                .as_mut()
                .and_then(|editor| editor.picker.as_mut())
                .map(|picker| &mut picker.hex)
        })
        .on_input_change(move |s: &mut App, _: &mut Tx| s.ws.edit_hex(token, true));
    Some(
        col()
            .key(PICKER)
            .role("dialog")
            .label("Color Picker")
            .w(232.)
            .padding(12.)
            .gap(8.)
            .radius(8.)
            .fill(t.raised)
            .shadow(4., 16., t.overlay)
            .anchored_fit(swatch_key(token), Side::Bottom, Align::End, 4.)
            .anchored_flip(false)
            .anchored_margin(8.)
            .modal_tx(true, |s: &mut App, tx: &mut Tx| s.ws.close_color_picker(tx))
            .child(square.autofocus())
            .child(hue)
            .children(opacity)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(field)
                    .child(
                        button(DONE, "Done", Button::Primary, t)
                            .h(24.)
                            .on_press(|s: &mut App, tx: &mut Tx| s.ws.close_color_picker(tx)),
                    ),
            ),
    )
}

/// The hit area of one axis: press or drag anywhere on it, or use the
/// arrows.
fn control(axis: Axis, height: f32, radius: f32, t: &Theme) -> El {
    el().key(axis.key())
        .role("slider")
        .label(axis.label())
        .focusable(true)
        .size(WIDTH, height)
        .radius(radius)
        .focus_ring(2., 0., t.accent)
        .focus_ring_always()
        .on_drag(move |s: &mut App, drag, _: &mut Tx| {
            let (x, y) = (drag.x / WIDTH, drag.y / height);
            s.ws.change_picker(|picker| {
                picker.set(axis, x, y);
                true
            });
        })
        .on_key(move |s: &mut App, event, _: &mut Tx| {
            s.ws.change_picker(|picker| picker.step(axis, &event.key, event.mods.shift))
        })
}

fn thumb(x: f32, y: f32, height: f32, rgba: u32) -> El {
    el().absolute(x * WIDTH - THUMB / 2., y * height - THUMB / 2.)
        .size(THUMB, THUMB)
        .radius(THUMB / 2.)
        .fill(color(rgba))
        .border(2., color(0xffffffff))
        .box_shadow(rune::Shadow {
            x: 0.,
            y: 0.,
            blur: 1.,
            spread: 1.,
            color: color(0x00000099),
            inset: false,
        })
        .inert()
}

/// 4 px squares behind a translucent colour.
pub fn checkerboard(width: f32, height: f32, ink: Color) -> El {
    let (columns, rows) = (
        (width / CHECK).ceil() as i32,
        (height / CHECK).ceil() as i32,
    );
    el().absolute(0., 0.).size(width, height).inert().children(
        (0..rows)
            .flat_map(|y| (0..columns).map(move |x| (x, y)))
            .filter(|(x, y)| (x + y) % 2 == 0)
            .map(|(x, y)| {
                el().absolute(x as f32 * CHECK, y as f32 * CHECK)
                    .size(CHECK, CHECK)
                    .fill(ink)
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picker(rgba: u32) -> ColorPicker {
        ColorPicker {
            token: Token::Accent,
            hex: TextEdit::default(),
            fallback: rgba,
            color: Hsv::from_rgba(rgba),
            alpha: f32::from(rgba as u8) / 255.,
            show_alpha: false,
        }
    }

    #[test]
    fn a_grey_keeps_the_hue() {
        let mut picker = picker(0x0000ffff);
        picker.update_color(0x808080ff);
        assert_eq!(picker.color.hue, 240.);
        assert_eq!(picker.rgba(), 0x808080ff);
    }

    #[test]
    fn dragging_past_the_edges_stays_in_range() {
        let mut picker = picker(0xff0000ff);
        picker.set(Axis::Saturation, 2., -1.);
        assert_eq!(picker.rgba(), 0xff0000ff);
        picker.set(Axis::Saturation, 0., 3.);
        assert_eq!(picker.rgba(), 0x000000ff);
        picker.set(Axis::Opacity, -4., 0.);
        assert_eq!(picker.rgba(), 0x00000000);
        picker.set(Axis::Hue, 9., 0.);
        assert!(picker.color.hue < 360.);
    }

    #[test]
    fn arrows_move_one_step_and_shift_ten() {
        let mut picker = picker(0xff0000ff);
        assert!(picker.step(Axis::Hue, &Key::Left, true));
        assert_eq!(picker.color.hue, 350.);
        assert!(picker.step(Axis::Saturation, &Key::Down, false));
        assert!((picker.color.value - 0.99).abs() < 1e-5);
        assert!(!picker.step(Axis::Hue, &Key::Up, false));
        assert!(picker.step(Axis::Opacity, &Key::Left, true));
        assert!((picker.alpha - 0.9).abs() < 1e-5);
    }
}
