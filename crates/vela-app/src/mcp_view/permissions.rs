use vela_mcp::{
    Decision, ServerAvailability, config::ExecMode, path::valid_scope_pattern,
    presets::PermissionCategory,
};

use super::*;
use crate::{
    components::{
        radio::radio_dot,
        segmented::{optional_segmented, segmented},
    },
    mcp_model::{
        availability_allowed, decision_label, exec_label, permission_save_hint, profile_usage,
        server_permission_issue, valid_notes,
    },
    workspace::settings_view::settings_group,
};

type DialogContent = (SharedString, AnyElement, String, Option<&'static str>, bool);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FolderScope {
    EntireServer,
    SelectedFolders,
}

impl FolderScope {
    const OPTIONS: [Self; 2] = [Self::EntireServer, Self::SelectedFolders];
    const LABELS: [(&str, Option<&str>); 2] =
        [("Entire Server", None), ("Only These Folders", None)];
}

impl ServerDraft {
    fn folder_scope(&self) -> FolderScope {
        match self.policy.allowed_remote_paths.as_slice() {
            [root] if root == "/**" => FolderScope::EntireServer,
            _ => FolderScope::SelectedFolders,
        }
    }

    fn set_folder_scope(&mut self, scope: FolderScope) {
        let previous = self.folder_scope();
        let paths = &mut self.policy.allowed_remote_paths;
        match scope {
            FolderScope::EntireServer => *paths = vec!["/**".into()],
            FolderScope::SelectedFolders if previous == FolderScope::EntireServer => paths.clear(),
            FolderScope::SelectedFolders => {}
        }
    }

    fn advanced_count(&self, cx: &App) -> usize {
        let policy = &self.policy;
        [
            policy.exec_mode.is_some(),
            policy.sudo.is_some(),
            policy.hide_server_identity.is_some(),
            optional_text(&self.notes, cx).is_some(),
        ]
        .into_iter()
        .filter(|custom| *custom)
        .count()
            + policy.allowed_commands.len()
            + policy.denied_commands.len()
            + policy.denied_remote_paths.len()
            + policy.allowed_local_paths.len()
            + policy.scoped_rules.len()
    }
}

#[derive(Clone, Copy)]
enum Rule {
    RemoteAllow,
    RemoteDeny,
    LocalAllow,
    CommandAllow,
    CommandDeny,
}

impl Rule {
    const ALL: [Self; 5] = [
        Self::RemoteAllow,
        Self::RemoteDeny,
        Self::LocalAllow,
        Self::CommandAllow,
        Self::CommandDeny,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::RemoteAllow => "Allowed Folders",
            Self::RemoteDeny => "Blocked Paths",
            Self::LocalAllow => "Local Transfer Paths",
            Self::CommandAllow => "Allowed Commands",
            Self::CommandDeny => "Blocked Commands",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::RemoteAllow => "/srv/proyecto/**",
            Self::RemoteDeny => "**/.secrets/**",
            Self::LocalAllow => "~/proyectos/**",
            Self::CommandAllow => "systemctl status *",
            Self::CommandDeny => "systemctl stop *",
        }
    }

    fn validate(self, value: &str) -> Result<(), &'static str> {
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

    fn server(self, policy: &mut ServerMcpPolicy) -> &mut Vec<String> {
        match self {
            Self::RemoteAllow => &mut policy.allowed_remote_paths,
            Self::RemoteDeny => &mut policy.denied_remote_paths,
            Self::LocalAllow => &mut policy.allowed_local_paths,
            Self::CommandAllow => &mut policy.allowed_commands,
            Self::CommandDeny => &mut policy.denied_commands,
        }
    }

    fn profile(self, profile: &mut PermissionProfile) -> Option<&mut Vec<String>> {
        Some(match self {
            Self::RemoteAllow => &mut profile.default_allowed_remote_paths,
            Self::RemoteDeny => &mut profile.default_denied_remote_paths,
            Self::LocalAllow => return None,
            Self::CommandAllow => &mut profile.allowed_commands,
            Self::CommandDeny => &mut profile.denied_commands,
        })
    }
}

impl RuleInputs {
    fn new(cx: &mut Context<Workspace>) -> Self {
        Self {
            fields: Rule::ALL
                .into_iter()
                .map(|rule| {
                    (
                        rule.label(),
                        input(cx, rule.label(), "", rule.placeholder(), true),
                    )
                })
                .collect(),
            error: None,
        }
    }

    fn empty(&self, cx: &App) -> bool {
        self.fields
            .values()
            .all(|field| field.read(cx).value().trim().is_empty())
    }

    fn clear(&mut self, rule: Rule, window: &mut Window, cx: &mut Context<Workspace>) {
        let label = rule.label();
        self.fields[label].update(cx, |field, cx| field.set_value("", window, cx));
        if self.error.is_some_and(|(field, _)| field == label) {
            self.error = None;
        }
    }
}

fn optional_text(input: &Entity<TextInput>, cx: &App) -> Option<String> {
    let value = input.read(cx).value();
    (!value.trim().is_empty()).then(|| value.to_owned())
}

const DECISIONS: [Decision; 3] = [Decision::Allow, Decision::Ask, Decision::Deny];

macro_rules! render_operations {
    ($this:expr, $profile:expr, $readonly:expr, $theme:expr, $cx:expr; $($field:ident => $label:literal),*) => {
        vec![$(permission_row($label, Some(technical(stringify!($field), $theme)),
            if $readonly {
                muted(decision_label($profile.$field), $theme).into_any_element()
            } else {
                segmented(stringify!($field), $label, &DECISIONS.map(|decision| (decision_label(decision), None)),
                    DECISIONS.iter().position(|mode| *mode == $profile.$field).unwrap(), $theme,
                    on_segment($cx, |this, index, _, cx| {
                        if let Some(View::Profile(draft)) = &mut this.mcp.dialog {
                            draft.profile.$field = DECISIONS[index];
                            cx.notify();
                        }
                    })).focus(|style| style).focus_visible(move |style| style.border_color($theme.accent)).into_any_element()
            })),*]
    }
}

impl Workspace {
    pub(in crate::workspace) fn open_mcp_server(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dialog.is_some() || self.mcp.is_open() || self.mcp.saving {
            return;
        }
        self.make_server_draft(id, cx);
        self.start_mcp(window, cx);
        self.load_mcp(window, cx);
    }

    pub(super) fn make_server_draft(&mut self, id: String, cx: &mut Context<Self>) {
        let policy = self
            .mcp
            .config()
            .and_then(|config| config.servers.get(&id))
            .cloned()
            .unwrap_or_else(|| ServerMcpPolicy {
                allowed_remote_paths: vec!["/**".into()],
                ..ServerMcpPolicy::default()
            });
        let notes = input(
            cx,
            "Notes for Agents",
            policy.notes.as_deref().unwrap_or(""),
            "Enter a note",
            false,
        );
        self.mcp.dialog = Some(View::Server(Box::new(ServerDraft {
            id,
            initial: policy.clone(),
            advanced: crate::dev::mcp_advanced(),
            policy,
            notes,
            rules: RuleInputs::new(cx),
        })));
    }

    pub(super) fn open_mcp_profile(
        &mut self,
        id: String,
        duplicate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.mcp.config() else {
            return;
        };
        let Some(mut profile) = (if duplicate {
            presets::builtin_profile(&id)
        } else {
            presets::resolve_profile(config, &id)
        }) else {
            return;
        };
        let readonly = !duplicate && !config.profiles.iter().any(|own| own.id == id);
        let initial = if duplicate {
            let mut index = 1;
            loop {
                let id = format!("{}-copia-{index}", profile.id);
                if presets::resolve_profile(config, &id).is_none() {
                    profile.id = id;
                    break;
                }
                index += 1;
            }
            profile.name.push_str(" Copy");
            profile.builtin = false;
            None
        } else {
            Some(profile.clone())
        };
        let name = input(cx, "Profile Name", &profile.name, "Name", false);
        let description = input(
            cx,
            "Description",
            &profile.description,
            "Describe this profile",
            false,
        );
        self.clear_mcp_select();
        self.mcp.dialog = Some(View::Profile(Box::new(ProfileDraft {
            readonly,
            advanced: false,
            initial,
            profile,
            name,
            description,
            rules: RuleInputs::new(cx),
        })));
        self.start_mcp(window, cx);
    }

    pub(super) fn mcp_has_draft_changes(&self, cx: &App) -> bool {
        match self.mcp.dialog.as_ref() {
            Some(View::Server(draft)) => {
                draft.policy != draft.initial
                    || optional_text(&draft.notes, cx) != draft.initial.notes
                    || !draft.rules.empty(cx)
            }
            Some(View::Profile(draft)) if !draft.readonly => {
                draft.initial.as_ref() != Some(&draft.profile)
                    || draft.name.read(cx).value() != draft.profile.name
                    || draft.description.read(cx).value() != draft.profile.description
                    || !draft.rules.empty(cx)
            }
            _ => false,
        }
    }

    pub(super) fn submit_permissions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rule = match self.mcp.dialog.as_ref() {
            Some(View::Server(draft)) => Some(&draft.rules),
            Some(View::Profile(draft)) => Some(&draft.rules),
            _ => None,
        }
        .and_then(|rules| {
            Rule::ALL.into_iter().find(|rule| {
                rules.fields[rule.label()]
                    .focus_handle(cx)
                    .is_focused(window)
            })
        });
        if let Some(rule) = rule {
            self.add_mcp_rule(rule, window, cx);
            return;
        }
        if let Some(View::Server(draft)) = &self.mcp.dialog
            && self.server_save_hint(draft, cx).is_none()
        {
            let mut policy = draft.policy.clone();
            policy.notes = optional_text(&draft.notes, cx);
            let id = draft.id.clone();
            self.save_mcp(window, cx, true, move |config| {
                config.servers.insert(id, policy);
            });
        } else if let Some(View::Profile(draft)) = &self.mcp.dialog
            && self.profile_save_hint(draft, cx).is_none()
        {
            let mut profile = draft.profile.clone();
            profile.name = draft.name.read(cx).value().trim().to_owned();
            profile.description = draft.description.read(cx).value().trim().to_owned();
            self.save_mcp(window, cx, true, move |config| {
                if let Some(existing) = config
                    .profiles
                    .iter_mut()
                    .find(|existing| existing.id == profile.id)
                {
                    *existing = profile;
                } else {
                    config.profiles.push(profile);
                }
            });
        }
    }

    fn permissions_busy_hint(&self) -> Option<&'static str> {
        if self.mcp.conflict {
            Some("Reload the configuration to save changes.")
        } else if self.mcp.saving {
            Some("Saving changes…")
        } else if self.mcp.loading {
            Some("Loading mcp.toml…")
        } else if self.mcp.busy() {
            Some("An MCP operation is in progress.")
        } else {
            None
        }
    }

    fn server_save_hint(&self, draft: &ServerDraft, cx: &App) -> Option<&'static str> {
        let blocked = self.permissions_busy_hint().or_else(|| {
            let Some(config) = self.mcp.config() else {
                return Some("The MCP configuration is unavailable.");
            };
            let auth = self
                .servers
                .iter()
                .find(|server| server.id == draft.id)
                .map(|server| &server.auth);
            if draft.policy.allowed_remote_paths.is_empty()
                && presets::resolve_profile(config, &draft.policy.profile_id)
                    .is_some_and(|profile| profile.default_allowed_remote_paths.is_empty())
            {
                return Some("Add a shared folder or choose Entire Server.");
            }
            server_permission_issue(
                config,
                &draft.policy,
                auth,
                draft.notes.read(cx).value(),
                draft.initial.notes.as_deref(),
            )
        });
        permission_save_hint(
            blocked,
            !draft.rules.empty(cx),
            draft.policy != draft.initial || optional_text(&draft.notes, cx) != draft.initial.notes,
        )
    }

    fn profile_save_hint(&self, draft: &ProfileDraft, cx: &App) -> Option<&'static str> {
        let name = draft.name.read(cx).value();
        let blocked = self.permissions_busy_hint().or_else(|| {
            if self.mcp.config().is_none() {
                Some("The MCP configuration is unavailable.")
            } else if draft.readonly {
                Some("This is a built-in profile.")
            } else if draft.initial.is_some()
                && self.mcp.config().is_some_and(|config| {
                    !config
                        .profiles
                        .iter()
                        .any(|profile| profile.id == draft.profile.id)
                })
            {
                Some("This profile no longer exists.")
            } else if name.trim().is_empty() || !valid_notes(name) {
                Some("Enter a profile name without control characters.")
            } else if !valid_notes(draft.description.read(cx).value()) {
                Some("Enter a description without control characters.")
            } else {
                None
            }
        });
        permission_save_hint(
            blocked,
            !draft.rules.empty(cx),
            self.mcp_has_draft_changes(cx),
        )
    }

    pub(super) fn delete_mcp_profile(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .mcp
            .config()
            .is_some_and(|config| profile_usage(config, &id) == 0)
        {
            self.save_mcp(window, cx, true, move |config| {
                config.profiles.retain(|profile| profile.id != id)
            });
        }
    }

    pub(super) fn preset_choices(&self, theme: Theme, cx: &Context<Self>) -> Div {
        stack()
            .child(muted(
                "Choose a built-in profile to use as a starting point.",
                theme,
            ))
            .children(presets::builtin_profiles().into_iter().map(|profile| {
                small(
                    format!("duplicate-profile-{}", profile.id),
                    profile.name,
                    theme,
                    cx.listener(move |this, _, window, cx| {
                        this.open_mcp_profile(profile.id.clone(), true, window, cx);
                    }),
                )
                .justify_start()
            }))
    }

    pub(super) fn server_dialog(
        &self,
        draft: &ServerDraft,
        theme: Theme,
        cx: &Context<Self>,
    ) -> DialogContent {
        let name = self.servers.iter().find(|server| server.id == draft.id);
        let title = format!(
            "{} · MCP Access",
            name.map_or("Server", |server| server.display_name())
        )
        .into();
        let (Some(server), Some(config)) = (name, self.mcp.config()) else {
            let body = stack()
                .children(self.mcp_error(theme, cx))
                .when(self.mcp.loading, |body| {
                    body.child(muted("Loading mcp.toml…", theme))
                });
            return (
                title,
                body.into_any_element(),
                self.server_save_hint(draft, cx)
                    .unwrap_or("Saved in mcp.toml")
                    .into(),
                Some("Save"),
                false,
            );
        };
        let policy = &draft.policy;
        let profile = presets::resolve_profile(config, &policy.profile_id);
        let profile_name = profile
            .as_ref()
            .map_or("Profile not found", |profile| profile.name.as_str());
        let folders = draft.folder_scope();
        let inherited_folders = profile.as_ref().map_or(&[][..], |profile| {
            profile.default_allowed_remote_paths.as_slice()
        });
        let mut permissions = vec![permission_field_row(
            "Permission",
            profile
                .as_ref()
                .filter(|profile| !profile.description.is_empty())
                .map(|profile| muted(profile.description.clone(), theme)),
            self.mcp_select(
                "mcp-server-profile",
                profile_name.to_owned(),
                presets::all_profiles(config)
                    .into_iter()
                    .map(|profile| (profile.id, profile.name))
                    .collect(),
                &policy.profile_id,
                theme,
                cx,
                |this, id, _, _| {
                    if let Some(View::Server(draft)) = &mut this.mcp.dialog {
                        draft.policy.profile_id = id;
                    }
                },
            ),
        )];
        if let Some(profile) = &profile {
            permissions.extend(PermissionCategory::ALL.map(|category| {
                summary_row(
                    category,
                    category.summary(
                        profile,
                        policy.exec_mode.unwrap_or(profile.exec_mode),
                        policy.sudo.unwrap_or(profile.sudo),
                    ),
                    theme,
                )
            }));
        }
        permissions.push(permission_row(
            "Folders",
            Some(folder_description(folders, theme)),
            segmented(
                "mcp-folder-scope",
                "Folders",
                &FolderScope::LABELS,
                FolderScope::OPTIONS
                    .iter()
                    .position(|scope| *scope == folders)
                    .unwrap(),
                theme,
                on_segment(cx, |this, index, window, cx| {
                    if let Some(View::Server(draft)) = &mut this.mcp.dialog {
                        let scope = FolderScope::OPTIONS[index];
                        draft.set_folder_scope(scope);
                        if scope != FolderScope::SelectedFolders {
                            draft.rules.clear(Rule::RemoteAllow, window, cx);
                        }
                        cx.notify();
                    }
                }),
            )
            .focus(|style| style)
            .focus_visible(move |style| style.border_color(theme.accent)),
        ));
        if folders == FolderScope::SelectedFolders {
            permissions.push(
                self.rule_list(
                    Rule::RemoteAllow,
                    &policy.allowed_remote_paths,
                    &[],
                    Some(&draft.rules),
                    theme,
                    cx,
                )
                .when(
                    policy.allowed_remote_paths.is_empty() && !inherited_folders.is_empty(),
                    |row| {
                        row.child(ellipsis(
                            "mcp-inherited-folders",
                            format!(
                                "Folders from the profile · {}",
                                inherited_folders.join(" · ")
                            ),
                            theme,
                        ))
                    },
                ),
            );
        }

        let advanced_count = draft.advanced_count(cx);
        let body = stack()
            .gap_3()
            .children(self.mcp_error(theme, cx))
            .child(
                div().flex().items_center().gap_2().justify_between().child(
                    ellipsis(
                        "mcp-endpoint",
                        format!("{}@{}:{}", server.user, server.host, server.port),
                        theme,
                    )
                    .font_family(crate::theme::monospace())
                    .flex_1(),
                ),
            )
            .child(self.availability_rows(policy.availability, &server.auth, theme, cx))
            .child(permission_group("Permissions", None, permissions, theme))
            .child(
                div()
                    .id("mcp-advanced-toggle")
                    .debug_selector(|| "mcp-advanced-toggle".to_owned())
                    .role(gpui::Role::Button)
                    .aria_expanded(draft.advanced)
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(28.))
                    .px_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .text_size(px(13.))
                    .text_color(theme.secondary_text)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(theme.text).bg(theme.hover))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .child(
                        icon(if draft.advanced {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(14.))
                        .text_color(theme.secondary_text),
                    )
                    .child(heading("Advanced Settings"))
                    .when(advanced_count > 0, |row| {
                        row.child(badge(advanced_count.to_string(), Tone::Neutral, theme))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(View::Server(draft)) = &mut this.mcp.dialog {
                            draft.advanced = !draft.advanced;
                            cx.notify();
                        }
                    })),
            )
            .when(draft.advanced, |body| {
                body.child(self.server_advanced(draft, profile.as_ref(), config, theme, cx))
            });
        let hint = self.server_save_hint(draft, cx);
        (
            title,
            body.into_any_element(),
            hint.unwrap_or("Saved in mcp.toml").into(),
            Some("Save"),
            hint.is_none(),
        )
    }

    fn server_advanced(
        &self,
        draft: &ServerDraft,
        profile: Option<&PermissionProfile>,
        config: &McpConfig,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let policy = &draft.policy;
        let inherited_exec = profile.map(|profile| profile.exec_mode);
        let mut commands = vec![
            self.exec_control((policy.exec_mode, inherited_exec), false, false, theme, cx),
            self.sudo_control(
                (policy.sudo, profile.map(|profile| profile.sudo)),
                false,
                false,
                theme,
                cx,
            ),
        ];
        for (rule, own, inherited) in [
            (
                Rule::CommandAllow,
                &policy.allowed_commands,
                profile.map(|profile| &profile.allowed_commands),
            ),
            (
                Rule::CommandDeny,
                &policy.denied_commands,
                profile.map(|profile| &profile.denied_commands),
            ),
        ] {
            commands.push(
                self.rule_list(rule, own, &[], Some(&draft.rules), theme, cx)
                    .when_some(inherited.filter(|rules| !rules.is_empty()), |row, rules| {
                        row.child(ellipsis(
                            format!("{}-inherited", rule.label()),
                            format!("From the profile · {}", rules.join(" · ")),
                            theme,
                        ))
                    }),
            );
        }

        let mut paths = Vec::new();
        let blocked = profile.map(|profile| {
            profile
                .default_denied_remote_paths
                .iter()
                .filter(|path| !presets::CRITICAL_DENIED_PATHS.contains(&path.as_str()))
                .map(String::as_str)
                .collect::<Vec<_>>()
        });
        paths.extend([
            self.rule_list(
                Rule::RemoteDeny,
                &policy.denied_remote_paths,
                &[],
                Some(&draft.rules),
                theme,
                cx,
            )
            .when_some(
                blocked.filter(|blocked| !blocked.is_empty()),
                |row, blocked| {
                    row.child(ellipsis(
                        "mcp-inherited-denied-paths",
                        format!("Blocked by the profile · {}", blocked.join(" · ")),
                        theme,
                    ))
                },
            ),
            self.rule_list(
                Rule::LocalAllow,
                &policy.allowed_local_paths,
                &[],
                Some(&draft.rules),
                theme,
                cx,
            ),
        ]);

        stack()
            .gap_3()
            .child(permission_group("Commands", None, commands, theme))
            .child(permission_group(
                "Protected and Local Paths",
                Some("Vela always protects .env, .ssh, private keys, and /etc/shadow."),
                paths,
                theme,
            ))
            .child(permission_group(
                "Privacy and Notes",
                None,
                vec![
                    permission_row(
                        "Hide Server Address",
                        Some(muted(
                            format!(
                                "Global setting is {}.",
                                if config.hide_server_identity {
                                    "on"
                                } else {
                                    "off"
                                }
                            ),
                            theme,
                        )),
                        segmented(
                            "mcp-server-hide",
                            "Hide Server Address",
                            &[("Inherit", None), ("Yes", None), ("No", None)],
                            match policy.hide_server_identity {
                                None => 0,
                                Some(true) => 1,
                                Some(false) => 2,
                            },
                            theme,
                            on_segment(cx, |this, index, _, cx| {
                                if let Some(View::Server(draft)) = &mut this.mcp.dialog {
                                    draft.policy.hide_server_identity =
                                        [None, Some(true), Some(false)][index];
                                    cx.notify();
                                }
                            }),
                        )
                        .focus(|style| style)
                        .focus_visible(move |style| style.border_color(theme.accent)),
                    ),
                    permission_field_row(
                        "Notes for Agents",
                        Some(technical_sentence(
                            "Share a short note with agents through",
                            "list_servers",
                            ".",
                            theme,
                        )),
                        draft.notes.clone(),
                    ),
                ],
                theme,
            ))
            .when(!policy.scoped_rules.is_empty(), |body| {
                let rows = policy
                    .scoped_rules
                    .iter()
                    .enumerate()
                    .map(|(index, rule)| {
                        let label = crate::mcp_model::scope_label(&rule.scope);
                        permission_row(
                            rule.operation.clone(),
                            Some(technical(label, theme)),
                            small_button(
                                ("mcp-remove-scoped", index),
                                "Remove",
                                Variant::Secondary,
                                theme,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(View::Server(draft)) = &mut this.mcp.dialog
                                        && index < draft.policy.scoped_rules.len()
                                    {
                                        draft.policy.scoped_rules.remove(index);
                                        cx.notify();
                                    }
                                }),
                            ),
                        )
                    })
                    .collect();
                body.child(permission_group(
                    "Saved Approval Rules",
                    Some("Each rule applies to a specific operation and destination."),
                    rows,
                    theme,
                ))
            })
    }

    fn availability_rows(
        &self,
        selected: ServerAvailability,
        auth: &vela_core::Auth,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        use ServerAvailability::*;
        let options = [
            (Disabled, "Off", "Hide this server from"),
            (
                ConnectedOnly,
                "When Connected",
                "Use an existing connection in Vela.",
            ),
            (
                OnDemandAsk,
                "On Demand with Approval",
                "Ask before opening a connection.",
            ),
            (
                Headless,
                "Unattended",
                "Connect with an SSH key. Elevated privileges require approval.",
            ),
        ];
        let rows = options
            .into_iter()
            .enumerate()
            .map(|(i, (mode, label, description))| {
                let enabled = availability_allowed(mode, auth);
                let row = div()
                    .id(("mcp-access-mode", i))
                    .role(gpui::Role::RadioButton)
                    .aria_label(label)
                    .aria_selected(selected == mode)
                    .when(!enabled, |row| row.aria_description("Unavailable"))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .when(selected == mode, |row| row.bg(theme.selection))
                    .child(radio_dot(selected == mode, theme))
                    .child(stack().min_w_0().flex_1().gap_0().child(heading(label)).child(if !enabled {
                        muted(
                            "Unattended access requires an SSH key. This server uses a password.",
                            theme,
                        )
                    } else if mode == Disabled {
                        technical_sentence(description, "list_servers", ".", theme)
                    } else {
                        muted(description, theme)
                    }));
                let row = if enabled {
                    row.tab_index(0)
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.hover))
                        .focus(|style| style)
                        .focus_visible(move |style| style.border_color(theme.accent))
                        .on_key_down(|event, window, cx| match event.keystroke.key.as_str() {
                            "down" => {
                                cx.stop_propagation();
                                window.focus_next(cx);
                            }
                            "up" => {
                                cx.stop_propagation();
                                window.focus_prev(cx);
                            }
                            _ => {}
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(View::Server(draft)) = &mut this.mcp.dialog {
                                draft.policy.availability = mode;
                                cx.notify();
                            }
                        }))
                } else {
                    row.opacity(0.65)
                };
                div().child(row)
            })
            .collect();
        stack()
            .gap_1()
            .child(heading("Access"))
            .child(settings_group(theme, rows))
    }

    pub(super) fn profile_dialog(
        &self,
        draft: &ProfileDraft,
        theme: Theme,
        cx: &Context<Self>,
    ) -> DialogContent {
        let readonly = draft.readonly;
        let profile = &draft.profile;
        let title = if readonly {
            profile.name.clone()
        } else if draft.initial.is_none() {
            "New Profile".into()
        } else {
            "Edit Profile".into()
        };
        let count = self
            .mcp
            .config()
            .map_or(0, |config| profile_usage(config, &profile.id));
        let body = stack()
            .gap_3()
            .children(self.mcp_error(theme, cx))
            .when(readonly, |body| {
                let id = profile.id.clone();
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(badge("Built-in", Tone::Neutral, theme))
                        .child(small(
                            "mcp-duplicate-profile",
                            "Duplicate…",
                            theme,
                            cx.listener(move |this, _, window, cx| {
                                this.open_mcp_profile(id.clone(), true, window, cx);
                            }),
                        )),
                )
            })
            .when(!readonly, |body| {
                body.child(
                    stack()
                        .gap_1()
                        .child(heading("Profile Name"))
                        .child(draft.name.clone()),
                )
            })
            .when(readonly && !profile.description.is_empty(), |body| {
                body.child(muted(profile.description.clone(), theme))
            })
            .when(!readonly, |body| {
                body.child(
                    stack()
                        .gap_1()
                        .child(heading("Description"))
                        .child(draft.description.clone()),
                )
            })
            .child(permission_group(
                "Permissions",
                None,
                PermissionCategory::ALL
                    .into_iter()
                    .map(|category| self.category_control(category, draft, theme, cx))
                    .collect(),
                theme,
            ))
            .child(
                div()
                    .id("mcp-profile-advanced")
                    .debug_selector(|| "mcp-profile-advanced".into())
                    .role(gpui::Role::Button)
                    .aria_label("Advanced")
                    .aria_expanded(draft.advanced)
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(28.))
                    .px_1()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .text_size(px(13.))
                    .text_color(theme.secondary_text)
                    .cursor_pointer()
                    .hover(move |style| style.text_color(theme.text).bg(theme.hover))
                    .focus_visible(move |style| style.border_color(theme.accent))
                    .child(
                        icon(if draft.advanced {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(px(14.))
                        .text_color(theme.secondary_text),
                    )
                    .child(heading("Advanced"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss_mcp_select(window, cx);
                        if let Some(View::Profile(draft)) = &mut this.mcp.dialog {
                            draft.advanced = !draft.advanced;
                            cx.notify();
                        }
                    })),
            )
            .when(draft.advanced, |body| {
                let rules = (!readonly).then_some(&draft.rules);
                let mut commands = vec![
                    permission_row(
                        "Checks",
                        Some(technical("checks", theme)),
                        if readonly {
                            muted(decision_label(profile.effective_checks()), theme)
                                .into_any_element()
                        } else {
                            segmented(
                                "mcp-profile-checks",
                                "Checks",
                                &DECISIONS.map(|decision| (decision_label(decision), None)),
                                DECISIONS
                                    .iter()
                                    .position(|decision| *decision == profile.effective_checks())
                                    .unwrap(),
                                theme,
                                on_segment(cx, |this, index, _, cx| {
                                    if let Some(View::Profile(draft)) = &mut this.mcp.dialog {
                                        draft.profile.checks = Some(DECISIONS[index]);
                                        cx.notify();
                                    }
                                }),
                            )
                            .focus(|style| style)
                            .focus_visible(move |style| style.border_color(theme.accent))
                            .into_any_element()
                        },
                    ),
                    self.exec_control((Some(profile.exec_mode), None), true, readonly, theme, cx),
                    self.rule_list(
                        Rule::CommandAllow,
                        &profile.allowed_commands,
                        &[],
                        rules,
                        theme,
                        cx,
                    ),
                    self.rule_list(
                        Rule::CommandDeny,
                        &profile.denied_commands,
                        &[],
                        rules,
                        theme,
                        cx,
                    ),
                ];
                commands.extend(render_operations!(self, profile, readonly, theme, cx;
                    transfer_upload => "Upload Files", transfer_download => "Download Files"
                ));
                body.child(permission_group(
                    "File Operations",
                    None,
                    render_operations!(self, profile, readonly, theme, cx;
                        fs_list => "List Files", fs_stat => "View Attributes", fs_read => "Read",
                        fs_write => "Write", fs_patch => "Edit", fs_mkdir => "Create Folders",
                        fs_move => "Move", fs_delete => "Delete", fs_chmod => "Change Permissions"
                    ),
                    theme,
                ))
                .child(permission_group(
                    "Remote Paths",
                    None,
                    vec![
                        self.rule_list(
                            Rule::RemoteAllow,
                            &profile.default_allowed_remote_paths,
                            &[],
                            rules,
                            theme,
                            cx,
                        ),
                        self.rule_list(
                            Rule::RemoteDeny,
                            &profile.default_denied_remote_paths,
                            &presets::critical_denied_paths(),
                            rules,
                            theme,
                            cx,
                        ),
                    ],
                    theme,
                ))
                .child(permission_group(
                    "Commands and Transfers",
                    None,
                    commands,
                    theme,
                ))
            })
            .when(!readonly && draft.initial.is_some(), |body| {
                let id = profile.id.clone();
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(if count == 0 && !self.mcp.conflict {
                            small(
                                "delete-profile",
                                "Delete Profile…",
                                theme,
                                cx.listener(move |this, _, window, cx| {
                                    this.mcp.confirmation =
                                        Some(Confirmation::DeleteProfile(id.clone()));
                                    this.start_mcp(window, cx);
                                }),
                            )
                            .text_color(theme.danger)
                            .into_any_element()
                        } else {
                            disabled_button("Delete Profile…", theme).into_any_element()
                        })
                        .when(count > 0, |row| {
                            row.child(muted(
                                "This profile is in use by one or more servers.",
                                theme,
                            ))
                        }),
                )
            });
        let hint = self.profile_save_hint(draft, cx);
        (
            title.into(),
            body.into_any_element(),
            if readonly {
                String::new()
            } else {
                hint.unwrap_or("Saved in mcp.toml").into()
            },
            (!readonly).then_some("Save"),
            hint.is_none(),
        )
    }

    fn category_control(
        &self,
        category: PermissionCategory,
        draft: &ProfileDraft,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        use PermissionCategory::*;
        let profile = &draft.profile;
        let decision = category.summary(profile, profile.exec_mode, profile.sudo);
        let id = match category {
            LookAround => "mcp-category-look",
            ChangeFiles => "mcp-category-change",
            DeleteAndPermissions => "mcp-category-delete",
            OtherCommands => "mcp-category-commands",
            Sudo => "mcp-category-sudo",
        };
        let details = if decision.is_none() {
            Some(muted("Mixed — set per operation in Advanced", theme))
        } else {
            category_detail(category).map(|detail| muted(detail, theme))
        };
        let control = if draft.readonly {
            muted(category_state(decision), theme).into_any_element()
        } else {
            let options = [("Allow", None), ("Ask", None), ("Never", None)];
            let count = if category == LookAround { 2 } else { 3 };
            optional_segmented(
                id,
                category.label(),
                &options[..count],
                DECISIONS[..count]
                    .iter()
                    .position(|choice| Some(*choice) == decision),
                theme,
                on_segment(cx, move |this, index, _, cx| {
                    if let Some(View::Profile(draft)) = &mut this.mcp.dialog {
                        category.set(&mut draft.profile, DECISIONS[index]);
                        cx.notify();
                    }
                }),
            )
            .focus(|style| style)
            .focus_visible(move |style| style.border_color(theme.accent))
            .into_any_element()
        };
        permission_row(category.label(), details, control)
    }

    fn exec_control(
        &self,
        (current, inherited): (Option<ExecMode>, Option<ExecMode>),
        profile: bool,
        readonly: bool,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let modes = [
            Some(ExecMode::AllowlistOnly),
            Some(ExecMode::Allowlist),
            Some(ExecMode::AllowExceptDenylist),
        ];
        let values = if profile {
            modes.to_vec()
        } else {
            std::iter::once(None).chain(modes).collect()
        };
        let label = |mode: Option<ExecMode>| mode.map_or("Use Profile", exec_label);
        let key = values
            .iter()
            .position(|mode| *mode == current)
            .map(|index| index.to_string())
            .unwrap_or_default();
        let effective = current.or(inherited);
        let value = if current.is_none() && inherited.is_some() {
            format!("Use Profile · {}", label(effective))
        } else {
            label(current).to_owned()
        };
        let control = if readonly {
            muted(value, theme)
        } else {
            let choices = values
                .iter()
                .enumerate()
                .map(|(index, &mode)| (index.to_string(), label(mode).into()))
                .collect();
            self.mcp_select(
                "mcp-exec",
                value,
                choices,
                &key,
                theme,
                cx,
                move |this, choice, _, _| {
                    let value = values[choice.parse::<usize>().expect("choice index")];
                    match &mut this.mcp.dialog {
                        Some(View::Server(draft)) => draft.policy.exec_mode = value,
                        Some(View::Profile(draft)) => {
                            draft.profile.checks = Some(draft.profile.effective_checks());
                            draft.profile.exec_mode = value.unwrap_or_default();
                        }
                        _ => {}
                    }
                },
            )
        };
        permission_field_row("Other Commands Mode", None, control)
    }

    fn sudo_control(
        &self,
        (current, inherited): (Option<Decision>, Option<Decision>),
        profile: bool,
        readonly: bool,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let standard = if profile {
            vec![Some(Decision::Deny), Some(Decision::Ask)]
        } else {
            vec![None, Some(Decision::Deny), Some(Decision::Ask)]
        };
        let values = standard
            .into_iter()
            .chain((current == Some(Decision::Allow)).then_some(Some(Decision::Allow)))
            .collect::<Vec<_>>();
        let label = |decision| match decision {
            None => "Use Profile",
            Some(Decision::Ask) => "Ask",
            Some(Decision::Deny) => "Deny",
            Some(Decision::Allow) => "Allow (Existing Setting)",
        };
        let key = values
            .iter()
            .position(|decision| *decision == current)
            .unwrap_or(0)
            .to_string();
        let effective = current.or(inherited);
        let value = if current.is_none() && inherited.is_some() {
            format!("Use Profile · {}", label(effective))
        } else {
            label(current).to_owned()
        };
        let control = if readonly {
            muted(value, theme)
        } else {
            let choices = values
                .iter()
                .enumerate()
                .map(|(index, &mode)| (index.to_string(), label(mode).into()))
                .collect();
            self.mcp_select(
                "mcp-sudo",
                value,
                choices,
                &key,
                theme,
                cx,
                move |this, choice, _, _| {
                    let value = values[choice.parse::<usize>().expect("choice index")];
                    match &mut this.mcp.dialog {
                        Some(View::Server(draft)) => draft.policy.sudo = value,
                        Some(View::Profile(draft)) => {
                            draft.profile.sudo = value.unwrap_or(Decision::Deny)
                        }
                        _ => {}
                    }
                },
            )
        };
        permission_field_row("Elevated Privileges (sudo)", None, control)
    }

    fn rule_list(
        &self,
        rule: Rule,
        own: &[String],
        inherited: &[String],
        fields: Option<&RuleInputs>,
        theme: Theme,
        cx: &Context<Self>,
    ) -> Div {
        let label = rule.label();
        let row = stack()
            .px_3()
            .py_2()
            .gap_1()
            .child(div().text_size(px(13.)).child(label))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(inherited.iter().enumerate().map(|(index, value)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .min_w_0()
                            .max_w_full()
                            .rounded(px(5.))
                            .bg(theme.hover)
                            .child(
                                icon(IconName::Lock)
                                    .size(px(11.))
                                    .text_color(theme.secondary_text),
                            )
                            .child(
                                ellipsis((label, index), value.clone(), theme)
                                    .font_family(crate::theme::monospace())
                                    .aria_description(
                                        "Edit the profile to remove this inherited rule.",
                                    ),
                            )
                    }))
                    .children(own.iter().enumerate().map(|(index, value)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .max_w_full()
                            .px_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(theme.control_border)
                            .bg(theme.selection)
                            .child(
                                ellipsis((label, inherited.len() + index), value.clone(), theme)
                                    .font_family(crate::theme::monospace())
                                    .text_color(theme.text),
                            )
                            .when(fields.is_some(), |chip| {
                                chip.child(
                                    small_icon_button(
                                        format!("{label}-remove-{index}"),
                                        format!("Remove {value}"),
                                        IconName::Close,
                                        Variant::Secondary,
                                        theme,
                                        cx.listener(move |this, _, _, cx| {
                                            this.update_rules(rule, |list| {
                                                list.remove(index);
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .tooltip(crate::context_menu::tooltip(format!(
                                        "Remove {value}"
                                    )))
                                    .size(px(18.))
                                    .border_color(gpui::transparent_black())
                                    .bg(gpui::transparent_black())
                                    .text_color(theme.secondary_text)
                                    .focus(|style| style)
                                    .focus_visible(move |style| style.border_color(theme.accent)),
                                )
                            })
                    })),
            );
        let Some(fields) = fields else { return row };
        row.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(fields.fields[label].clone()))
                .child(
                    small(
                        format!("{label}-add"),
                        "Add",
                        theme,
                        cx.listener(move |this, _, window, cx| this.add_mcp_rule(rule, window, cx)),
                    )
                    .debug_selector(move || format!("{label}-add")),
                ),
        )
        .when_some(
            fields.error.filter(|(field, _)| *field == label),
            |row, (_, error)| row.child(muted(error, theme).text_color(theme.danger)),
        )
    }

    fn update_rules(&mut self, rule: Rule, apply: impl FnOnce(&mut Vec<String>)) {
        match &mut self.mcp.dialog {
            Some(View::Server(draft)) => apply(rule.server(&mut draft.policy)),
            Some(View::Profile(draft)) => {
                if let Some(values) = rule.profile(&mut draft.profile) {
                    apply(values);
                }
            }
            _ => {}
        }
    }

    fn add_mcp_rule(&mut self, rule: Rule, window: &mut Window, cx: &mut Context<Self>) {
        let readonly = matches!(&self.mcp.dialog, Some(View::Profile(draft)) if draft.readonly);
        if readonly || self.mcp.busy() {
            return;
        }
        let fields = match &mut self.mcp.dialog {
            Some(View::Server(draft)) => &mut draft.rules,
            Some(View::Profile(draft)) => &mut draft.rules,
            _ => return,
        };
        let field = fields.fields[rule.label()].clone();
        let value = field.read(cx).value().trim().to_owned();
        if value.is_empty() {
            return;
        }
        if let Err(error) = rule.validate(&value) {
            fields.error = Some((rule.label(), error));
        } else {
            fields.error = None;
            field.update(cx, |field, cx| field.set_value("", window, cx));
            self.update_rules(rule, |list| {
                if !list.contains(&value) {
                    list.push(value);
                }
            });
        }
        field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}

/// Width of selects and text fields in a settings row, so they line up.
const FIELD_WIDTH: f32 = 280.;

/// A settings row: the label with its description stacked on the leading side
/// and the control on the trailing side, centred vertically. When the control
/// doesn't fit beside the text, it moves below it, aligned to the end.
fn permission_row(
    label: impl Into<SharedString>,
    description: Option<Div>,
    control: impl IntoElement,
) -> Div {
    setting_row(label.into(), description, control, None)
}

/// Like [`permission_row`] for a select or a text field, which fill a fixed width.
fn permission_field_row(
    label: impl Into<SharedString>,
    description: Option<Div>,
    control: impl IntoElement,
) -> Div {
    setting_row(label.into(), description, control, Some(px(FIELD_WIDTH)))
}

fn setting_row(
    label: SharedString,
    description: Option<Div>,
    control: impl IntoElement,
    control_width: Option<Pixels>,
) -> Div {
    let (row_id, text_id) = (format!("mcp-row:{label}"), format!("mcp-row-text:{label}"));
    div()
        .debug_selector(move || row_id.clone())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(12.))
        .gap_y(px(8.))
        .px_3()
        .py_2()
        .child(
            stack()
                .debug_selector(move || text_id.clone())
                .flex_1()
                .min_w(px(160.))
                .gap_0()
                .child(div().text_size(px(13.)).child(label))
                .children(description),
        )
        .child(
            div()
                .flex_none()
                .max_w_full()
                .ml_auto()
                .flex()
                .items_center()
                .justify_end()
                .when_some(control_width, |wrapper, width| wrapper.w(width))
                .child(control),
        )
}

fn folder_description(scope: FolderScope, theme: Theme) -> Div {
    match scope {
        FolderScope::EntireServer => muted("Share all folders except blocked paths.", theme),
        FolderScope::SelectedFolders => {
            muted("Block file operations outside the shared folders.", theme)
        }
    }
}

fn category_detail(category: PermissionCategory) -> Option<&'static str> {
    (category == PermissionCategory::LookAround)
        .then_some("Files, folders and checks like df, du, ps aux")
}

fn category_state(decision: Option<Decision>) -> &'static str {
    match decision {
        Some(Decision::Allow) => "Allowed",
        Some(Decision::Ask) => "Asks first",
        Some(Decision::Deny) => "Never",
        None => "Mixed",
    }
}

fn summary_row(category: PermissionCategory, decision: Option<Decision>, theme: Theme) -> Div {
    let glyph = match category {
        PermissionCategory::LookAround => IconName::Search,
        PermissionCategory::ChangeFiles => IconName::Pencil,
        PermissionCategory::DeleteAndPermissions => IconName::Trash,
        PermissionCategory::OtherCommands => IconName::SquareTerminal,
        PermissionCategory::Sudo => IconName::Shield,
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .child(
            icon(glyph)
                .size(px(14.))
                .flex_none()
                .text_color(theme.secondary_text),
        )
        .child(
            stack()
                .flex_1()
                .min_w_0()
                .gap_0()
                .text_size(px(13.))
                .child(category.label())
                .children(category_detail(category).map(|detail| muted(detail, theme))),
        )
        .child(muted(category_state(decision), theme).flex_none())
}

fn permission_group(
    title: &'static str,
    detail: Option<&'static str>,
    rows: Vec<Div>,
    theme: Theme,
) -> Div {
    stack()
        .pt_1()
        .gap_2()
        .child(
            stack()
                .gap_0()
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(detail.map(|detail| muted(detail, theme))),
        )
        .child(settings_group(theme, rows))
}
