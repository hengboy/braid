//! Strict manifest and catalog parsing.
//!
//! The wire types in `braid-protocol` are intentionally additive so peers tolerate unknown
//! fields. Plugin packages are different: installation parses `braid-plugin.json` in strict
//! mode, rejecting every unknown key at every level and rejecting unknown enum spellings.

use std::fs;
use std::path::Path;

use braid_protocol::plugin::{
    PluginCapability, PluginCatalog, PluginCatalogEntry, PluginCatalogRelease,
    PluginCommandContribution, PluginContributions, PluginEngines, PluginExecutionProfile,
    PluginInstallSource, PluginInstallSourceKind, PluginManifest, PluginMcpServerContribution,
    PluginPanelContribution, PluginPanelUiKind, PluginRoleContribution, PluginSettingContribution,
    PluginSettingType,
};
use serde::Deserialize;
use serde_json::Value;

use crate::error::{PluginError, PluginResult};

/// Strict root manifest document matching `braid-plugin.json`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginManifest {
    pub schema: String,
    pub id: String,
    pub publisher: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    pub execution: String,
    pub engines: StrictPluginEngines,
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub contributes: StrictPluginContributions,
}

/// Strict `engines` object.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginEngines {
    pub braid: String,
}

/// Strict contributions object.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginContributions {
    #[serde(default)]
    pub panels: Vec<StrictPluginPanel>,
    #[serde(default)]
    pub settings: Vec<StrictPluginSetting>,
    #[serde(default, rename = "composerMentions", alias = "composer_mentions")]
    pub composer_mentions: Vec<String>,
    #[serde(default)]
    pub commands: Vec<StrictPluginCommand>,
    #[serde(default, rename = "mcpServers", alias = "mcp_servers")]
    pub mcp_servers: Vec<StrictPluginMcpServer>,
    #[serde(default)]
    pub roles: Vec<StrictPluginRole>,
}

/// Strict panel contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginPanel {
    pub id: String,
    pub title: String,
    pub ui: String,
    pub entry: String,
    #[serde(default)]
    pub icon: Option<String>,
}

/// Strict settings contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginSetting {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub setting_type: String,
    #[serde(default, rename = "default")]
    pub default_value: Option<Value>,
    #[serde(default, rename = "enum")]
    pub enum_values: Vec<String>,
}

/// Strict command contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginCommand {
    pub id: String,
    pub title: String,
}

/// Strict MCP server contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginMcpServer {
    pub name: String,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Strict role contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginRole {
    #[serde(rename = "roleId", alias = "role_id")]
    pub role_id: String,
    #[serde(rename = "displayName", alias = "display_name")]
    pub display_name: String,
    #[serde(default, rename = "canDelegate", alias = "can_delegate")]
    pub can_delegate: bool,
    #[serde(default, rename = "maxChildDepth", alias = "max_child_depth")]
    pub max_child_depth: u32,
    #[serde(default, rename = "systemPrompt", alias = "system_prompt")]
    pub system_prompt: Option<String>,
}

/// Strict catalog document matching `braid-catalog.json`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginCatalog {
    pub schema: String,
    pub name: String,
    pub owner: String,
    pub plugins: Vec<StrictCatalogEntry>,
}

/// Strict catalog entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictCatalogEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub official: bool,
    pub source: StrictCatalogSource,
    pub releases: Vec<StrictCatalogRelease>,
}

/// Strict catalog install source. Local catalogs may spell the location as `path`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictCatalogSource {
    pub kind: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
}

/// Strict catalog release.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictCatalogRelease {
    pub version: String,
    #[serde(default, rename = "contentHash", alias = "content_hash")]
    pub content_hash: Option<String>,
    pub execution: String,
    #[serde(default, rename = "minimumBraid", alias = "minimum_braid")]
    pub minimum_braid: String,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// Parse a strict manifest JSON document.
pub fn parse_strict_manifest_str(raw: &str) -> PluginResult<StrictPluginManifest> {
    serde_json::from_str(raw).map_err(|error| {
        PluginError::Validation(format!("braid-plugin.json strict parse failed: {error}"))
    })
}

/// Read and parse the root manifest file of a plugin directory.
pub fn parse_strict_manifest_file(root: &Path) -> PluginResult<StrictPluginManifest> {
    let path = root.join("braid-plugin.json");
    let raw = fs::read_to_string(&path).map_err(|error| {
        PluginError::Validation(format!("cannot read {}: {error}", path.display()))
    })?;
    parse_strict_manifest_str(&raw)
}

/// Parse a strict catalog JSON document.
pub fn parse_strict_catalog_str(raw: &str) -> PluginResult<StrictPluginCatalog> {
    serde_json::from_str(raw)
        .map_err(|error| PluginError::Validation(format!("catalog strict parse failed: {error}")))
}

/// Read and convert a catalog file.
pub fn load_catalog_file(path: &Path) -> PluginResult<PluginCatalog> {
    let raw = fs::read_to_string(path).map_err(|error| {
        PluginError::Validation(format!("cannot read catalog {}: {error}", path.display()))
    })?;
    let strict = parse_strict_catalog_str(&raw)?;
    strict_catalog_to_protocol(strict)
}

/// Convert a strict catalog into the authoritative wire catalog type.
pub fn strict_catalog_to_protocol(strict: StrictPluginCatalog) -> PluginResult<PluginCatalog> {
    if strict.schema != "braid-catalog" {
        return Err(PluginError::Validation(format!(
            "catalog schema must be `braid-catalog`, found `{}`",
            strict.schema
        )));
    }
    if strict.name.trim().is_empty() || strict.owner.trim().is_empty() {
        return Err(PluginError::Validation(
            "catalog name and owner must not be empty".into(),
        ));
    }
    let mut plugins = Vec::with_capacity(strict.plugins.len());
    for entry in strict.plugins {
        if entry.id.trim().is_empty() {
            return Err(PluginError::Validation(
                "catalog plugin id must not be empty".into(),
            ));
        }
        let kind = parse_source_kind(&entry.source.kind)?;
        let location = entry.source.location.or(entry.source.path).ok_or_else(|| {
            PluginError::Validation(format!(
                "catalog entry `{}` source must provide a path or location",
                entry.id
            ))
        })?;
        let mut releases = Vec::with_capacity(entry.releases.len());
        for release in entry.releases {
            let execution = parse_execution_profile(&release.execution)?;
            let mut capabilities = Vec::with_capacity(release.capabilities.len());
            for capability in &release.capabilities {
                capabilities.push(parse_capability(capability)?);
            }
            releases.push(PluginCatalogRelease {
                version: release.version,
                content_hash: release.content_hash,
                execution,
                minimum_braid: release.minimum_braid,
                changelog: release.changelog,
                capabilities,
            });
        }
        if releases.is_empty() {
            return Err(PluginError::Validation(format!(
                "catalog entry `{}` must declare at least one release",
                entry.id
            )));
        }
        plugins.push(PluginCatalogEntry {
            id: entry.id,
            name: entry.name,
            description: entry.description,
            categories: entry.categories,
            official: entry.official,
            source: PluginInstallSource { kind, location },
            releases,
        });
    }
    Ok(PluginCatalog {
        schema: strict.schema,
        name: strict.name,
        owner: strict.owner,
        plugins,
    })
}

/// Convert a validated strict manifest into the authoritative wire manifest type.
pub fn strict_manifest_to_protocol(strict: &StrictPluginManifest) -> PluginResult<PluginManifest> {
    let execution = parse_execution_profile(&strict.execution)?;
    let mut capabilities = Vec::with_capacity(strict.capabilities.len());
    for capability in &strict.capabilities {
        capabilities.push(parse_capability(capability)?);
    }
    let contributions = &strict.contributes;

    let mut panels = Vec::with_capacity(contributions.panels.len());
    for panel in &contributions.panels {
        panels.push(PluginPanelContribution {
            id: panel.id.clone(),
            title: panel.title.clone(),
            ui: parse_panel_ui(&panel.ui)?,
            entry: panel.entry.clone(),
            icon: panel.icon.clone(),
        });
    }

    let mut settings = Vec::with_capacity(contributions.settings.len());
    for setting in &contributions.settings {
        settings.push(PluginSettingContribution {
            key: setting.key.clone(),
            title: setting.title.clone(),
            description: setting.description.clone(),
            setting_type: parse_setting_type(&setting.setting_type)?,
            default_value: setting.default_value.clone(),
            enum_values: setting.enum_values.clone(),
        });
    }

    let commands = contributions
        .commands
        .iter()
        .map(|command| PluginCommandContribution {
            id: command.id.clone(),
            title: command.title.clone(),
        })
        .collect();

    let mcp_servers = contributions
        .mcp_servers
        .iter()
        .map(|server| PluginMcpServerContribution {
            name: server.name.clone(),
            transport: server.transport.clone(),
            command: server.command.clone(),
            args: server.args.clone(),
        })
        .collect();

    let roles = contributions
        .roles
        .iter()
        .map(|role| PluginRoleContribution {
            role_id: role.role_id.clone(),
            display_name: role.display_name.clone(),
            can_delegate: role.can_delegate,
            max_child_depth: role.max_child_depth,
            system_prompt: role.system_prompt.clone(),
        })
        .collect();

    Ok(PluginManifest {
        schema: strict.schema.clone(),
        id: strict.id.clone(),
        publisher: strict.publisher.clone(),
        name: strict.name.clone(),
        version: strict.version.clone(),
        description: strict.description.clone(),
        execution,
        engines: PluginEngines {
            braid: strict.engines.braid.clone(),
        },
        main: strict.main.clone(),
        capabilities,
        contributes: PluginContributions {
            panels,
            settings,
            composer_mentions: contributions.composer_mentions.clone(),
            commands,
            mcp_servers,
            roles,
        },
    })
}

/// Parse a closed execution profile spelling.
pub fn parse_execution_profile(raw: &str) -> PluginResult<PluginExecutionProfile> {
    match raw {
        "data" => Ok(PluginExecutionProfile::Data),
        "declarative" => Ok(PluginExecutionProfile::Declarative),
        "sandboxed-ui" => Ok(PluginExecutionProfile::SandboxedUi),
        "sidecar" => Ok(PluginExecutionProfile::Sidecar),
        other => Err(PluginError::Validation(format!(
            "unknown execution profile `{other}`"
        ))),
    }
}

/// Parse a closed capability spelling.
pub fn parse_capability(raw: &str) -> PluginResult<PluginCapability> {
    match raw {
        "thread:read" => Ok(PluginCapability::ThreadRead),
        "thread:wakeup" => Ok(PluginCapability::ThreadWakeup),
        "agent:spawn" => Ok(PluginCapability::AgentSpawn),
        "role:orchestrate" => Ok(PluginCapability::RoleOrchestrate),
        "worktree:manage" => Ok(PluginCapability::WorktreeManage),
        "approval:request" => Ok(PluginCapability::ApprovalRequest),
        "workspace:read" => Ok(PluginCapability::WorkspaceRead),
        "storage:own" => Ok(PluginCapability::StorageOwn),
        "settings:own" => Ok(PluginCapability::SettingsOwn),
        "mcp:register" => Ok(PluginCapability::McpRegister),
        "notifications:show" => Ok(PluginCapability::NotificationsShow),
        other => Err(PluginError::Validation(format!(
            "unknown capability `{other}`"
        ))),
    }
}

/// Parse a closed panel UI kind spelling.
pub fn parse_panel_ui(raw: &str) -> PluginResult<PluginPanelUiKind> {
    match raw {
        "components" => Ok(PluginPanelUiKind::Components),
        "html" => Ok(PluginPanelUiKind::Html),
        other => Err(PluginError::Validation(format!(
            "unknown panel ui kind `{other}`"
        ))),
    }
}

/// Parse a closed setting type spelling.
pub fn parse_setting_type(raw: &str) -> PluginResult<PluginSettingType> {
    match raw {
        "string" => Ok(PluginSettingType::String),
        "number" => Ok(PluginSettingType::Number),
        "integer" => Ok(PluginSettingType::Integer),
        "boolean" => Ok(PluginSettingType::Boolean),
        other => Err(PluginError::Validation(format!(
            "unknown setting type `{other}`"
        ))),
    }
}

fn parse_source_kind(raw: &str) -> PluginResult<PluginInstallSourceKind> {
    match raw {
        "catalog" => Ok(PluginInstallSourceKind::Catalog),
        "local-path" => Ok(PluginInstallSourceKind::LocalPath),
        "archive" => Ok(PluginInstallSourceKind::Archive),
        other => Err(PluginError::Validation(format!(
            "unknown install source kind `{other}`"
        ))),
    }
}
