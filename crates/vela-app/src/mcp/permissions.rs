//! A server's MCP access sheet and the profile editor. Both edit a draft and
//! save it only when it changed and is valid; closing with changes asks first.

use rune::{Color, El, Key, TextEdit, TextStyle, Transition, Tx, col, row, text};
use vela_core::Auth;
use vela_mcp::{
    Decision, McpConfig, PermissionProfile, ServerAvailability, ServerMcpPolicy, config::ExecMode,
    presets, presets::PermissionCategory,
};
use vela_mcp_host::{
    model::{
        Tone, availability_allowed, decision_label, exec_label, permission_save_hint,
        profile_usage, scope_label, server_permission_issue, valid_notes,
    },
    permissions::{FolderScope, Rule, category_detail, category_state},
};

use super::{
    Confirmation, Content, Select, View, badge, config_error, disabled_button, ellipsis, heading,
    input, muted, select_button, small, small_danger, stack, technical, technical_sentence,
};
use crate::{
    App,
    components::{
        button::{ButtonStyle, Variant, small_button, tag_remove_button},
        radio::radio_dot,
        segmented::{Options, segmented},
    },
    dev,
    icons::{IconName, sized},
    settings::field::group,
    theme::{Theme, type_},
    workspace::Workspace,
};

pub const FOLDERS: &str = "mcp-folder-scope";
pub const ADVANCED: &str = "mcp-advanced-toggle";
pub const PROFILE_ADVANCED: &str = "mcp-profile-advanced";
pub const NOTES: &str = "mcp-server-notes";
pub const PROFILE_NAME: &str = "mcp-profile-name";
pub const PROFILE_DESCRIPTION: &str = "mcp-profile-description";
pub const DUPLICATE: &str = "mcp-duplicate-profile";
pub const DELETE: &str = "delete-profile";
const ACCESS: &str = "mcp-access";

const DECISIONS: [Decision; 3] = [Decision::Allow, Decision::Ask, Decision::Deny];
/// Width of selects and text fields in a settings row, so they line up.
const FIELD_WIDTH: f32 = 280.;

pub fn access_key(index: usize) -> String {
    format!("mcp-access-mode/{index}")
}

pub fn preset_key(id: &str) -> String {
    format!("duplicate-profile-{id}")
}

pub fn rule_field_key(rule: Rule) -> String {
    format!("mcp-rule/{}", rule.label())
}

pub fn rule_add_key(rule: Rule) -> String {
    format!("mcp-rule/{}/add", rule.label())
}

pub fn rule_remove_key(rule: Rule, index: usize) -> String {
    format!("mcp-rule/{}/remove-{index}", rule.label())
}

pub fn row_key(label: &str) -> String {
    format!("mcp-row:{label}")
}

pub fn row_text_key(label: &str) -> String {
    format!("mcp-row-text:{label}")
}

/// The new entry of each pattern list.
#[derive(Default)]
pub struct RuleInputs {
    fields: [TextEdit; 5],
    error: Option<(Rule, &'static str)>,
}

fn position(rule: Rule) -> usize {
    Rule::ALL
        .iter()
        .position(|other| *other == rule)
        .expect("every rule is listed")
}

impl RuleInputs {
    pub fn field(&mut self, rule: Rule) -> &mut TextEdit {
        &mut self.fields[position(rule)]
    }

    fn empty(&self) -> bool {
        self.fields.iter().all(|field| field.text.trim().is_empty())
    }

    fn clear(&mut self, rule: Rule) {
        *self.field(rule) = TextEdit::default();
        if self.error.is_some_and(|(field, _)| field == rule) {
            self.error = None;
        }
    }
}

pub struct ServerDraft {
    pub id: String,
    initial: ServerMcpPolicy,
    pub policy: ServerMcpPolicy,
    pub advanced: bool,
    pub notes: TextEdit,
    pub rules: RuleInputs,
}

pub struct ProfileDraft {
    readonly: bool,
    pub advanced: bool,
    initial: Option<PermissionProfile>,
    pub profile: PermissionProfile,
    pub name: TextEdit,
    pub description: TextEdit,
    pub rules: RuleInputs,
}

fn optional_text(input: &TextEdit) -> Option<String> {
    let value = input.text.as_str();
    (!value.trim().is_empty()).then(|| value.to_owned())
}

impl ServerDraft {
    fn changed(&self) -> bool {
        self.policy != self.initial || optional_text(&self.notes) != self.initial.notes
    }

    /// How many advanced settings the server overrides.
    fn advanced_count(&self) -> usize {
        let policy = &self.policy;
        [
            policy.exec_mode.is_some(),
            policy.sudo.is_some(),
            policy.hide_server_identity.is_some(),
            optional_text(&self.notes).is_some(),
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

    fn set_folders(&mut self, scope: FolderScope) {
        scope.apply(&mut self.policy);
        if scope != FolderScope::SelectedFolders {
            self.rules.clear(Rule::RemoteAllow);
        }
    }
}

fn exec_name(mode: Option<ExecMode>) -> &'static str {
    mode.map_or("Use Profile", exec_label)
}

fn sudo_name(decision: Option<Decision>) -> &'static str {
    match decision {
        None => "Use Profile",
        Some(Decision::Ask) => "Ask",
        Some(Decision::Deny) => "Deny",
        Some(Decision::Allow) => "Allow (Existing Setting)",
    }
}

/// Choices keyed by their place in `values`, and the key of `current`.
fn indexed<T: Copy + PartialEq>(
    values: &[Option<T>],
    current: Option<T>,
    name: fn(Option<T>) -> &'static str,
) -> (Vec<(String, String)>, String) {
    let selected = values
        .iter()
        .position(|value| *value == current)
        .map(|index| index.to_string())
        .unwrap_or_default();
    let choices = values
        .iter()
        .enumerate()
        .map(|(index, value)| (index.to_string(), name(*value).to_owned()))
        .collect();
    (choices, selected)
}

impl Workspace {
    pub fn open_mcp_server(&mut self, id: String, tx: &mut Tx) {
        if self.dialog.is_some() || self.mcp.is_open() || self.mcp.saving {
            return;
        }
        self.make_server_draft(id);
        self.start_mcp(tx);
        self.load_mcp();
    }

    pub(super) fn make_server_draft(&mut self, id: String) {
        let policy = self
            .mcp
            .config()
            .and_then(|config| config.servers.get(&id))
            .cloned()
            .unwrap_or_else(|| ServerMcpPolicy {
                allowed_remote_paths: vec!["/**".into()],
                ..ServerMcpPolicy::default()
            });
        self.mcp.dialog = Some(View::Server(Box::new(ServerDraft {
            id,
            initial: policy.clone(),
            advanced: dev::mcp_advanced(),
            notes: TextEdit::new(policy.notes.as_deref().unwrap_or("")),
            policy,
            rules: RuleInputs::default(),
        })));
    }

    /// Opens a profile, or with `duplicate` a copy of a built-in one.
    pub fn open_mcp_profile(&mut self, id: &str, duplicate: bool, tx: &mut Tx) {
        let Some(config) = self.mcp.config() else {
            return;
        };
        let Some(mut profile) = (if duplicate {
            presets::builtin_profile(id)
        } else {
            presets::resolve_profile(config, id)
        }) else {
            return;
        };
        let readonly = !duplicate && !config.profiles.iter().any(|own| own.id == id);
        let initial = if duplicate {
            let mut index = 1;
            loop {
                let id = format!("{}-copy-{index}", profile.id);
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
        self.mcp.dialog = Some(View::Profile(Box::new(ProfileDraft {
            readonly,
            advanced: false,
            initial,
            name: TextEdit::new(profile.name.as_str()),
            description: TextEdit::new(profile.description.as_str()),
            profile,
            rules: RuleInputs::default(),
        })));
        self.start_mcp(tx);
    }

    pub fn mcp_has_draft_changes(&self) -> bool {
        match &self.mcp.dialog {
            Some(View::Server(draft)) => draft.changed() || !draft.rules.empty(),
            Some(View::Profile(draft)) if !draft.readonly => {
                draft.initial.as_ref() != Some(&draft.profile)
                    || draft.name.text.as_str() != draft.profile.name
                    || draft.description.text.as_str() != draft.profile.description
                    || !draft.rules.empty()
            }
            _ => false,
        }
    }

    pub(super) fn submit_permissions(&mut self, tx: &mut Tx) {
        match &self.mcp.dialog {
            Some(View::Server(draft)) if self.server_save_hint(draft).is_none() => {
                let mut policy = draft.policy.clone();
                policy.notes = optional_text(&draft.notes);
                let id = draft.id.clone();
                self.save_mcp(true, tx, move |config| {
                    config.servers.insert(id, policy);
                });
            }
            Some(View::Profile(draft)) if self.profile_save_hint(draft).is_none() => {
                let mut profile = draft.profile.clone();
                profile.name = draft.name.text.trim().to_owned();
                profile.description = draft.description.text.trim().to_owned();
                self.save_mcp(true, tx, move |config| {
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
            _ => {}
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

    /// Why the server sheet can't be saved now, or `None` when it can.
    fn server_save_hint(&self, draft: &ServerDraft) -> Option<&'static str> {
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
                &draft.notes.text,
                draft.initial.notes.as_deref(),
            )
        });
        permission_save_hint(blocked, !draft.rules.empty(), draft.changed())
    }

    fn profile_save_hint(&self, draft: &ProfileDraft) -> Option<&'static str> {
        let name = draft.name.text.as_str();
        let blocked = self.permissions_busy_hint().or_else(|| {
            let Some(config) = self.mcp.config() else {
                return Some("The MCP configuration is unavailable.");
            };
            if draft.readonly {
                Some("This is a built-in profile.")
            } else if draft.initial.is_some()
                && !config
                    .profiles
                    .iter()
                    .any(|profile| profile.id == draft.profile.id)
            {
                Some("This profile no longer exists.")
            } else if name.trim().is_empty() || !valid_notes(name) {
                Some("Enter a profile name without control characters.")
            } else if !valid_notes(&draft.description.text) {
                Some("Enter a description without control characters.")
            } else {
                None
            }
        });
        permission_save_hint(blocked, !draft.rules.empty(), self.mcp_has_draft_changes())
    }

    pub(super) fn delete_mcp_profile(&mut self, id: &str, tx: &mut Tx) {
        if self
            .mcp
            .config()
            .is_some_and(|config| profile_usage(config, id) == 0)
        {
            self.save_mcp(true, tx, |config| {
                config.profiles.retain(|profile| profile.id != id)
            });
        }
    }

    fn ask_delete_profile(&mut self, id: String, tx: &mut Tx) {
        self.mcp.confirmation = Some(Confirmation::DeleteProfile(id));
        self.start_mcp(tx);
    }

    // ----- Choices -----

    pub(super) fn profile_choices(&self) -> (Vec<(String, String)>, String) {
        let choices = self
            .mcp
            .config()
            .map(presets::all_profiles)
            .into_iter()
            .flatten()
            .map(|profile| (profile.id, profile.name))
            .collect();
        let selected = match &self.mcp.dialog {
            Some(View::Server(draft)) => draft.policy.profile_id.clone(),
            _ => String::new(),
        };
        (choices, selected)
    }

    /// The command modes on offer and the draft's; only a server can leave
    /// the choice to its profile.
    fn exec_values(&self) -> (Vec<Option<ExecMode>>, Option<ExecMode>) {
        let modes = [
            Some(ExecMode::AllowlistOnly),
            Some(ExecMode::Allowlist),
            Some(ExecMode::AllowExceptDenylist),
        ];
        match &self.mcp.dialog {
            Some(View::Server(draft)) => (
                std::iter::once(None).chain(modes).collect(),
                draft.policy.exec_mode,
            ),
            Some(View::Profile(draft)) => (modes.to_vec(), Some(draft.profile.exec_mode)),
            _ => (Vec::new(), None),
        }
    }

    pub(super) fn exec_choices(&self) -> (Vec<(String, String)>, String) {
        let (values, current) = self.exec_values();
        indexed(&values, current, exec_name)
    }

    pub(super) fn choose_exec(&mut self, choice: &str) {
        let (values, _) = self.exec_values();
        let Some(&value) = choice
            .parse()
            .ok()
            .and_then(|index: usize| values.get(index))
        else {
            return;
        };
        match &mut self.mcp.dialog {
            Some(View::Server(draft)) => draft.policy.exec_mode = value,
            Some(View::Profile(draft)) => {
                draft.profile.checks = Some(draft.profile.effective_checks());
                draft.profile.exec_mode = value.unwrap_or_default();
            }
            _ => {}
        }
    }

    /// The sudo choices of a server. Allow is only listed when it's already
    /// in mcp.toml.
    fn sudo_values(&self) -> (Vec<Option<Decision>>, Option<Decision>) {
        let Some(View::Server(draft)) = &self.mcp.dialog else {
            return (Vec::new(), None);
        };
        let current = draft.policy.sudo;
        let mut values = vec![None, Some(Decision::Deny), Some(Decision::Ask)];
        if current == Some(Decision::Allow) {
            values.push(current);
        }
        (values, current)
    }

    pub(super) fn sudo_choices(&self) -> (Vec<(String, String)>, String) {
        let (values, current) = self.sudo_values();
        indexed(&values, current, sudo_name)
    }

    pub(super) fn choose_sudo(&mut self, choice: &str) {
        let (values, _) = self.sudo_values();
        if let Some(&value) = choice
            .parse()
            .ok()
            .and_then(|index: usize| values.get(index))
            && let Some(draft) = self.mcp.server_draft()
        {
            draft.policy.sudo = value;
        }
    }

    // ----- Pattern lists -----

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

    fn rule_inputs(&mut self) -> Option<&mut RuleInputs> {
        match &mut self.mcp.dialog {
            Some(View::Server(draft)) => Some(&mut draft.rules),
            Some(View::Profile(draft)) if !draft.readonly => Some(&mut draft.rules),
            _ => None,
        }
    }

    pub fn add_mcp_rule(&mut self, rule: Rule, tx: &mut Tx) {
        if self.mcp.busy() || self.mcp.confirmation.is_some() {
            return;
        }
        let Some(inputs) = self.rule_inputs() else {
            return;
        };
        let value = inputs.field(rule).text.trim().to_owned();
        if value.is_empty() {
            return;
        }
        if let Err(error) = rule.validate(&value) {
            inputs.error = Some((rule, error));
        } else {
            inputs.error = None;
            *inputs.field(rule) = TextEdit::default();
            self.update_rules(rule, |list| {
                if !list.contains(&value) {
                    list.push(value);
                }
            });
        }
        tx.focus(rule_field_key(rule), tx.focus_visible());
    }
}

// ----- View -----

pub(super) fn preset_choices(t: &Theme) -> El {
    stack()
        .w_full()
        .child(muted(
            "Choose a built-in profile to use as a starting point.",
            t,
        ))
        .children(presets::builtin_profiles().into_iter().map(|profile| {
            let id = profile.id;
            small(preset_key(&id), &profile.name, t)
                .w_full()
                .justify_start()
                .on_press(move |s: &mut App, tx: &mut Tx| s.ws.open_mcp_profile(&id, true, tx))
        }))
}

pub(super) fn server_dialog(ws: &Workspace, draft: &ServerDraft, t: &Theme) -> Content {
    let server = ws.servers.iter().find(|server| server.id == draft.id);
    let title = format!(
        "{} · MCP Access",
        server.map_or("Server", |server| server.display_name())
    );
    let hint = ws.server_save_hint(draft);
    let hint_text = hint.unwrap_or("Saved in mcp.toml").to_owned();
    let (Some(server), Some(config)) = (server, ws.mcp.config()) else {
        let mut body = stack().w_full().children(config_error(ws, t));
        if ws.mcp.loading {
            body = body.child(muted("Loading mcp.toml…", t).key("mcp/busy"));
        }
        return (title, body, hint_text, Some("Save"), false);
    };
    let policy = &draft.policy;
    let profile = presets::resolve_profile(config, &policy.profile_id);
    let profile_name = profile
        .as_ref()
        .map_or("Profile not found", |profile| profile.name.as_str());
    let folders = FolderScope::of(policy);
    let mut permissions = vec![field_row(
        "Permission",
        profile
            .as_ref()
            .filter(|profile| !profile.description.is_empty())
            .map(|profile| muted(profile.description.clone(), t)),
        select_button(ws, Select::ServerProfile, profile_name, t),
        t,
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
                t,
            )
        }));
    }
    permissions.push(setting_row(
        "Folders",
        Some(muted(
            match folders {
                FolderScope::EntireServer => "Share all folders except blocked paths.",
                FolderScope::SelectedFolders => "Block file operations outside the shared folders.",
            },
            t,
        )),
        segmented(
            FOLDERS,
            "Folders",
            &FolderScope::LABELS,
            FolderScope::OPTIONS
                .iter()
                .position(|scope| *scope == folders),
            t,
            |s: &mut App, index, _| {
                if let Some(draft) = s.ws.mcp.server_draft() {
                    draft.set_folders(FolderScope::OPTIONS[index]);
                }
            },
        ),
        t,
    ));
    if folders == FolderScope::SelectedFolders {
        let mut list = rule_list(
            ws,
            Rule::RemoteAllow,
            &policy.allowed_remote_paths,
            &[],
            Some(&draft.rules),
            t,
        );
        let inherited = profile
            .as_ref()
            .map_or(&[][..], |profile| &profile.default_allowed_remote_paths);
        if policy.allowed_remote_paths.is_empty() && !inherited.is_empty() {
            list = list.child(
                ellipsis(
                    format!("Folders from the profile · {}", inherited.join(" · ")),
                    t,
                )
                .key("inherited"),
            );
        }
        permissions.push(list);
    }
    let advanced_count = draft.advanced_count();
    let mut body = stack()
        .w_full()
        .gap(12.)
        .children(config_error(ws, t))
        .child(
            ellipsis(
                format!("{}@{}:{}", server.user, server.host, server.port),
                t,
            )
            .key("mcp-server-endpoint")
            .font(type_::MONO_META),
        )
        .child(availability(policy.availability, &server.auth, t))
        .child(permission_group("Permissions", None, permissions, t))
        .child(
            advanced_toggle(ADVANCED, "Advanced Settings", draft.advanced, t)
                .children(
                    (advanced_count > 0)
                        .then(|| badge(advanced_count.to_string(), Tone::Neutral, t)),
                )
                .on_press(|s: &mut App| {
                    if let Some(draft) = s.ws.mcp.server_draft() {
                        draft.advanced = !draft.advanced;
                    }
                }),
        );
    if draft.advanced {
        body = body.child(server_advanced(ws, draft, profile.as_ref(), config, t));
    }
    (title, body, hint_text, Some("Save"), hint.is_none())
}

fn server_advanced(
    ws: &Workspace,
    draft: &ServerDraft,
    profile: Option<&PermissionProfile>,
    config: &McpConfig,
    t: &Theme,
) -> El {
    let policy = &draft.policy;
    let inherits = |rule: Rule, own: &[String], note: &str, inherited: Vec<&str>| {
        let list = rule_list(ws, rule, own, &[], Some(&draft.rules), t);
        if inherited.is_empty() {
            list
        } else {
            list.child(ellipsis(format!("{note} · {}", inherited.join(" · ")), t).key("inherited"))
        }
    };
    let commands = vec![
        exec_control(
            ws,
            (policy.exec_mode, profile.map(|profile| profile.exec_mode)),
            false,
            t,
        ),
        sudo_control(ws, (policy.sudo, profile.map(|profile| profile.sudo)), t),
        inherits(
            Rule::CommandAllow,
            &policy.allowed_commands,
            "From the profile",
            strings(profile.map(|profile| &profile.allowed_commands)),
        ),
        inherits(
            Rule::CommandDeny,
            &policy.denied_commands,
            "From the profile",
            strings(profile.map(|profile| &profile.denied_commands)),
        ),
    ];
    let mut blocked = strings(profile.map(|profile| &profile.default_denied_remote_paths));
    blocked.retain(|path| !presets::CRITICAL_DENIED_PATHS.contains(path));
    let paths = vec![
        inherits(
            Rule::RemoteDeny,
            &policy.denied_remote_paths,
            "Blocked by the profile",
            blocked,
        ),
        inherits(
            Rule::LocalAllow,
            &policy.allowed_local_paths,
            "",
            Vec::new(),
        ),
    ];
    let privacy = vec![
        setting_row(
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
                t,
            )),
            segmented(
                "mcp-server-hide",
                "Hide Server Address",
                &[("Inherit", None), ("Yes", None), ("No", None)],
                Some(match policy.hide_server_identity {
                    None => 0,
                    Some(true) => 1,
                    Some(false) => 2,
                }),
                t,
                |s: &mut App, index, _| {
                    if let Some(draft) = s.ws.mcp.server_draft() {
                        draft.policy.hide_server_identity = [None, Some(true), Some(false)][index];
                    }
                },
            ),
            t,
        ),
        field_row(
            "Notes for Agents",
            Some(technical_sentence(
                "Share a short note with agents through",
                "list_servers",
                ".",
                t,
            )),
            input(
                ws,
                NOTES,
                "Notes for Agents",
                &draft.notes,
                "Enter a note",
                false,
                t,
                |s| s.ws.mcp.server_draft().map(|draft| &mut draft.notes),
            )
            .on_submit(|s: &mut App, tx: &mut Tx| s.ws.confirm_mcp(tx)),
            t,
        ),
    ];
    let mut body = stack()
        .key("mcp-server-advanced-settings")
        .w_full()
        .gap(12.)
        .child(permission_group("Commands", None, commands, t))
        .child(permission_group(
            "Protected and Local Paths",
            Some("Vela always protects .env, .ssh, private keys, and /etc/shadow."),
            paths,
            t,
        ))
        .child(permission_group("Privacy and Notes", None, privacy, t));
    if !policy.scoped_rules.is_empty() {
        let rows = policy
            .scoped_rules
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                setting_row(
                    &rule.operation,
                    Some(technical(scope_label(&rule.scope), t)),
                    small_button(
                        format!("mcp-remove-scoped/{index}"),
                        "Remove",
                        Variant::Secondary,
                        t,
                    )
                    .on_press(move |s: &mut App, _: &mut Tx| {
                        if let Some(draft) = s.ws.mcp.server_draft()
                            && index < draft.policy.scoped_rules.len()
                        {
                            draft.policy.scoped_rules.remove(index);
                        }
                    }),
                    t,
                )
            })
            .collect();
        body = body.child(permission_group(
            "Saved Approval Rules",
            Some("Each rule applies to a specific operation and destination."),
            rows,
            t,
        ));
    }
    body
}

fn strings(rules: Option<&Vec<String>>) -> Vec<&str> {
    rules.into_iter().flatten().map(String::as_str).collect()
}

fn availability(selected: ServerAvailability, auth: &Auth, t: &Theme) -> El {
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
        .map(|(index, (mode, label, description))| {
            let enabled = availability_allowed(mode, auth);
            let on = selected == mode;
            let mut option = row()
                .key(access_key(index))
                .role("radio")
                .label(label)
                .checked(on)
                .w_full()
                .border(1., Color::TRANSPARENT)
                .items_center()
                .gap(8.)
                .px(12.)
                .py(4.)
                .child(radio_dot(on, t))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .shrink()
                        .child(heading(label, t))
                        .child(if !enabled {
                            muted(
                                "Unattended access requires an SSH key. This server uses a password.",
                                t,
                            )
                        } else if mode == Disabled {
                            technical_sentence(description, "list_servers", ".", t)
                        } else {
                            muted(description, t)
                        }),
                );
            if on {
                option = option.fill(t.selection);
            }
            if !enabled {
                return option.description("Unavailable").opacity(0.65);
            }
            option
                .focusable(true)
                .hover_fill(t.hover)
                .button_focus(t)
                .on_key(|_: &mut App, event, tx: &mut Tx| match event.key {
                    Key::Down => {
                        tx.focus_next_in(ACCESS, true);
                        true
                    }
                    Key::Up => {
                        tx.focus_previous_in(ACCESS, true);
                        true
                    }
                    _ => false,
                })
                .on_press(move |s: &mut App, _: &mut Tx| {
                    if let Some(draft) = s.ws.mcp.server_draft() {
                        draft.policy.availability = mode;
                    }
                })
        })
        .collect();
    stack()
        .key("mcp-server-access-group")
        .w_full()
        .gap(4.)
        .child(heading("Access", t))
        .child(group(rows, t).key(ACCESS))
}

pub(super) fn profile_dialog(ws: &Workspace, draft: &ProfileDraft, t: &Theme) -> Content {
    let readonly = draft.readonly;
    let profile = &draft.profile;
    let title = if readonly {
        profile.name.clone()
    } else if draft.initial.is_none() {
        "New Profile".into()
    } else {
        "Edit Profile".into()
    };
    let mut body = stack().w_full().gap(12.).children(config_error(ws, t));
    if readonly {
        let id = profile.id.clone();
        body = body.child(
            row()
                .key("mcp-profile-builtin")
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.)
                .child(badge("Built-in", Tone::Neutral, t))
                .child(small(DUPLICATE, "Duplicate…", t).on_press(
                    move |s: &mut App, tx: &mut Tx| s.ws.open_mcp_profile(&id, true, tx),
                )),
        );
        if !profile.description.is_empty() {
            body = body.child(muted(profile.description.clone(), t).key("mcp-profile-summary"));
        }
    } else {
        let labelled = |label: &str, field: El| {
            stack()
                .key(format!("mcp-profile-field/{label}"))
                .w_full()
                .gap(4.)
                .child(heading(label, t))
                .child(field.on_submit(|s: &mut App, tx: &mut Tx| s.ws.confirm_mcp(tx)))
        };
        body = body
            .child(labelled(
                "Profile Name",
                input(
                    ws,
                    PROFILE_NAME,
                    "Profile Name",
                    &draft.name,
                    "Name",
                    false,
                    t,
                    |s| s.ws.mcp.profile_draft().map(|draft| &mut draft.name),
                ),
            ))
            .child(labelled(
                "Description",
                input(
                    ws,
                    PROFILE_DESCRIPTION,
                    "Description",
                    &draft.description,
                    "Describe this profile",
                    false,
                    t,
                    |s| s.ws.mcp.profile_draft().map(|draft| &mut draft.description),
                ),
            ));
    }
    body = body
        .child(permission_group(
            "Permissions",
            None,
            PermissionCategory::ALL
                .into_iter()
                .map(|category| category_control(category, draft, t))
                .collect(),
            t,
        ))
        .child(
            advanced_toggle(PROFILE_ADVANCED, "Advanced", draft.advanced, t).on_press(
                |s: &mut App, tx: &mut Tx| {
                    s.ws.dismiss_mcp_select(tx);
                    if let Some(draft) = s.ws.mcp.profile_draft() {
                        draft.advanced = !draft.advanced;
                    }
                },
            ),
        );
    if draft.advanced {
        body = body
            .child(permission_group(
                "File Operations",
                None,
                FILE_OPERATIONS
                    .iter()
                    .map(|operation| operation.row(profile, readonly, t))
                    .collect(),
                t,
            ))
            .child(remote_paths(ws, draft, t))
            .child(commands_and_transfers(ws, draft, t));
    }
    if !readonly && draft.initial.is_some() {
        let count = ws
            .mcp
            .config()
            .map_or(0, |config| profile_usage(config, &profile.id));
        let id = profile.id.clone();
        let mut remove = row()
            .key("mcp-profile-remove")
            .child_exit(Transition::none())
            .items_center()
            .gap(8.)
            .child(if count == 0 && !ws.mcp.conflict {
                small_danger(DELETE, "Delete Profile…", t).on_press(
                    move |s: &mut App, tx: &mut Tx| s.ws.ask_delete_profile(id.clone(), tx),
                )
            } else {
                disabled_button("Delete Profile…", t)
            });
        if count > 0 {
            remove =
                remove.child(muted("This profile is in use by one or more servers.", t).shrink());
        }
        body = body.child(remove);
    }
    let hint = ws.profile_save_hint(draft);
    (
        title,
        body,
        if readonly {
            String::new()
        } else {
            hint.unwrap_or("Saved in mcp.toml").into()
        },
        (!readonly).then_some("Save"),
        hint.is_none(),
    )
}

fn remote_paths(ws: &Workspace, draft: &ProfileDraft, t: &Theme) -> El {
    let rules = (!draft.readonly).then_some(&draft.rules);
    permission_group(
        "Remote Paths",
        None,
        vec![
            rule_list(
                ws,
                Rule::RemoteAllow,
                &draft.profile.default_allowed_remote_paths,
                &[],
                rules,
                t,
            ),
            rule_list(
                ws,
                Rule::RemoteDeny,
                &draft.profile.default_denied_remote_paths,
                &presets::critical_denied_paths(),
                rules,
                t,
            ),
        ],
        t,
    )
}

fn commands_and_transfers(ws: &Workspace, draft: &ProfileDraft, t: &Theme) -> El {
    let profile = &draft.profile;
    let readonly = draft.readonly;
    let rules = (!readonly).then_some(&draft.rules);
    let checks = Operation {
        label: "Checks",
        name: "checks",
        key: "mcp-profile-checks",
        get: |profile| profile.effective_checks(),
        set: |profile, decision| profile.checks = Some(decision),
    };
    let mut rows = vec![
        checks.row(profile, readonly, t),
        exec_control(ws, (Some(profile.exec_mode), None), readonly, t),
        rule_list(
            ws,
            Rule::CommandAllow,
            &profile.allowed_commands,
            &[],
            rules,
            t,
        ),
        rule_list(
            ws,
            Rule::CommandDeny,
            &profile.denied_commands,
            &[],
            rules,
            t,
        ),
    ];
    rows.extend(
        TRANSFERS
            .iter()
            .map(|operation| operation.row(profile, readonly, t)),
    );
    permission_group("Commands and Transfers", None, rows, t)
}

/// One operation of a profile with its own decision.
struct Operation {
    label: &'static str,
    /// The operation's name for agents and in mcp.toml.
    name: &'static str,
    key: &'static str,
    get: fn(&PermissionProfile) -> Decision,
    set: fn(&mut PermissionProfile, Decision),
}

macro_rules! operations {
    ($($field:ident => $label:literal),* $(,)?) => {
        [$(Operation {
            label: $label,
            name: stringify!($field),
            key: stringify!($field),
            get: |profile| profile.$field,
            set: |profile, decision| profile.$field = decision,
        }),*]
    };
}

const FILE_OPERATIONS: [Operation; 9] = operations!(
    fs_list => "List Files", fs_stat => "View Attributes", fs_read => "Read",
    fs_write => "Write", fs_patch => "Edit", fs_mkdir => "Create Folders",
    fs_move => "Move", fs_delete => "Delete", fs_chmod => "Change Permissions",
);
const TRANSFERS: [Operation; 2] = operations!(
    transfer_upload => "Upload Files", transfer_download => "Download Files",
);

impl Operation {
    fn row(&self, profile: &PermissionProfile, readonly: bool, t: &Theme) -> El {
        let decision = (self.get)(profile);
        let set = self.set;
        let control = if readonly {
            muted(decision_label(decision), t)
        } else {
            segmented(
                self.key,
                self.label,
                &DECISIONS.map(|decision| (decision_label(decision), None)),
                DECISIONS.iter().position(|other| *other == decision),
                t,
                move |s: &mut App, index, _| {
                    if let Some(draft) = s.ws.mcp.profile_draft() {
                        set(&mut draft.profile, DECISIONS[index]);
                    }
                },
            )
        };
        setting_row(self.label, Some(technical(self.name, t)), control, t)
    }
}

fn category_control(category: PermissionCategory, draft: &ProfileDraft, t: &Theme) -> El {
    use PermissionCategory::*;
    let profile = &draft.profile;
    let decision = category.summary(profile, profile.exec_mode, profile.sudo);
    let key = match category {
        LookAround => "mcp-category-look",
        ChangeFiles => "mcp-category-change",
        DeleteAndPermissions => "mcp-category-delete",
        OtherCommands => "mcp-category-commands",
        Sudo => "mcp-category-sudo",
    };
    let detail = if decision.is_none() {
        Some(muted("Mixed — set per operation in Advanced", t))
    } else {
        category_detail(category).map(|detail| muted(detail, t))
    };
    let control = if draft.readonly {
        muted(category_state(decision), t)
    } else {
        let options: Options = &[("Allow", None), ("Ask", None), ("Never", None)];
        let count = if category == LookAround { 2 } else { 3 };
        segmented(
            key,
            category.label(),
            &options[..count],
            DECISIONS[..count]
                .iter()
                .position(|choice| Some(*choice) == decision),
            t,
            move |s: &mut App, index, _| {
                if let Some(draft) = s.ws.mcp.profile_draft() {
                    category.set(&mut draft.profile, DECISIONS[index]);
                }
            },
        )
    };
    setting_row(category.label(), detail, control, t)
}

/// What a select shows: the choice, or what the profile decides.
fn inherited_label<T: Copy>(
    current: Option<T>,
    inherited: Option<T>,
    name: fn(Option<T>) -> &'static str,
) -> String {
    if current.is_none() && inherited.is_some() {
        format!("Use Profile · {}", name(inherited))
    } else {
        name(current).to_owned()
    }
}

fn exec_control(
    ws: &Workspace,
    (current, inherited): (Option<ExecMode>, Option<ExecMode>),
    readonly: bool,
    t: &Theme,
) -> El {
    let value = inherited_label(current, inherited, exec_name);
    let control = if readonly {
        muted(value, t)
    } else {
        select_button(ws, Select::Exec, &value, t)
    };
    field_row("Other Commands Mode", None, control, t)
}

fn sudo_control(
    ws: &Workspace,
    (current, inherited): (Option<Decision>, Option<Decision>),
    t: &Theme,
) -> El {
    let value = inherited_label(current, inherited, sudo_name);
    field_row(
        "Elevated Privileges (sudo)",
        None,
        select_button(ws, Select::Sudo, &value, t),
        t,
    )
}

/// A pattern list: chips for the inherited and own patterns, and with
/// `inputs` a field to add one.
fn rule_list(
    ws: &Workspace,
    rule: Rule,
    own: &[String],
    inherited: &[String],
    inputs: Option<&RuleInputs>,
    t: &Theme,
) -> El {
    let label = rule.label();
    let chip = || {
        row()
            .items_center()
            .gap(4.)
            .px(4.)
            .min_w(0.)
            .max_w_full()
            .radius(5.)
    };
    let mut chips = row()
        .key("chips")
        .child_exit(Transition::none())
        .w_full()
        .flex_wrap()
        .gap(4.);
    for (index, value) in inherited.iter().enumerate() {
        chips = chips.child(
            chip()
                .key(format!("inherited/{index}"))
                .fill(t.hover)
                .child(sized(IconName::Lock, 11.).color(t.secondary_text))
                .child(
                    ellipsis(value.clone(), t)
                        .font(type_::MONO_META)
                        .description("Edit the profile to remove this inherited rule."),
                ),
        );
    }
    for (index, value) in own.iter().enumerate() {
        let mut chip = chip()
            .key(format!("own/{index}"))
            .border(1., t.control_border)
            .border_layout()
            .fill(t.selection)
            .child(
                ellipsis(value.clone(), t)
                    .font(type_::MONO_META)
                    .color(t.text),
            );
        if inputs.is_some() {
            let remove = format!("Remove {value}");
            chip = chip.child(
                tag_remove_button(rule_remove_key(rule, index), &remove, t)
                    .help(remove.clone())
                    .on_press(move |s: &mut App, _: &mut Tx| {
                        s.ws.update_rules(rule, |list| {
                            if index < list.len() {
                                list.remove(index);
                            }
                        });
                    }),
            );
        }
        chips = chips.child(chip);
    }
    let mut list = stack()
        .key(format!("{}/rules", rule_field_key(rule)))
        .w_full()
        .px(12.)
        .py(8.)
        .gap(4.)
        .child(text(label).key("label").font(type_::BODY).color(t.text));
    // An empty chip row still counts for the gap above the field.
    list = list.child(chips);
    let Some(inputs) = inputs else { return list };
    list.child(
        row()
            .key("add")
            .w_full()
            .items_center()
            .gap(8.)
            .child(
                input(
                    ws,
                    rule_field_key(rule),
                    label,
                    &inputs.fields[position(rule)],
                    rule.placeholder(),
                    true,
                    t,
                    move |s| s.ws.rule_inputs().map(|inputs| inputs.field(rule)),
                )
                .grow(1.)
                .shrink()
                .min_w(0.)
                .on_submit(move |s: &mut App, tx: &mut Tx| s.ws.add_mcp_rule(rule, tx)),
            )
            .child(
                small(rule_add_key(rule), "Add", t)
                    .on_press(move |s: &mut App, tx: &mut Tx| s.ws.add_mcp_rule(rule, tx)),
            ),
    )
    .children(
        inputs
            .error
            .filter(|(field, _)| *field == rule)
            .map(|(_, error)| muted(error, t).key("error").color(t.danger)),
    )
}

/// A settings row: the label with its description stacked on the leading side
/// and the control on the trailing side, centred vertically. When the control
/// doesn't fit beside the text, it moves below it, aligned to the end.
fn setting_row(label: &str, description: Option<El>, control: El, t: &Theme) -> El {
    row()
        .key(row_key(label))
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gaps(8., 12.)
        .px(12.)
        .py(8.)
        .child(
            col()
                .key(row_text_key(label))
                .w(0.)
                .grow(1.)
                .min_w(160.)
                .child(text(label).font(type_::BODY).color(t.text))
                .children(description),
        )
        .child(
            row()
                .max_w_full()
                .items_center()
                .justify_end()
                .child(control),
        )
}

/// Like [`setting_row`] for a select or a text field, which fill a fixed width.
fn field_row(label: &str, description: Option<El>, control: El, t: &Theme) -> El {
    setting_row(
        label,
        description,
        row()
            .w(FIELD_WIDTH)
            .max_w_full()
            .items_center()
            .justify_end()
            .child(control),
        t,
    )
}

fn summary_row(category: PermissionCategory, decision: Option<Decision>, t: &Theme) -> El {
    let glyph = match category {
        PermissionCategory::LookAround => IconName::Search,
        PermissionCategory::ChangeFiles => IconName::Pencil,
        PermissionCategory::DeleteAndPermissions => IconName::Trash,
        PermissionCategory::OtherCommands => IconName::SquareTerminal,
        PermissionCategory::Sudo => IconName::Shield,
    };
    row()
        .key(format!("mcp-summary/{}", category.label()))
        .w_full()
        .items_center()
        .gap(8.)
        .px(12.)
        .py(4.)
        .child(sized(glyph, 14.).color(t.secondary_text))
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .child(text(category.label()).font(type_::BODY).color(t.text))
                .children(category_detail(category).map(|detail| muted(detail, t))),
        )
        .child(
            text(category_state(decision))
                .font(type_::META)
                .color(t.secondary_text),
        )
}

fn permission_group(title: &str, detail: Option<&str>, rows: Vec<El>, t: &Theme) -> El {
    stack()
        .key(format!("mcp-group/{title}"))
        .w_full()
        .pt(4.)
        .child(
            col()
                .child(
                    text(title)
                        .font(TextStyle::new(14., 600.).lh(type_::LINE))
                        .color(t.text),
                )
                .children(detail.map(|detail| muted(detail, t))),
        )
        .child(group(rows, t))
}

/// The quiet 28 px button that opens the advanced settings.
fn advanced_toggle(key: &'static str, label: &'static str, open: bool, t: &Theme) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .expanded(open)
        .focusable(true)
        .hover_group()
        .w_full()
        .items_center()
        .gap(4.)
        .h(28.)
        .px(4.)
        .radius(6.)
        .border(1., Color::TRANSPARENT)
        .ghost_button(t)
        .child(
            sized(
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                14.,
            )
            .color(t.secondary_text),
        )
        .child(
            text(label)
                .font(type_::BODY_MEDIUM)
                .color(t.secondary_text)
                .group_color(t.text)
                .a11y_hidden(),
        )
}
