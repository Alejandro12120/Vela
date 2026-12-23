//! The desktop notification of an approval that arrives while the app is in the
//! background.

use crate::broker::Approval;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::text::short;

/// Blocks until the notification service answers; call it off the UI thread.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn notify_approval(item: &Approval) {
    // Keep command text, paths, diffs and reasons in Vela.
    let body = format!(
        "{} requests {} on {}",
        short(&item.agent, 50),
        short(&item.preview.operation, 40),
        short(&item.server, 50)
    );
    #[cfg(target_os = "linux")]
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let _ = notify_rust::Notification::new()
        .summary("Vela · MCP Approval")
        .body(&body)
        .show();
}

/// Notifications are not available here.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn notify_approval(_: &Approval) {}
