//! Shared controls, ported from `crates/vela-app/src/components` with the
//! same sizes, colours and states. Each returns an `El`; callers attach
//! their own handlers with `.on_press(..)` unless a control needs an index.

pub mod button;
pub mod dropdown;
pub mod menu;
pub mod modal;
pub mod motion;
pub mod radio;
pub mod segmented;
pub mod session_switch;
pub mod slider;
pub mod status_dot;
pub mod switch;
pub mod text_input;
pub mod tooltip;

#[cfg(test)]
mod tests;
