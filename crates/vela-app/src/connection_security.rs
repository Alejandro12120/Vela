//! The key exchange indicator in a connected server's header.

use gpui::{
    Context, Div, FontWeight, Pixels, Role, SharedString, Stateful, Window, div, prelude::*, px,
};
use vela_core::{KexInfo, Session, kex::Cipher};

use crate::{
    context_menu::tooltip_surface,
    dev,
    file_workspace::header_text_width,
    icons::{IconName, icon},
    theme::Theme,
};

/// Width of the indicator when it shows only its icon.
pub const ICON_ONLY_WIDTH: Pixels = px(26.);
// Icon, gap and horizontal padding around the label.
const LABEL_CHROME: Pixels = px(14. + 4. + 6. + 6.);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Security {
    PostQuantum(KexInfo),
    Classical(KexInfo),
    /// OpenSSH did not report the negotiated algorithms.
    Unknown,
}

impl Security {
    pub fn new(kex: Option<&KexInfo>) -> Self {
        match kex {
            Some(kex) if kex.is_post_quantum() => Self::PostQuantum(kex.clone()),
            Some(kex) => Self::Classical(kex.clone()),
            None => Self::Unknown,
        }
    }

    /// The session's report, or the `VELA_DEV_KEX` sample in dev builds.
    pub fn of(session: &Session) -> Self {
        dev::kex().unwrap_or_else(|| Self::new(session.kex()))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::PostQuantum(_) => "Post-quantum",
            Self::Classical(_) => "Classical",
            Self::Unknown => "Unknown",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::PostQuantum(_) => "Post-quantum key exchange",
            Self::Classical(_) => "Classical key exchange",
            Self::Unknown => "Key exchange unknown",
        }
    }

    fn note(&self) -> Option<&'static str> {
        match self {
            Self::PostQuantum(_) => Some("Protected against store-now, decrypt-later attacks."),
            Self::Classical(_) => None,
            Self::Unknown => Some("OpenSSH didn't report the negotiated algorithms."),
        }
    }

    fn kex(&self) -> Option<&KexInfo> {
        match self {
            Self::PostQuantum(kex) | Self::Classical(kex) => Some(kex),
            Self::Unknown => None,
        }
    }

    /// Label and value rows for the tooltip.
    pub fn rows(&self) -> Vec<(&'static str, String)> {
        let Some(kex) = self.kex() else {
            return Vec::new();
        };
        let mut rows = vec![("Key exchange", kex.algorithm.clone())];
        if let Some(host_key) = &kex.host_key {
            rows.push(("Host key", host_key.clone()));
        }
        let mut cipher = |label, mac_label, cipher: &Cipher| {
            rows.push((label, cipher.name.clone()));
            if let Some(mac) = &cipher.mac {
                rows.push((mac_label, mac.clone()));
            }
        };
        match (&kex.outgoing, &kex.incoming) {
            (Some(outgoing), Some(incoming)) if outgoing == incoming => {
                cipher("Cipher", "MAC", outgoing);
            }
            (outgoing, incoming) => {
                if let Some(outgoing) = outgoing {
                    cipher("Cipher (sent)", "MAC (sent)", outgoing);
                }
                if let Some(incoming) = incoming {
                    cipher("Cipher (received)", "MAC (received)", incoming);
                }
            }
        }
        rows
    }

    /// The `VELA_DEV_LOG` line for a new connection.
    pub fn log_line(&self) -> String {
        match self.kex() {
            Some(kex) => format!(
                "Connection: kex {} ({})",
                kex.algorithm,
                if kex.is_post_quantum() {
                    "post-quantum"
                } else {
                    "classical"
                }
            ),
            None => "Connection: kex unknown".into(),
        }
    }

    fn accessible_label(&self) -> String {
        let mut text = format!("{}.", self.title());
        for (label, value) in self.rows() {
            text.push_str(&format!(" {label}: {value}."));
        }
        if let Some(note) = self.note() {
            text.push(' ');
            text.push_str(note);
        }
        text
    }

    fn tone(&self, theme: Theme) -> gpui::Rgba {
        match self {
            Self::PostQuantum(_) => theme.success,
            Self::Classical(_) => theme.warning,
            Self::Unknown => theme.secondary_text,
        }
    }
}

/// Width of the indicator with its label.
pub fn label_width(window: &Window, security: &Security) -> Pixels {
    LABEL_CHROME + header_text_width(window, security.label(), 12.)
}

/// Width of the indicator with its longest label.
pub fn widest_label_width(window: &Window) -> Pixels {
    [
        Security::PostQuantum(KexInfo::default()),
        Security::Classical(KexInfo::default()),
        Security::Unknown,
    ]
    .iter()
    .map(|security| label_width(window, security))
    .fold(px(0.), Pixels::max)
}

/// A lock in the state's tone and, unless `icon_only`, the state's name. The
/// tooltip lists the negotiated algorithms.
pub fn indicator(security: Security, icon_only: bool, theme: Theme) -> Stateful<Div> {
    let label = security.label();
    let tone = security.tone(theme);
    let accessible = security.accessible_label();
    div()
        .id("connection-security")
        .debug_selector(|| "connection-security".into())
        .role(Role::Label)
        .aria_label(accessible)
        .flex_none()
        .h(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(px(6.))
        .text_size(px(12.))
        .text_color(theme.secondary_text)
        .hover(|chip| chip.bg(theme.hover))
        .map(|chip| {
            if icon_only {
                chip.w(ICON_ONLY_WIDTH)
            } else {
                chip.px(px(6.))
            }
        })
        .child(icon(IconName::Lock).size(px(14.)).text_color(tone))
        .when(!icon_only, |chip| chip.child(label))
        .hoverable_tooltip(move |_, cx| {
            let security = security.clone();
            cx.new(|_| SecurityTooltip(security)).into()
        })
}

struct SecurityTooltip(Security);

impl Render for SecurityTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window, cx);
        let rows = self.0.rows();
        let note = self.0.note();
        let labels = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .text_color(theme.secondary_text)
            .children(rows.iter().map(|(label, _)| div().child(*label)));
        let values = div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .font_family(crate::theme::monospace())
            .children(
                rows.iter()
                    .map(|(_, value)| div().truncate().child(SharedString::from(value.clone()))),
            );
        tooltip_surface(theme)
            .max_w(px(420.))
            .py(px(6.))
            .child(
                div()
                    .debug_selector(|| "connection-security-title".into())
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.0.title()),
            )
            .when(!rows.is_empty(), |tooltip| {
                tooltip.child(
                    div()
                        .mt(px(6.))
                        .flex()
                        .gap_3()
                        .child(labels.flex_none())
                        .child(values),
                )
            })
            .when_some(note, |tooltip, note| {
                tooltip.child(
                    div()
                        .mt(px(6.))
                        .max_w(px(280.))
                        .text_color(theme.secondary_text)
                        .child(note),
                )
            })
    }
}

/// Synthetic reports for `VELA_DEV_KEX` captures.
pub fn sample(kind: &str) -> Option<Security> {
    let kex = |algorithm: &str, cipher: &str, mac: Option<&str>| KexInfo {
        algorithm: algorithm.into(),
        host_key: Some("ssh-ed25519".into()),
        outgoing: Some(Cipher {
            name: cipher.into(),
            mac: mac.map(Into::into),
        }),
        incoming: Some(Cipher {
            name: cipher.into(),
            mac: mac.map(Into::into),
        }),
    };
    match kind {
        "pq" => Some(Security::new(Some(&kex(
            "mlkem768x25519-sha256",
            "chacha20-poly1305@openssh.com",
            None,
        )))),
        "classical" => Some(Security::new(Some(&kex(
            "curve25519-sha256",
            "aes128-ctr",
            Some("hmac-sha2-256-etm@openssh.com"),
        )))),
        "unknown" => Some(Security::Unknown),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_follow_the_reported_algorithm() {
        let pq = sample("pq").unwrap();
        assert!(matches!(pq, Security::PostQuantum(_)));
        assert_eq!(pq.label(), "Post-quantum");
        assert_eq!(
            pq.log_line(),
            "Connection: kex mlkem768x25519-sha256 (post-quantum)"
        );
        assert_eq!(
            pq.note(),
            Some("Protected against store-now, decrypt-later attacks.")
        );

        let classical = sample("classical").unwrap();
        assert!(matches!(classical, Security::Classical(_)));
        assert_eq!(
            classical.log_line(),
            "Connection: kex curve25519-sha256 (classical)"
        );
        // A classical exchange lists only the algorithms.
        assert_eq!(classical.note(), None);

        assert_eq!(Security::new(None), Security::Unknown);
        assert_eq!(Security::Unknown.log_line(), "Connection: kex unknown");
        assert!(Security::Unknown.rows().is_empty());
        assert_eq!(sample("other"), None);
    }

    #[test]
    fn rows_show_mac_only_when_explicit_and_split_differing_directions() {
        assert_eq!(
            sample("pq").unwrap().rows(),
            vec![
                ("Key exchange", "mlkem768x25519-sha256".into()),
                ("Host key", "ssh-ed25519".into()),
                ("Cipher", "chacha20-poly1305@openssh.com".into()),
            ]
        );
        assert_eq!(
            sample("classical").unwrap().rows()[2..],
            [
                ("Cipher", "aes128-ctr".to_owned()),
                ("MAC", "hmac-sha2-256-etm@openssh.com".to_owned()),
            ]
        );
        let mut kex = sample("pq").unwrap().kex().unwrap().clone();
        kex.incoming = Some(Cipher {
            name: "aes256-gcm@openssh.com".into(),
            mac: None,
        });
        let rows = Security::new(Some(&kex)).rows();
        assert_eq!(rows[2].0, "Cipher (sent)");
        assert_eq!(
            rows[3],
            ("Cipher (received)", "aes256-gcm@openssh.com".into())
        );
    }
}
