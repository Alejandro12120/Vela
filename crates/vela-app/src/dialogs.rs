//! The workspace dialogs: the server form, Delete Server, the askpass prompts
//! (password, passphrase, other, unknown host key) and the update confirmation.

use rune::{El, Key, Transition, Tx, col, text, text_input};
use vela_core::{askpass, text::visible_lines};

use crate::{
    App,
    components::{
        button::{Variant, button, danger, icon_text_button},
        modal,
    },
    form,
    icons::IconName,
    theme::{Theme, type_},
    workspace::{Dialog, UpdateState, Workspace},
};

pub const CONFIRM: &str = "dialog/confirm";
pub const CANCEL: &str = "dialog/cancel";
pub const PROMPT_INPUT: &str = "dialog/prompt-input";

/// A wrapped block of monospace text on the selection fill. It can quote the
/// server, so everything but its line breaks is made visible.
pub fn technical_text(value: &str, t: &Theme) -> El {
    text(visible_lines(value))
        .font(type_::MONO_META)
        .color(t.text)
        .wrap()
        .w_full()
        .padding(8.)
        .radius(6.)
        .fill(t.selection)
}

pub fn view(ws: &Workspace, t: &Theme) -> Option<El> {
    let dialog = ws.dialog.as_ref()?;
    if let Dialog::Edit(edit) = dialog {
        return Some(crate::files::edits::dialog(edit, t));
    }
    let (title, lead, body, confirm): (String, modal::Lead, El, &str) = match dialog {
        Dialog::Form(form) => (
            if form.id.is_some() {
                "Edit Server".into()
            } else {
                "Add Server".into()
            },
            None,
            form::view(form, t),
            "Save",
        ),
        Dialog::Delete(id) => {
            let server = ws.servers.iter().find(|server| &server.id == id)?;
            (
                "Delete Server".into(),
                Some((IconName::Trash, t.danger)),
                text(format!(
                    "Delete “{}” from the server list?",
                    server.display_name()
                ))
                .font(type_::BODY)
                .color(t.text)
                .wrap(),
                "Delete",
            )
        }
        Dialog::Update => {
            let UpdateState::Available { release, .. } = &ws.update_state else {
                return None;
            };
            let preview = release
                .changelog
                .as_deref()
                .map(vela_core::updater::changelog_preview)
                .unwrap_or_default();
            let mut body = col().gap(8.).child(
                text("Vela will restart automatically once the update finishes.")
                    .font(type_::BODY)
                    .color(t.text)
                    .wrap(),
            );
            if !preview.is_empty() {
                body = body.child(
                    col()
                        .key("update-changelog")
                        .gap(4.)
                        .radius(6.)
                        .fill(t.panel)
                        .padding(8.)
                        .children(preview.into_iter().map(|line| {
                            text(line).font(type_::META).color(t.secondary_text).wrap()
                        })),
                );
            }
            let (title, action) = if release.is_downgrade {
                (
                    format!("Return to stable Vela v{}?", release.version),
                    "Return to Stable",
                )
            } else {
                (format!("Update to Vela v{}?", release.version), "Update")
            };
            (
                title,
                Some((IconName::CircleArrowDown, t.accent)),
                body,
                action,
            )
        }
        Dialog::EmptyEdits => (
            "Clear edit copies?".into(),
            Some((IconName::Trash, t.danger)),
            text("Uploaded copies will be deleted. Copies with unuploaded changes or open in the editor will be kept.")
                .font(type_::BODY)
                .color(t.text)
                .wrap(),
            "Clear",
        ),
        Dialog::DeleteTheme(id) => {
            let theme = ws.appearance.themes.iter().find(|theme| &theme.id == id)?;
            (
                "Delete Theme".into(),
                Some((IconName::Trash, t.danger)),
                text(format!("“{}” will be deleted. This action can't be undone.", theme.name))
                    .font(type_::BODY)
                    .color(t.text)
                    .wrap(),
                "Delete",
            )
        }
        Dialog::Edit(_) => return None,
        Dialog::Prompt(prompt) => {
            let destination = &prompt.request.destination;
            let body = col().key("prompt/host-key").gap(8.).child(
                text(destination.clone())
                    .font(type_::BODY)
                    .color(t.secondary_text),
            );
            match &prompt.request.kind {
                askpass::Kind::HostKeyConfirm { fingerprint } => (
                    "Unknown Server Key".into(),
                    Some((IconName::Key, t.accent)),
                    body.child(
                        text("This is your first connection to this server. Verify the fingerprint before trusting its key.")
                            .font(type_::BODY)
                            .color(t.text)
                            .wrap(),
                    )
                    .child(technical_text(fingerprint, t)),
                    "Trust and Connect",
                ),
                kind => {
                    let (kind_name, label, secure) = match kind {
                        askpass::Kind::Password => ("Server Password", "Password", true),
                        askpass::Kind::Passphrase => ("Key Passphrase", "Passphrase", true),
                        kind => (
                            "Authentication Request",
                            prompt.request.prompt.as_str(),
                            *kind == askpass::Kind::Secret,
                        ),
                    };
                    // The destination appears in the title only.
                    let mut body = col()
                        .key("prompt/answer")
                        .gap(8.)
                        .child_exit(Transition::none())
                        .child(
                        text(visible_lines(label))
                            .font(type_::BODY)
                            .color(t.text)
                            .wrap(),
                    );
                    let rejected = matches!(kind, askpass::Kind::Password) && prompt.rejected;
                    if let Some(input) = &prompt.input {
                        let mut field = text_input(input, type_::BODY)
                            .key(PROMPT_INPUT)
                            .label(label.to_owned())
                            .single_line()
                            .h(30.)
                            .px(8.)
                            .py(6.)
                            .fill(t.panel)
                            .radius(6.)
                            .border(
                                1.,
                                if rejected { t.danger } else { t.control_border },
                            )
                            .focus_border(t.accent)
                            .no_focus_ring()
                            .color(t.text)
                            .caret(t.accent, t.text_selection)
                            .on_edit_opt(|s: &mut App| match &mut s.ws.dialog {
                                Some(Dialog::Prompt(prompt)) => prompt.input.as_mut(),
                                _ => None,
                            })
                            .on_submit(|s: &mut App, tx: &mut Tx| s.ws.confirm_dialog(tx));
                        if secure {
                            field = field.secure();
                        }
                        body = body.child(field);
                    }
                    if rejected {
                        body = body.child(form::error_text("The server rejected the password.", t).key("prompt/rejected"));
                    }
                    (
                        format!("{kind_name} · {destination}"),
                        Some((IconName::Lock, t.secondary_text)),
                        body,
                        "Connect",
                    )
                }
            }
        }
    };
    let label = if ws.saving { "Saving…" } else { confirm };
    let confirm_button = if label == "Connect" {
        icon_text_button(CONFIRM, IconName::Plug, label, Variant::Primary, None, t)
    } else if matches!(
        dialog,
        Dialog::Delete(_) | Dialog::EmptyEdits | Dialog::DeleteTheme(_)
    ) {
        danger(CONFIRM, label, t)
    } else {
        button(CONFIRM, label, Variant::Primary, t)
    }
    .on_press(|s: &mut App, tx: &mut Tx| s.ws.confirm_dialog(tx));
    let footer = modal::footer()
        .child(
            button(CANCEL, "Cancel", Variant::Secondary, t)
                .on_press(|s: &mut App, tx: &mut Tx| s.ws.cancel_dialog(tx)),
        )
        .child(confirm_button);
    let backdrop = matches!(dialog, Dialog::Update);
    let key = match dialog {
        Dialog::Form(_) => "dialog/form",
        Dialog::Delete(_) => "dialog/delete",
        Dialog::Prompt(_) => "dialog/prompt",
        Dialog::Update => "dialog/update",
        Dialog::EmptyEdits => "dialog/empty-edits",
        Dialog::DeleteTheme(_) => "dialog/delete-theme",
        Dialog::Edit(_) => "dialog/edit",
    };
    let mut overlay = modal::overlay(
        key,
        &title,
        lead,
        body,
        footer,
        t,
        backdrop,
        |s: &mut App, tx: &mut Tx| {
            // Escape closes the icon grid before the form.
            if let Some(form) = s.ws.editing()
                && form.icon_picker
            {
                form.icon_picker = false;
                tx.focus(form::ICON_BUTTON, true);
                return;
            }
            s.ws.cancel_dialog(tx)
        },
    );
    // Return confirms from anywhere but Cancel, which presses itself.
    overlay = overlay.on_key(move |s: &mut App, event, tx: &mut Tx| {
        if matches!(event.key, Key::Enter) && !backdrop && tx.focused() != Some(CANCEL) {
            s.ws.confirm_dialog(tx);
            return true;
        }
        false
    });
    if let Dialog::Form(form) = dialog
        && let Some(picker) = form::icon_picker(form, t)
    {
        overlay = overlay.child(picker);
    }
    Some(overlay)
}
