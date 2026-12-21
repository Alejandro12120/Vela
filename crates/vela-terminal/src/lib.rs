//! Vela's integrated terminal engine, shared by the GPUI app (`vela-app`) and
//! the Rune app (`vela-rune`).
//!
//! It owns the `alacritty_terminal` grid and its PTY, the configuration
//! imported from other terminals, the palette and the key and mouse encoding
//! into escape sequences. It names no UI toolkit: each UI converts its own
//! input events into [`input::Keystroke`], [`input::Modifiers`] and
//! [`input::MouseButton`], and installs [`hooks::Hooks`] for the few things
//! it used to read from the app (monospace fallback, family comparison, the
//! dev log and the dev configuration override).

pub mod colors;
pub mod engine;
pub mod hooks;
pub mod imported;
pub mod input;
pub mod keys;
mod kitty;
pub mod mouse;
pub mod pty;

pub use engine::{Grid, GridSize, Listener, MouseSnapshot, PtyReplies, Redraw, Terminal};
