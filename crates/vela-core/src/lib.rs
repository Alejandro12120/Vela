//! SFTP sessions over caller-provided streams, with system OpenSSH support by default.
//!
//! The default `desktop` feature enables `Client`, system SSH processes,
//! askpass, agent sockets, desktop settings, external editing, updates and trash.
//! Disable default features to use [`Session::from_stream`] with an already
//! established SFTP subsystem. The caller owns authentication, host-key checking
//! and the underlying SSH connection; disconnecting a session closes its SFTP
//! stream only. SFTP operations, transfers, entries, paths and key exchange
//! information remain available without `desktop`.

#[cfg(feature = "desktop")]
pub mod agent;
#[cfg(feature = "desktop")]
pub mod appearance;
#[cfg(feature = "desktop")]
pub mod askpass;
#[cfg(feature = "desktop")]
pub mod config;
#[cfg(feature = "desktop")]
pub mod edit;
mod error;
pub mod kex;
pub mod local;
pub mod path;
pub mod permissions;
pub mod platform;
mod session;
#[cfg(feature = "desktop")]
pub mod settings;
mod sftp;
#[cfg(feature = "desktop")]
mod ssh;
#[cfg(feature = "desktop")]
pub mod ssh_config;
pub mod text;

pub use error::Error;
pub use kex::KexInfo;
pub use session::Session;
#[cfg(feature = "desktop")]
pub use session::{Client, ConnectCancel};
pub use sftp::{Entry, EntryKind};
#[cfg(feature = "desktop")]
pub use ssh::{
    Auth, ConnectionSpec, ExecOptions, ExecOutput, MAX_EXEC_TIMEOUT, TerminalCommand,
    bitwarden_agent_sockets, exec_remote_command, run_script_command, shell_quote, ssh_program,
    terminal_here_command, terminal_start_command,
};

pub mod transfer;
#[cfg(feature = "desktop")]
pub mod updater;
#[cfg(feature = "desktop")]
pub mod usage;
