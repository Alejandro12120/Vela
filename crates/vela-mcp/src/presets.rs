//! Perfiles de permisos de fábrica y resolución de perfiles efectivos.

use serde::{Deserialize, Serialize};

use crate::config::{Decision, ExecMode, McpConfig};

/// Denylist de seguridad que ningún perfil ni servidor puede relajar.
pub const CRITICAL_DENIED_PATHS: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/*.pem",
    "**/*.key",
    "**/*id_rsa*",
    "**/*id_ed25519*",
    "/etc/shadow",
    "/etc/gshadow",
    "/root/.ssh/**",
    "**/.ssh/**",
];

/// Devuelve la denylist crítica como cadenas independientes.
pub fn critical_denied_paths() -> Vec<String> {
    CRITICAL_DENIED_PATHS
        .iter()
        .map(|pattern| (*pattern).to_owned())
        .collect()
}

/// Un perfil de permisos, ya sea integrado o definido por la persona.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct PermissionProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub builtin: bool,
    pub fs_list: Decision,
    pub fs_stat: Decision,
    pub fs_read: Decision,
    pub fs_write: Decision,
    pub fs_patch: Decision,
    pub fs_mkdir: Decision,
    pub fs_move: Decision,
    pub fs_delete: Decision,
    pub fs_chmod: Decision,
    pub transfer_upload: Decision,
    pub transfer_download: Decision,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Decision>,
    pub exec_mode: ExecMode,
    pub sudo: Decision,
    pub default_allowed_remote_paths: Vec<String>,
    pub default_denied_remote_paths: Vec<String>,
    pub allowed_commands: Vec<String>,
    pub denied_commands: Vec<String>,
}

impl Default for PermissionProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            builtin: false,
            fs_list: Decision::Ask,
            fs_stat: Decision::Ask,
            fs_read: Decision::Ask,
            fs_write: Decision::Ask,
            fs_patch: Decision::Ask,
            fs_mkdir: Decision::Ask,
            fs_move: Decision::Ask,
            fs_delete: Decision::Ask,
            fs_chmod: Decision::Ask,
            transfer_upload: Decision::Ask,
            transfer_download: Decision::Ask,
            checks: None,
            exec_mode: ExecMode::Disabled,
            sudo: Decision::Deny,
            default_allowed_remote_paths: Vec::new(),
            default_denied_remote_paths: critical_denied_paths(),
            allowed_commands: Vec::new(),
            denied_commands: Vec::new(),
        }
    }
}

impl PermissionProfile {
    pub fn effective_checks(&self) -> Decision {
        self.checks_for(self.exec_mode)
    }

    pub fn checks_for(&self, mode: ExecMode) -> Decision {
        self.checks.unwrap_or(match mode {
            ExecMode::Disabled => Decision::Deny,
            ExecMode::AskAll => Decision::Ask,
            _ => Decision::Allow,
        })
    }

    /// Decisión del perfil para una operación de archivo o transferencia.
    ///
    /// Los nombres son los mismos que usa el simulador (`fs_read`, `fs_write`, …).
    pub fn decision_for(&self, operation: &str) -> Option<Decision> {
        Some(match operation {
            "fs_list" => self.fs_list,
            "fs_stat" => self.fs_stat,
            "fs_read" => self.fs_read,
            "fs_write" => self.fs_write,
            "fs_patch" => self.fs_patch,
            "fs_mkdir" => self.fs_mkdir,
            "fs_move" => self.fs_move,
            "fs_delete" => self.fs_delete,
            "fs_chmod" => self.fs_chmod,
            "transfer_upload" => self.transfer_upload,
            "transfer_download" => self.transfer_download,
            _ => return None,
        })
    }

    /// Combina la denylist crítica con las reglas propias del perfil.
    pub fn denied_paths(&self) -> Vec<String> {
        let mut denied = critical_denied_paths();
        for pattern in &self.default_denied_remote_paths {
            if !denied.contains(pattern) {
                denied.push(pattern.clone());
            }
        }
        denied
    }
}

/// A group of operations presented as one permission in the desktop UI and MCP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionCategory {
    LookAround,
    ChangeFiles,
    DeleteAndPermissions,
    OtherCommands,
    Sudo,
}

impl PermissionCategory {
    pub const ALL: [Self; 5] = [
        Self::LookAround,
        Self::ChangeFiles,
        Self::DeleteAndPermissions,
        Self::OtherCommands,
        Self::Sudo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::LookAround => "Look around",
            Self::ChangeFiles => "Change files",
            Self::DeleteAndPermissions => "Delete & permissions",
            Self::OtherCommands => "Other commands",
            Self::Sudo => "sudo",
        }
    }

    pub fn summary(
        self,
        profile: &PermissionProfile,
        mode: ExecMode,
        sudo: Decision,
    ) -> Option<Decision> {
        fn unanimous(first: Decision, rest: &[Decision]) -> Option<Decision> {
            rest.iter()
                .all(|decision| *decision == first)
                .then_some(first)
        }
        match self {
            Self::LookAround => unanimous(
                profile.fs_list,
                &[
                    profile.fs_stat,
                    profile.fs_read,
                    profile.transfer_download,
                    profile.checks_for(mode),
                ],
            ),
            Self::ChangeFiles => unanimous(
                profile.fs_write,
                &[
                    profile.fs_patch,
                    profile.fs_mkdir,
                    profile.fs_move,
                    profile.transfer_upload,
                ],
            ),
            Self::DeleteAndPermissions => unanimous(profile.fs_delete, &[profile.fs_chmod]),
            Self::OtherCommands => Some(match mode {
                ExecMode::Disabled | ExecMode::AllowlistOnly => Decision::Deny,
                ExecMode::AskAll | ExecMode::Allowlist => Decision::Ask,
                ExecMode::AllowExceptDenylist => Decision::Allow,
            }),
            Self::Sudo => Some(sudo),
        }
    }

    pub fn set(self, profile: &mut PermissionProfile, decision: Decision) {
        match self {
            Self::LookAround => {
                profile.fs_list = decision;
                profile.fs_stat = decision;
                profile.fs_read = decision;
                profile.transfer_download = decision;
                profile.checks = Some(decision);
            }
            Self::ChangeFiles => {
                profile.fs_write = decision;
                profile.fs_patch = decision;
                profile.fs_mkdir = decision;
                profile.fs_move = decision;
                profile.transfer_upload = decision;
            }
            Self::DeleteAndPermissions => {
                profile.fs_delete = decision;
                profile.fs_chmod = decision;
            }
            Self::OtherCommands => {
                // Preserve legacy check behavior when changing an unrelated category.
                profile.checks = Some(profile.effective_checks());
                profile.exec_mode = match decision {
                    Decision::Deny => ExecMode::AllowlistOnly,
                    Decision::Ask => ExecMode::Allowlist,
                    Decision::Allow => ExecMode::AllowExceptDenylist,
                };
            }
            Self::Sudo => profile.sudo = decision,
        }
    }
}

fn base(id: &str, name: &str, description: &str) -> PermissionProfile {
    PermissionProfile {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        builtin: true,
        checks: Some(Decision::Allow),
        ..PermissionProfile::default()
    }
}

/// Los tres perfiles de fábrica, en el orden en que se muestran en Ajustes.
pub fn builtin_profiles() -> Vec<PermissionProfile> {
    vec![
        readonly_profile(),
        supervised_profile(),
        development_profile(),
    ]
}

/// Busca un perfil integrado por identificador.
pub fn builtin_profile(id: &str) -> Option<PermissionProfile> {
    builtin_profiles()
        .into_iter()
        .find(|profile| profile.id == id)
}

/// Resuelve un perfil: los perfiles del usuario (incluidos los editados) ganan
/// sobre los integrados con el mismo identificador.
pub fn resolve_profile(config: &McpConfig, id: &str) -> Option<PermissionProfile> {
    config
        .profiles
        .iter()
        .find(|profile| profile.id == id)
        .cloned()
        .or_else(|| builtin_profile(id))
}

/// Built-in levels in display order, followed by custom profiles.
pub fn all_profiles(config: &McpConfig) -> Vec<PermissionProfile> {
    builtin_profiles()
        .into_iter()
        .filter(|builtin| {
            !config
                .profiles
                .iter()
                .any(|profile| profile.id == builtin.id)
        })
        .chain(config.profiles.iter().cloned())
        .collect()
}

pub fn readonly_profile() -> PermissionProfile {
    PermissionProfile {
        fs_list: Decision::Allow,
        fs_stat: Decision::Allow,
        fs_read: Decision::Allow,
        fs_write: Decision::Deny,
        fs_patch: Decision::Deny,
        fs_mkdir: Decision::Deny,
        fs_move: Decision::Deny,
        fs_delete: Decision::Deny,
        fs_chmod: Decision::Deny,
        transfer_upload: Decision::Deny,
        transfer_download: Decision::Allow,
        exec_mode: ExecMode::AllowlistOnly,
        ..base(
            "readonly",
            "Read Only",
            "Browses and reads files and runs checks like df, du or ps aux. Never changes anything.",
        )
    }
}

pub fn supervised_profile() -> PermissionProfile {
    PermissionProfile {
        fs_write: Decision::Ask,
        fs_patch: Decision::Ask,
        fs_mkdir: Decision::Ask,
        fs_move: Decision::Ask,
        fs_delete: Decision::Ask,
        fs_chmod: Decision::Ask,
        transfer_upload: Decision::Ask,
        exec_mode: ExecMode::Allowlist,
        id: "supervised".into(),
        name: "Ask Before Changes".into(),
        description: "Reads and runs checks freely. Asks you before any change or other command."
            .into(),
        ..readonly_profile()
    }
}

pub fn development_profile() -> PermissionProfile {
    PermissionProfile {
        fs_write: Decision::Allow,
        fs_patch: Decision::Allow,
        fs_mkdir: Decision::Allow,
        fs_move: Decision::Allow,
        transfer_upload: Decision::Allow,
        sudo: Decision::Ask,
        id: "development".into(),
        name: "Read & Write".into(),
        description:
            "Creates, edits and moves files freely. Asks before deleting, other commands or sudo."
                .into(),
        ..supervised_profile()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_builtin_profiles_with_expected_ids_and_labels() {
        let profiles = builtin_profiles();
        assert_eq!(profiles.len(), 3);
        assert_eq!(
            profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["readonly", "supervised", "development"]
        );
        assert_eq!(
            profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["Read Only", "Ask Before Changes", "Read & Write"]
        );
        assert_eq!(
            profiles
                .iter()
                .map(|p| p.description.as_str())
                .collect::<Vec<_>>(),
            [
                "Browses and reads files and runs checks like df, du or ps aux. Never changes anything.",
                "Reads and runs checks freely. Asks you before any change or other command.",
                "Creates, edits and moves files freely. Asks before deleting, other commands or sudo.",
            ]
        );
        use Decision::{Allow, Ask, Deny};
        for (profile, expected) in profiles.iter().zip([
            [Allow, Deny, Deny, Deny, Deny],
            [Allow, Ask, Ask, Ask, Deny],
            [Allow, Allow, Ask, Ask, Ask],
        ]) {
            assert!(profile.allowed_commands.is_empty());
            assert_eq!(profile.checks, Some(Allow));
            assert_eq!(
                PermissionCategory::ALL.map(|category| category.summary(
                    profile,
                    profile.exec_mode,
                    profile.sudo
                )),
                expected.map(Some)
            );
        }
        assert!(profiles.iter().all(|profile| profile.builtin));
    }

    #[test]
    fn readonly_allows_reads_and_download_but_denies_delete() {
        let profile = readonly_profile();
        assert_eq!(profile.fs_list, Decision::Allow);
        assert_eq!(profile.fs_stat, Decision::Allow);
        assert_eq!(profile.fs_read, Decision::Allow);
        assert_eq!(profile.fs_delete, Decision::Deny);
        assert_eq!(profile.fs_write, Decision::Deny);
        assert_eq!(profile.fs_patch, Decision::Deny);
        assert_eq!(profile.fs_mkdir, Decision::Deny);
        assert_eq!(profile.fs_move, Decision::Deny);
        assert_eq!(profile.fs_chmod, Decision::Deny);
        assert_eq!(profile.transfer_upload, Decision::Deny);
        assert_eq!(profile.transfer_download, Decision::Allow);
        assert_eq!(profile.exec_mode, ExecMode::AllowlistOnly);
        assert_eq!(profile.sudo, Decision::Deny);
    }

    #[test]
    fn development_permits_editing_and_asks_for_elevation() {
        let profile = development_profile();
        for operation in [
            "fs_write",
            "fs_patch",
            "fs_mkdir",
            "fs_move",
            "transfer_upload",
            "transfer_download",
        ] {
            assert_eq!(profile.decision_for(operation), Some(Decision::Allow));
        }
        for operation in ["fs_delete", "fs_chmod"] {
            assert_eq!(profile.decision_for(operation), Some(Decision::Ask));
        }
        assert_eq!(profile.exec_mode, ExecMode::Allowlist);
        assert_eq!(profile.sudo, Decision::Ask);
    }

    #[test]
    fn supervised_asks_for_every_write() {
        let profile = supervised_profile();
        assert_eq!(profile.fs_read, Decision::Allow);
        for operation in [
            "fs_write",
            "fs_patch",
            "fs_mkdir",
            "fs_move",
            "fs_delete",
            "fs_chmod",
            "transfer_upload",
        ] {
            assert_eq!(profile.decision_for(operation), Some(Decision::Ask));
        }
        assert_eq!(profile.exec_mode, ExecMode::Allowlist);
        assert_eq!(profile.sudo, Decision::Deny);
    }

    #[test]
    fn every_profile_includes_the_critical_denylist() {
        for profile in builtin_profiles() {
            for pattern in CRITICAL_DENIED_PATHS {
                assert!(
                    profile
                        .default_denied_remote_paths
                        .contains(&(*pattern).to_owned()),
                    "{} is missing {}",
                    profile.id,
                    pattern
                );
            }
            for pattern in CRITICAL_DENIED_PATHS {
                assert!(
                    profile.denied_paths().contains(&(*pattern).to_owned()),
                    "{} is missing {} in effective denylist",
                    profile.id,
                    pattern
                );
            }
        }
    }

    #[test]
    fn resolve_profile_prefers_user_profiles_then_builtins() {
        let mut config = McpConfig::default();
        assert_eq!(resolve_profile(&config, "readonly").unwrap().id, "readonly");
        let mut custom = PermissionProfile {
            id: "readonly".to_owned(),
            name: "Mío".to_owned(),
            ..PermissionProfile::default()
        };
        custom.fs_write = Decision::Allow;
        config.profiles.push(custom);
        let resolved = resolve_profile(&config, "readonly").unwrap();
        assert_eq!(resolved.name, "Mío");
        assert_eq!(resolved.fs_write, Decision::Allow);
        assert!(resolve_profile(&config, "inexistente").is_none());
        assert_eq!(all_profiles(&config).len(), 3);
    }
}
