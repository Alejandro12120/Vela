//! The pieces every Settings page is built from: the page column, grouped
//! rows, notes and errors.

use rune::{El, col, el, row, text};

use crate::theme::{Theme, type_};

/// A Settings page: a centred column whose blocks sit 12 px apart. The
/// section's name is in the breadcrumb and the scroll region's label.
pub fn section() -> El {
    col().w_full().max_w(736.).px(28.).pt(24.).pb(32.).gap(12.)
}

/// Rows on the sidebar surface, split by 1 px lines.
pub fn group(rows: Vec<El>, t: &Theme) -> El {
    let mut group = col()
        .w_full()
        .radius(10.)
        .border(1., t.border)
        .border_layout()
        .fill(t.sidebar);
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            group = group.child(el().w_full().h(1.).fill(t.border));
        }
        group = group.child(row);
    }
    group
}

/// A label with an optional description on the left and its control.
pub fn row_with(label: &str, description: Option<&str>, control: El, t: &Theme) -> El {
    // Only a description wraps: a lone label keeps its width.
    let labels = match description {
        Some(_) => col().shrink().min_w(0.),
        None => col(),
    };
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(16.)
        .px(14.)
        .py(11.)
        .child(
            labels
                .gap(2.)
                .child(text(label).font(type_::BODY).color(t.text))
                .children(description.map(|description| note(description, t))),
        )
        // A segmented control aligns itself to the start; here it centres.
        .child(control.self_auto())
}

pub fn subtitle(label: &str, t: &Theme) -> El {
    text(label).font(type_::BODY_MEDIUM).color(t.text)
}

/// Wrapping 12 px secondary text.
pub fn note(value: &str, t: &Theme) -> El {
    text(value).font(type_::META).color(t.secondary_text).wrap()
}

pub fn value(value: &str, t: &Theme) -> El {
    text(value).font(type_::META).color(t.secondary_text)
}

pub fn error(message: &str, t: &Theme) -> El {
    text(message).font(type_::BODY).color(t.danger).wrap()
}
