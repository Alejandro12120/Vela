//! GPUI's segmented control (`components/segmented.rs`): a 2 px padded,
//! 7 px rounded group with 10×4 px segments; the selected one has the
//! selection fill and a control border. Arrows move the selection and wrap,
//! skipping disabled segments.

use std::rc::Rc;

use rune::{Color, El, Key, Tx, row, text};

use crate::theme::{Theme, type_};

/// `(label, disabled reason)` per segment.
pub type Options<'a> = &'a [(&'static str, Option<&'static str>)];

pub fn segmented<S: 'static>(
    key: &'static str,
    label: &'static str,
    options: Options,
    selected: Option<usize>,
    t: &Theme,
    on_select: impl Fn(&mut S, usize, &mut Tx) + 'static,
) -> El {
    let on_select = Rc::new(on_select);
    let enabled: Vec<bool> = options.iter().map(|(_, reason)| reason.is_none()).collect();
    let available = enabled.contains(&true);
    let key_select = on_select.clone();
    let group = row()
        .key(key)
        .role("radiogroup")
        .label(label)
        .self_start()
        .items_center()
        .gap(2.)
        .padding(2.)
        .radius(7.)
        .border(1., t.control_border)
        .fill(t.panel)
        .focus_border(t.accent)
        .no_focus_ring();
    let group = if available {
        group
            .focusable(true)
            .on_key(move |s: &mut S, event, tx: &mut Tx| {
                let next = match selected {
                    Some(selected) => step_segment(&event.key, selected, &enabled),
                    None => match event.key {
                        Key::Left | Key::Up => enabled.iter().rposition(|on| *on),
                        Key::Right | Key::Down => enabled.iter().position(|on| *on),
                        _ => None,
                    },
                };
                let Some(next) = next else {
                    return false;
                };
                key_select(s, next, tx);
                true
            })
    } else {
        group.disabled(true)
    };
    group.children(options.iter().enumerate().map(|(index, (name, reason))| {
        let on = selected == Some(index);
        let item = row()
            .key(format!("{key}/{index}"))
            .role("radio")
            .label(*name)
            .checked(on)
            .px(10.)
            .py(4.)
            .radius(5.)
            .border(
                1.,
                if on {
                    t.control_border
                } else {
                    Color::TRANSPARENT
                },
            )
            .child(
                text(*name)
                    .font(type_::BODY_MEDIUM)
                    .color(if on { t.text } else { t.secondary_text })
                    .a11y_hidden(),
            );
        match (on, reason) {
            (true, _) => item.fill(t.selection),
            (false, Some(reason)) => item.help(*reason).opacity(0.55).disabled(true),
            (false, None) => {
                let on_select = on_select.clone();
                item.hover_fill(t.hover)
                    .on_press(move |s: &mut S, tx: &mut Tx| on_select(s, index, tx))
            }
        }
    }))
}

pub fn step_segment(key: &Key, selected: usize, enabled: &[bool]) -> Option<usize> {
    let delta = match key {
        Key::Right | Key::Down => 1isize,
        Key::Left | Key::Up => -1,
        _ => return None,
    };
    (1..enabled.len())
        .map(|step| {
            (selected as isize + delta * step as isize).rem_euclid(enabled.len() as isize) as usize
        })
        .find(|&index| enabled[index])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_wrap_and_other_keys_do_not_move() {
        assert_eq!(step_segment(&Key::Right, 0, &[true, true]), Some(1));
        assert_eq!(step_segment(&Key::Left, 1, &[true, true]), Some(0));
        assert_eq!(step_segment(&Key::Down, 1, &[true, true, true]), Some(2));
        assert_eq!(step_segment(&Key::Up, 0, &[true, true, true]), Some(2));
        assert_eq!(step_segment(&Key::Enter, 0, &[true, true]), None);
        assert_eq!(step_segment(&Key::Right, 0, &[]), None);
    }

    #[test]
    fn arrows_skip_disabled_segments() {
        assert_eq!(step_segment(&Key::Right, 0, &[true, false]), None);
        assert_eq!(step_segment(&Key::Right, 0, &[true, false, true]), Some(2));
    }
}
