//! What an app needs to host Vela's MCP server, without a UI toolkit: the
//! [`broker`] that listens for agents and holds their approvals until the user
//! answers, and the [`model`] and [`text`] that turn policy, harness and approval
//! data into what the views show.

pub mod broker;
pub mod model;
pub mod notify;
pub mod permissions;
#[cfg(feature = "dev")]
pub mod preview;
pub mod text;
