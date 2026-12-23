//! What Vela is doing on every server: transfers, remote edits and agents.

use crate::workspace::{Connection, Workspace};

/// What one server is doing and what of it needs attention, for its row in the
/// server list.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ServerActivity {
    /// How far its running transfer is, from 0 to 1.
    pub running: Option<f32>,
    /// Transfers that failed and are neither retried nor dismissed.
    pub failed: usize,
    /// Edited files whose changes are not on the server yet.
    pub unuploaded: usize,
}

/// The activity of server `id`, connected or not. Cheap enough for each frame.
pub fn server_activity(ws: &Workspace, id: &str) -> ServerActivity {
    let mut activity = ServerActivity {
        unuploaded: ws.edits.unuploaded(id),
        ..Default::default()
    };
    if let Some(Connection::Connected { files, .. }) = ws.connections.get(id) {
        (activity.running, activity.failed) = files.transfers.activity();
    }
    activity
}
