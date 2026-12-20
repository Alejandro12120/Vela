//! The integrated terminal: vela-app's alacritty_terminal engine, compiled
//! unchanged from `crates/vela-app/src/terminal`, under a Rune surface.
//!
//! Included as-is (`#[path]`): `engine.rs` (Term wrapper, PTY listener and
//! redraw signalling), `pty.rs`, `colors.rs`, `imported.rs`, `kitty.rs`,
//! `keys.rs` and `mouse.rs` (the last two against the `gpui` shim crate's
//! input types). Rewritten for Rune: `surface.rs` (grid rows, cursor,
//! selection, pointer and wheel) and `input.rs` (Rune keys → GPUI keystrokes).

#[path = "../../../../crates/vela-app/src/terminal/colors.rs"]
#[allow(dead_code)]
pub(crate) mod colors;
#[path = "../../../../crates/vela-app/src/terminal/engine.rs"]
#[allow(dead_code)]
mod engine;
#[path = "../../../../crates/vela-app/src/terminal/imported.rs"]
#[allow(dead_code)]
pub(crate) mod imported;
#[path = "../../../../crates/vela-app/src/terminal/keys.rs"]
#[allow(dead_code)]
mod keys;
#[path = "../../../../crates/vela-app/src/terminal/kitty.rs"]
#[allow(dead_code)]
pub(crate) mod kitty;
#[path = "../../../../crates/vela-app/src/terminal/mouse.rs"]
#[allow(dead_code)]
mod mouse;
#[path = "../../../../crates/vela-app/src/terminal/pty.rs"]
#[allow(dead_code)]
mod pty;

pub(crate) mod input;
pub(crate) mod surface;

use engine::{Grid, GridSize, Listener, Redraw, Terminal};

pub use surface::TermPane;
