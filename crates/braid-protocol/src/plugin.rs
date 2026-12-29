//! Plugin marketplace wire schema: manifests, catalog, install state, settings and sandboxed UI.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

wire_enum! {
    /// How a plugin executes its contributions inside a host.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginExecutionProfile {
        Data => "data",
        Declarative => "declarative",
        /// The wire spelling is the single token `sandboxed-ui`, not `sandboxed_ui`.
        #[serde(rename = "sandboxed-ui")]
        SandboxedUi => "sandboxed-ui",
        Sidecar => "sidecar",
    }
}

wire_enum! {
    /// One host capability a plugin may request consent for.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginCapability {
        #[serde(rename = "thread:read")]
        ThreadRead => "thread:read",
        #[serde(rename = "thread:wakeup")]
        ThreadWakeup => "thread:wakeup",
        #[serde(rename = "agent:spawn")]
        AgentSpawn => "agent:spawn",
        #[serde(rename = "agent:orchestrate")]
        AgentOrchestrate => "agent:orchestrate",
        #[serde(rename = "worktree:manage")]
        WorktreeManage => "worktree:manage",
        #[serde(rename = "approval:request")]
        ApprovalRequest => "approval:request",
        #[serde(rename = "workspace:read")]
        WorkspaceRead => "workspace:read",
        #[serde(rename = "storage:own")]
        StorageOwn => "storage:own",
        #[serde(rename = "settings:own")]
        SettingsOwn => "settings:own",
        #[serde(rename = "mcp:register")]
        McpRegister => "mcp:register",
        #[serde(rename = "notifications:show")]
        NotificationsShow => "notifications:show",
        #[serde(rename = "providers:read")]
        ProvidersRead => "providers:read",
    }
}

wire_enum! {
    /// How a plugin panel contribution renders its UI tree.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginPanelUiKind {
        Components => "components",
        Html => "html",
    }
}

wire_enum! {
    /// Declared type of one plugin setting.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginSettingType {
        String => "string",
        Number => "number",
        Integer => "integer",
        Boolean => "boolean",
    }
}

wire_enum! {
    /// How a plugin settings section renders its content.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginSettingsSectionMode {
        Form => "form",
        Panel => "panel",
        Hybrid => "hybrid",
    }
}

wire_enum! {
    /// One scope a plugin settings section can be configured for.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginSettingsScope {
        Global => "global",
        Project => "project",
        Thread => "thread",
    }
}

wire_enum! {
    /// Optional rendering hint for one plugin setting control.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginSettingControl {
        Text => "text",
        Textarea => "textarea",
        Password => "password",
        Number => "number",
        Select => "select",
        Switch => "switch",
        Checkbox => "checkbox",
    }
}

wire_enum! {
    /// One host UI surface where a plugin command is offered.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginCommandSurface {
        Palette => "palette",
        ThreadActions => "thread_actions",
        SessionContext => "session_context",
    }
}

wire_enum! {
    /// Declarative navigation intent a plugin command or UI action may request.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginUiNavigationKind {
        OpenSettingsSection => "open_settings_section",
        OpenPanel => "open_panel",
    }
}

/// Alias used by manifest command actions for the closed navigation kind set.
pub type PluginCommandActionKind = PluginUiNavigationKind;

wire_enum! {
    /// Lifecycle state of a plugin on a host.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginStatus {
        Available => "available",
        Installed => "installed",
        Active => "active",
        Disabled => "disabled",
        Error => "error",
    }
}

wire_enum! {
    /// Where an installable plugin comes from.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginInstallSourceKind {
        Catalog => "catalog",
        /// The wire spelling is the single token `local-path`, not `local_path`.
        #[serde(rename = "local-path")]
        LocalPath => "local-path",
        Archive => "archive",
    }
}

wire_enum! {
    /// Where a marketplace catalog source is hosted.
    #[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
    PluginCatalogSourceKind {
        Git => "git",
    }
}

/// Git repository source of one catalog plugin entry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCatalogSource {
    pub kind: PluginCatalogSourceKind,
    pub url: String,
    pub git_ref: String,
    pub path: String,
}

/// Host engine ranges a plugin manifest declares compatibility with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginEngines {
    pub braid: String,
}

/// One panel a plugin contributes to the host UI.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginPanelContribution {
    pub id: String,
    pub title: String,
    pub ui: PluginPanelUiKind,
    pub entry: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
}

/// Simple visibility condition referencing another setting's value.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSettingDependency {
    pub key: String,
    #[ts(type = "unknown")]
    pub equals: Value,
}

/// One settings section a plugin contributes to the host settings dialog.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSettingsSectionContribution {
    pub id: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
    pub order: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub parent_id: Option<String>,
    pub mode: PluginSettingsSectionMode,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub panel_id: Option<String>,
    pub setting_keys: Vec<String>,
    pub scopes: Vec<PluginSettingsScope>,
    pub keywords: Vec<String>,
}

impl Default for PluginSettingsSectionContribution {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            description: None,
            icon: None,
            order: 500,
            parent_id: None,
            mode: PluginSettingsSectionMode::Unknown,
            panel_id: None,
            setting_keys: Vec::new(),
            scopes: Vec::new(),
            keywords: Vec::new(),
        }
    }
}

/// One settings field a plugin contributes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSettingContribution {
    pub key: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub setting_type: PluginSettingType,
    #[serde(rename = "default")]
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub default_value: Option<Value>,
    #[serde(rename = "enum")]
    pub enum_values: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub control: Option<PluginSettingControl>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub placeholder: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub min: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub step: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub group: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub depends_on: Option<PluginSettingDependency>,
    pub secret: bool,
}

/// Declarative navigation intent allowed in manifest commands.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCommandAction {
    pub kind: PluginUiNavigationKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub section_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub panel_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<String>,
}

/// One command a plugin contributes to the host command surfaces.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCommandContribution {
    pub id: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
    pub surfaces: Vec<PluginCommandSurface>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub action: Option<PluginCommandAction>,
}

/// Request to invoke one contributed plugin command from any host surface.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCommandInvokeRequest {
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub payload: Option<Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub locale: Option<String>,
}

/// Unified result of invoking a plugin command.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCommandInvokeResponse {
    pub ok: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub result: Option<Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub dialog: Option<PluginUiDialog>,
    pub close_dialog: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub toast: Option<PluginUiToast>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub navigation: Option<PluginUiNavigation>,
}

/// One MCP server a plugin registers with the host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginMcpServerContribution {
    pub name: String,
    pub transport: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub command: Option<String>,
    pub args: Vec<String>,
}

/// One Agent Team agent a plugin contributes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginAgentContribution {
    pub agent_id: String,
    pub display_name: String,
    pub can_delegate: bool,
    pub max_child_depth: u32,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub system_prompt: Option<String>,
}

/// One invocation skill a plugin declares as a declarative asset.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSkillContribution {
    pub name: String,
    pub description: String,
}

/// One projected release note shown on the plugin detail page.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginReleaseNote {
    pub version: String,
    pub changelog: String,
}

/// Every UI, command, MCP and agent surface a plugin contributes.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginContributions {
    pub panels: Vec<PluginPanelContribution>,
    pub settings: Vec<PluginSettingContribution>,
    pub settings_sections: Vec<PluginSettingsSectionContribution>,
    pub composer_mentions: Vec<String>,
    pub commands: Vec<PluginCommandContribution>,
    pub mcp_servers: Vec<PluginMcpServerContribution>,
    pub agents: Vec<PluginAgentContribution>,
    pub skills: Vec<PluginSkillContribution>,
}

/// Authored plugin manifest read from a plugin directory or archive.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginManifest {
    pub schema: String,
    pub id: String,
    pub publisher: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    pub execution: PluginExecutionProfile,
    pub engines: PluginEngines,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub main: Option<String>,
    pub capabilities: Vec<PluginCapability>,
    pub contributes: PluginContributions,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub license: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repository: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub homepage: Option<String>,
}

/// Result of one manifest validation check.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginValidationCheck {
    pub code: String,
    pub passed: bool,
    pub message: String,
}

/// Aggregate report produced by validating a plugin manifest on disk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginValidationReport {
    pub valid: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub qualified_key: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub version: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub content_hash: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub execution: Option<PluginExecutionProfile>,
    pub checks: Vec<PluginValidationCheck>,
}

/// Origin a plugin was or can be installed from.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginInstallSource {
    pub kind: PluginInstallSourceKind,
    pub location: String,
}

/// One installed or catalog-available plugin projected for the marketplace UI.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSummary {
    pub qualified_key: String,
    pub id: String,
    pub publisher: String,
    pub name: String,
    pub description: String,
    pub version: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub latest_version: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub latest_content_hash: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub previous_version: Option<String>,
    pub execution: PluginExecutionProfile,
    pub status: PluginStatus,
    pub installed: bool,
    pub enabled: bool,
    pub official: bool,
    pub categories: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub content_hash: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub consent_fingerprint: Option<String>,
    pub access_growth: bool,
    pub capabilities: Vec<PluginCapability>,
    pub contributes: PluginContributions,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub source: Option<PluginInstallSource>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub changelog: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error_message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub manifest: Option<PluginManifest>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub installed_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub readme: Option<String>,
    pub release_notes: Vec<PluginReleaseNote>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub latest_execution: Option<PluginExecutionProfile>,
    pub latest_capabilities: Vec<PluginCapability>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub catalog_commit: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub catalog_source_url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub license: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repository: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub homepage: Option<String>,
}

/// One published version of a catalog plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCatalogRelease {
    pub version: String,
    #[serde(alias = "contentHash")]
    pub content_hash: String,
    pub commit: String,
    pub execution: PluginExecutionProfile,
    pub minimum_braid: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub changelog: Option<String>,
    pub capabilities: Vec<PluginCapability>,
}

/// One plugin entry published in a marketplace catalog.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCatalogEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub categories: Vec<String>,
    pub official: bool,
    pub source: PluginCatalogSource,
    pub releases: Vec<PluginCatalogRelease>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub license: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub repository: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub homepage: Option<String>,
}

/// A marketplace catalog document listing plugin releases.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCatalog {
    pub schema: String,
    #[serde(rename = "catalogVersion", alias = "catalog_version")]
    pub catalog_version: u32,
    pub name: String,
    pub owner: String,
    pub plugins: Vec<PluginCatalogEntry>,
}

impl Default for PluginCatalog {
    fn default() -> Self {
        Self {
            schema: String::new(),
            catalog_version: 1,
            name: String::new(),
            owner: String::new(),
            plugins: Vec::new(),
        }
    }
}

/// Cached catalog source status reported alongside the plugin list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginCatalogStatus {
    pub url: String,
    pub git_ref: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub commit: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub fetched_at: Option<i64>,
    pub cached: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
}

/// Response to `plugin_list`: installed plugins, catalog entries and configured catalog sources.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginListResponse {
    pub revision: u64,
    pub plugins: Vec<PluginSummary>,
    pub catalog_sources: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub catalog_status: Option<PluginCatalogStatus>,
}

/// Request to validate a plugin manifest at a local path.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginValidateRequest {
    pub path: String,
}

/// Request to install a plugin from a catalog, local path or archive.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginInstallRequest {
    pub source: PluginInstallSource,
    pub approve_access_growth: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expected_catalog_commit: Option<String>,
}

/// Request to update an installed plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUpdateRequest {
    pub approve_access_growth: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub expected_catalog_commit: Option<String>,
}

/// Result of a plugin install, update, enable, disable or removal action.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginActionResponse {
    pub revision: u64,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub plugin: Option<PluginSummary>,
    pub message: String,
}

/// Current persisted values of one plugin's settings.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSettingsResponse {
    pub qualified_key: String,
    #[ts(type = "unknown")]
    pub values: Value,
}

/// Request to update one plugin's settings values.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginSettingsUpdateRequest {
    #[ts(type = "unknown")]
    pub values: Value,
}

/// One option rendered by a native select or tabs node.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiSelectOption {
    pub value: String,
    pub label: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
}

/// One column header of a native table node.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiTableColumn {
    pub key: String,
    pub label: String,
}

/// One row of a native table node.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiTableRow {
    pub cells: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub action_id: Option<String>,
}

/// Native confirmation dialog a button may require before firing its action.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiConfirmSpec {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub confirm_label: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cancel_label: Option<String>,
}

/// Native modal dialog returned by a plugin action or command.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiDialog {
    pub id: String,
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub size: Option<String>,
    pub nodes: Vec<PluginUiTreeNode>,
}

/// Lightweight toast feedback returned by a plugin action or command.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiToast {
    pub tone: String,
    pub message: String,
}

/// Controlled navigation intent returned by a plugin action or command.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiNavigation {
    pub kind: PluginUiNavigationKind,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub section_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub panel_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tab: Option<String>,
}

/// One node of the declarative UI tree a plugin panel renders.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginUiTreeNode {
    pub kind: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub label: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub text: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tone: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub value: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub action_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub placeholder: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub description: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub icon: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub collapsible: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub collapsed: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub columns: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub rows: Option<u32>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub table_columns: Option<Vec<PluginUiTableColumn>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub table_rows: Option<Vec<PluginUiTableRow>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub monospace: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub input_type: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub min: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub step: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub disabled: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub required: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub checked: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub options: Option<Vec<PluginUiSelectOption>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub allow_custom: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub custom_placeholder: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub suggestions: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub on_change_action_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub confirm: Option<PluginUiConfirmSpec>,
    pub children: Vec<PluginUiTreeNode>,
}

/// Request to render one plugin panel for a thread or project context.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginPanelRenderRequest {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub surface: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub locale: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tab: Option<String>,
}

/// Rendered plugin panel: title plus declarative UI tree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginPanelRenderResponse {
    pub title: String,
    pub nodes: Vec<PluginUiTreeNode>,
    pub updated_at: i64,
}

/// Request to invoke one action from a rendered plugin panel.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginPanelActionRequest {
    pub action_id: String,
    #[serde(default)]
    #[ts(optional = nullable, type = "Record<string, unknown> | null")]
    pub payload: Option<Value>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub thread_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub surface: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub locale: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub tab: Option<String>,
}

/// Result of invoking a plugin panel action, optionally carrying a refreshed UI tree.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginPanelActionResponse {
    pub ok: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub message: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub nodes: Option<Vec<PluginUiTreeNode>>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub dialog: Option<PluginUiDialog>,
    pub close_dialog: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub toast: Option<PluginUiToast>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub navigation: Option<PluginUiNavigation>,
}

/// One recorded plugin lifecycle or consent audit event.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginAuditEntry {
    pub ts: i64,
    pub actor: String,
    pub plugin_key: String,
    pub action: String,
    pub outcome: String,
    pub detail: String,
}

/// Response listing recorded plugin audit entries.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/plugin.d.ts")]
pub struct PluginAuditResponse {
    pub entries: Vec<PluginAuditEntry>,
}
