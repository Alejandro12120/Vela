// Adapted from Zed crates/terminal/src/terminal.rs (v1.27.0), GPL-3.0-or-later.

pub(crate) mod colors;
pub(crate) mod copy_on_select;
mod element;
#[cfg(test)]
pub(crate) use element::benchmark_prepaint;
pub(crate) mod font_size;
pub(crate) mod imported;
mod keys;
pub(crate) mod kitty;
mod mouse;
mod pty;
pub(crate) mod view;

mod engine;
use engine::{Grid, GridSize, Listener, Redraw, Terminal};
