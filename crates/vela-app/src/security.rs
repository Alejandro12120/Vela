//! The key exchange indicator in a connected server's header: a lock in the
//! state's tone with an optional label, and a hover card listing the negotiated
//! algorithms.

use rune::{Align, Color, El, Side, Tx, col, row, text};
use vela_core::{KexInfo, Session, kex::Cipher};

use crate::{
    components::tooltip,
    dev,
    icons::{IconName, sized},
    theme::{Theme, type_},
};

/// Width of the indicator when it shows only its lock, or its lock and mark.
const LOCK_WIDTH: f32 = 26.;
const MARKED_WIDTH: f32 = 32.;
// Icon, gap and horizontal padding around the label.
const LABEL_CHROME: f32 = 14. + 4. + 6. + 6.;
pub const KEY: &str = "connection-security";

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
        dev::kex()
            .and_then(|kind| sample(&kind))
            .unwrap_or_else(|| Self::new(session.kex()))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::PostQuantum(_) => "Post-quantum",
            Self::Classical(_) => "Classical",
            Self::Unknown => "Unknown",
        }
    }

    /// Stands for the label beside the lock where there is no room for it, so
    /// that the states differ by more than their colour.
    fn mark(&self) -> Option<&'static str> {
        match self {
            Self::PostQuantum(_) => None,
            Self::Classical(_) => Some("!"),
            Self::Unknown => Some("?"),
        }
    }

    /// The indicator's width with its label and without it. A post-quantum
    /// exchange, the good case, never has one.
    pub fn widths(&self) -> [f32; 2] {
        match self {
            Self::PostQuantum(_) => [LOCK_WIDTH; 2],
            Self::Classical(_) | Self::Unknown => {
                let label = crate::details::label_width(self.label(), 12.);
                [LABEL_CHROME + label, MARKED_WIDTH]
            }
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::PostQuantum(_) => "Post-quantum key exchange",
            Self::Classical(_) => "Classical key exchange",
            Self::Unknown => "Key exchange unknown",
        }
    }

    pub fn note(&self) -> Option<&'static str> {
        match self {
            Self::PostQuantum(_) | Self::Classical(_) => None,
            Self::Unknown => Some("OpenSSH didn't report the negotiated algorithms."),
        }
    }

    fn kex(&self) -> Option<&KexInfo> {
        match self {
            Self::PostQuantum(kex) | Self::Classical(kex) => Some(kex),
            Self::Unknown => None,
        }
    }

    /// Label and value rows for the hover card.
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

    pub fn accessible_label(&self) -> String {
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

    pub fn tone(&self, t: &Theme) -> Color {
        match self {
            Self::PostQuantum(_) => t.success,
            Self::Classical(_) => t.warning,
            Self::Unknown => t.secondary_text,
        }
    }
}

/// The indicator: a 14 px lock in the state's tone and, unless the exchange is
/// post-quantum, the state's name in 12 px secondary text or its mark.
pub fn indicator<S: 'static>(
    security: &Security,
    labelled: bool,
    t: &Theme,
    hover: impl Fn(&mut S, bool, &mut Tx) + 'static,
) -> El {
    let chip = row()
        .key(KEY)
        .role("label")
        .label(security.accessible_label())
        .h(24.)
        .items_center()
        .justify_center()
        .radius(6.)
        .hover_fill(t.hover)
        .on_hover_change(hover)
        .child(sized(IconName::Lock, 14.).color(security.tone(t)));
    let word = |word: &'static str| {
        text(word)
            .key(format!("{KEY}/label"))
            .font(type_::META)
            .a11y_hidden()
    };
    match security.mark() {
        None => chip.w(LOCK_WIDTH),
        Some(_) if labelled => chip
            .gap(4.)
            .px(6.)
            .child(word(security.label()).color(t.secondary_text)),
        Some(mark) => chip
            .gap(2.)
            .w(MARKED_WIDTH)
            .child(word(mark).font(type_::META_MEDIUM).color(security.tone(t))),
    }
}

/// The hover card under the indicator: a medium title, label and monospace
/// value columns, and the note for an unknown exchange.
pub fn card(security: &Security, t: &Theme) -> El {
    let rows = security.rows();
    let mut card = col()
        .key("connection-security-card")
        .anchored(KEY, Side::Bottom, Align::Start, 4.)
        .enter_delay(0.5)
        .max_w(420.)
        .px(8.)
        .py(6.)
        .radius(6.)
        .border(1., t.border)
        .fill(t.raised)
        .shadow(tooltip::SHADOW[0], tooltip::SHADOW[1], t.overlay)
        .a11y_hidden()
        .child(
            text(security.title())
                .key("title")
                .font(type_::META_MEDIUM)
                .color(t.text),
        );
    if !rows.is_empty() {
        let labels = if rows.iter().any(|(label, _)| label.contains('(')) {
            104.
        } else {
            78.
        };
        card = card.child(col().key("rows").mt(6.).gap(2.).children(rows.iter().map(
            |(label, value)| {
                row()
                    .items_baseline()
                    .gap(8.)
                    .child(
                        text(*label)
                            .font(type_::META)
                            .color(t.secondary_text)
                            .w(labels),
                    )
                    .child(
                        text(value.clone())
                            .font(type_::MONO_META)
                            .color(t.text)
                            .min_w(0.)
                            .shrink()
                            .truncate(),
                    )
            },
        )));
    }
    if let Some(note) = security.note() {
        card = card.child(
            text(note)
                .key("note")
                .font(type_::META)
                .color(t.secondary_text)
                .mt(6.)
                .max_w(280.),
        );
    }
    card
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
        assert_eq!(pq.note(), None);

        let classical = sample("classical").unwrap();
        assert!(matches!(classical, Security::Classical(_)));
        assert_eq!(
            classical.log_line(),
            "Connection: kex curve25519-sha256 (classical)"
        );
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
