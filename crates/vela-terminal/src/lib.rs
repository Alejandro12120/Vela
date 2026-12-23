//! Vela's integrated terminal engine.
//!
//! It owns the `alacritty_terminal` grid and its PTY, the configuration
//! imported from other terminals, the palette and the key and mouse encoding
//! into escape sequences. It names no UI toolkit: the app converts its own
//! input events into [`input::Keystroke`], [`input::Modifiers`] and
//! [`input::MouseButton`], and installs [`hooks::Hooks`] for the few things
//! the engine asks of it (monospace fallback, family comparison, the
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
