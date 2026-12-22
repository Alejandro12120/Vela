//! The pieces of the permission editors: the shared folders of a server, the
//! pattern lists and how the permission categories read.

use vela_mcp::{
    Decision, PermissionProfile, ServerMcpPolicy, path::valid_scope_pattern,
    presets::PermissionCategory,
};

/// Whether a server shares every folder or only the listed ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderScope {
    EntireServer,
    SelectedFolders,
}

impl FolderScope {
    pub const OPTIONS: [Self; 2] = [Self::EntireServer, Self::SelectedFolders];
    pub const LABELS: [(&'static str, Option<&'static str>); 2] =
        [("Entire Server", None), ("Only These Folders", None)];

    pub fn of(policy: &ServerMcpPolicy) -> Self {
        match policy.allowed_remote_paths.as_slice() {
            [root] if root == "/**" => Self::EntireServer,
            _ => Self::SelectedFolders,
        }
    }

    /// Changes the shared folders of `policy` to this scope. Going from the
    /// entire server to selected folders starts from an empty list.
    pub fn apply(self, policy: &mut ServerMcpPolicy) {
        let previous = Self::of(policy);
        let paths = &mut policy.allowed_remote_paths;
        match self {
            Self::EntireServer => *paths = vec!["/**".into()],
            Self::SelectedFolders if previous == Self::EntireServer => paths.clear(),
            Self::SelectedFolders => {}
        }
    }
}

/// One of the pattern lists of a server or profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    RemoteAllow,
    RemoteDeny,
    LocalAllow,
    CommandAllow,
    CommandDeny,
}

impl Rule {
    pub const ALL: [Self; 5] = [
        Self::RemoteAllow,
        Self::RemoteDeny,
        Self::LocalAllow,
        Self::CommandAllow,
        Self::CommandDeny,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::RemoteAllow => "Allowed Folders",
            Self::RemoteDeny => "Blocked Paths",
            Self::LocalAllow => "Local Transfer Paths",
            Self::CommandAllow => "Allowed Commands",
            Self::CommandDeny => "Blocked Commands",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::RemoteAllow => "/srv/proyecto/**",
            Self::RemoteDeny => "**/.secrets/**",
            Self::LocalAllow => "~/proyectos/**",
            Self::CommandAllow => "systemctl status *",
            Self::CommandDeny => "systemctl stop *",
        }
    }

    /// Whether `value` can join the list; if not, what to say about it.
    pub fn validate(self, value: &str) -> Result<(), &'static str> {
        let valid = match self {
            Self::CommandAllow | Self::CommandDeny => {
                vela_mcp::command::tokenize(value).is_ok_and(|tokens| !tokens.is_empty())
                    && !value.chars().any(char::is_control)
            }
            _ => valid_scope_pattern(value, matches!(self, Self::LocalAllow)),
        };
        if valid {
            Ok(())
        } else {
            Err(match self {
                Self::LocalAllow => {
                    "Enter an absolute path or a pattern starting with ~/ or **/. Omit . and .. path segments."
                }
                Self::CommandAllow | Self::CommandDeny => {
                    "Close any open quotes in the command pattern."
                }
                _ => {
                    "Enter an absolute path or a pattern starting with **/. Omit . and .. path segments."
                }
            })
        }
    }

    pub fn server(self, policy: &mut ServerMcpPolicy) -> &mut Vec<String> {
        match self {
            Self::RemoteAllow => &mut policy.allowed_remote_paths,
            Self::RemoteDeny => &mut policy.denied_remote_paths,
            Self::LocalAllow => &mut policy.allowed_local_paths,
            Self::CommandAllow => &mut policy.allowed_commands,
            Self::CommandDeny => &mut policy.denied_commands,
        }
    }

    pub fn profile(self, profile: &mut PermissionProfile) -> Option<&mut Vec<String>> {
        Some(match self {
            Self::RemoteAllow => &mut profile.default_allowed_remote_paths,
            Self::RemoteDeny => &mut profile.default_denied_remote_paths,
            Self::LocalAllow => return None,
            Self::CommandAllow => &mut profile.allowed_commands,
            Self::CommandDeny => &mut profile.denied_commands,
        })
    }
}

pub fn category_detail(category: PermissionCategory) -> Option<&'static str> {
    (category == PermissionCategory::LookAround)
        .then_some("Files, folders and checks like df, du, ps aux")
}

pub fn category_state(decision: Option<Decision>) -> &'static str {
    match decision {
        Some(Decision::Allow) => "Allowed",
        Some(Decision::Ask) => "Asks first",
        Some(Decision::Deny) => "Never",
        None => "Mixed",
    }
}
