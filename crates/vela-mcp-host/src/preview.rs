//! Sample approvals and activity for visual checks of the live MCP controls
//! (`VELA_DEV_MCP_LIVE`). Nothing here listens for agents.

use std::time::{Duration, Instant, SystemTime};

use tokio::sync::oneshot;
use vela_mcp::{
    McpConfig, ServerMcpPolicy,
    config::ServerAvailability,
    executor::{ApprovalPreview, RECURSIVE},
};

use crate::broker::{Activity, Answer, Approval, Broker, Status};

/// A preview filled into a broker, and what its views show besides it.
pub struct Preview {
    /// Keeps the sample requests waiting.
    pub pending: Vec<oneshot::Receiver<Answer>>,
    /// The request to select with its denial reason open.
    pub denial: Option<(u64, &'static str)>,
    /// The grant buttons stay in their guarded state.
    pub hold_guard: bool,
    /// The activity popover is open.
    pub popover: bool,
}

/// The value of `VELA_DEV_MCP_LIVE`, when it names a preview.
pub fn requested() -> Option<String> {
    std::env::var("VELA_DEV_MCP_LIVE").ok().filter(|mode| {
        matches!(
            mode.as_str(),
            "patch" | "exec" | "upload" | "guard" | "delete" | "conflict" | "activity"
        )
    })
}

/// Fills `broker` with the sample data of `mode` for the server `id`.
pub fn fill(broker: &Broker, mode: &str, id: &str, name: &str) -> Preview {
    let mut denial = None;
    let mut config = McpConfig {
        enabled: true,
        ..Default::default()
    };
    config.servers.insert(
        id.to_owned(),
        ServerMcpPolicy {
            availability: ServerAvailability::ConnectedOnly,
            profile_id: "supervised".into(),
            ..Default::default()
        },
    );
    broker.configure(config);
    {
        let mut state = broker.state();
        state.agents.insert(1, "Claude Code".into());
        state.agents.insert(2, "Codex".into());
    }
    let mut pending = Vec::new();
    let now = SystemTime::now();
    if matches!(mode, "upload" | "guard") {
        let paths: Vec<String> = vec![
            "/home/alejandro/Documents/HomeAssistant/backups/2026-11-28/attachments/9e47c3a2d90e4e42a4639df1047ec8f7/nightly-backup/home-assistant-configuration.tar.gz".into(),
            "/srv/homeassistant/imports/maintenance/2026-11-28/configuration/archive/awaiting-validation/nightly-backup/home-assistant-configuration.tar.gz".into(),
        ];
        let warnings = paths
            .iter()
            .zip([
                vela_mcp::path::EMPTY_LOCAL_SCOPE_REASON,
                vela_mcp::path::EMPTY_REMOTE_SCOPE_REASON,
            ])
            .map(|(path, reason)| {
                format!(
                    "{:?}",
                    vela_mcp::PolicyWarning::OutOfScopePath {
                        path: path.clone(),
                        reason: reason.into(),
                    }
                )
            })
            .collect();
        let (_, receive) = broker.preview_approval(Approval {
            id: 0,
            agent: "Claude Code".into(),
            server: name.to_owned(),
            preview: ApprovalPreview {
                operation: "transfer_upload".into(),
                server_id: id.to_owned(),
                paths,
                agent_reason: Some("Upload the Home Assistant configuration archive.".into()),
                warnings,
                ..Default::default()
            },
            deadline: Instant::now() + Duration::from_secs(180),
            rollback: false,
        });
        pending.push(receive);
    }
    if mode == "delete" {
        let (_, receive) = broker.preview_approval(Approval {
            id: 0,
            agent: "Claude Code".into(),
            server: name.to_owned(),
            preview: ApprovalPreview {
                operation: "fs_delete".into(),
                server_id: id.to_owned(),
                paths: vec!["/home/dev/projects/api/build".into()],
                scope_parameter: Some(RECURSIVE.into()),
                agent_reason: Some("Remove the stale build output before rebuilding.".into()),
                ..Default::default()
            },
            deadline: Instant::now() + Duration::from_secs(180),
            rollback: false,
        });
        pending.push(receive);
    }
    if matches!(mode, "patch" | "exec") {
        let deadline = Instant::now() + Duration::from_secs(180);
        for (agent, preview) in [
            ("Claude Code", ApprovalPreview {
                operation: "fs_patch".into(),
                server_id: id.to_owned(),
                paths: vec!["/etc/nginx/sites-available/api.conf".into()],
                agent_reason: Some("Increase proxy_read_timeout to 60 seconds to prevent 504 errors.".into()),
                unified_diff: Some("@@ -1,3 +1,3 @@\n location /api/ {\n-    proxy_read_timeout 15s;\n+    proxy_read_timeout 60s;\n }\n".into()),
                ..Default::default()
            }),
            ("Codex", ApprovalPreview {
                operation: "exec_command".into(),
                server_id: id.to_owned(),
                paths: vec!["/etc/nginx".into()],
                command: Some("sudo nginx -t && sudo systemctl reload nginx".into()),
                agent_reason: Some("Validate the configuration and reload Nginx.".into()),
                warnings: vec!["ContainsSudo".into(), "ShellChaining".into()],
                ..Default::default()
            }),
        ] {
            let (request, receive) = broker.preview_approval(Approval {
                id: 0, agent: agent.into(), server: name.to_owned(), preview, deadline, rollback: true,
            });
            pending.push(receive);
            if mode == "exec" && agent == "Codex" {
                denial = Some((request, "Validate the syntax first"));
            }
        }
    }
    if matches!(mode, "exec" | "activity") {
        let mut state = broker.state();
        for (action, scope, minutes) in [
            (
                "fs_write",
                serde_json::json!([["/srv/api/config.toml"], null, null]),
                14,
            ),
            (
                "exec_command",
                serde_json::json!([
                    ["/etc/nginx"],
                    "sudo nginx -t && sudo systemctl reload nginx",
                    null
                ]),
                4,
            ),
        ] {
            state.jit.grant_scoped_allow(
                id,
                action,
                format!("exact:{scope}"),
                now + Duration::from_secs(minutes * 60 + 35),
            );
        }
    }
    if matches!(mode, "conflict" | "activity") {
        for (index, agent, operation, target, status, detail, backup) in [
            (
                1,
                "Codex",
                "exec_command",
                "nginx -t",
                Status::Auto,
                "Exit code 0",
                None,
            ),
            (
                2,
                "Claude Code",
                "fs_write",
                "/srv/api/config.toml",
                Status::Blocked,
                "Some edits haven’t been uploaded.",
                None,
            ),
            (
                3,
                "Claude Code",
                "fs_patch",
                "/etc/nginx/sites-available/api.conf",
                Status::Approved,
                "4.2 KB backup",
                Some("preview"),
            ),
        ] {
            broker.record(Activity {
                id: index,
                time: now - Duration::from_secs(70 - index * 15),
                agent: agent.to_owned(),
                server: name.to_owned(),
                server_id: Some(id.to_owned()),
                identity: None,
                operation: operation.to_owned(),
                target: target.to_owned(),
                status,
                detail: detail.to_owned(),
                backup_id: backup.map(str::to_owned),
                restoring: false,
            });
        }
        let mut state = broker.state();
        if mode == "activity" {
            state.conflict = None;
        } else if let Some((expiry, _)) = &mut state.conflict {
            *expiry = Instant::now() + Duration::from_secs(180);
        }
    }
    Preview {
        pending,
        denial,
        hold_guard: mode == "guard",
        popover: mode == "activity",
    }
}
