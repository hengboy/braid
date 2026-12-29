//! Strict manifest and catalog parsing.
//!
//! The wire types in `braid-protocol` are intentionally additive so peers tolerate unknown
//! fields. Plugin packages are different: installation parses `braid-plugin.json` in strict
//! mode, rejecting every unknown key at every level and rejecting unknown enum spellings.

use std::fs;
use std::path::Path;

use braid_protocol::plugin::{
    PluginAgentContribution, PluginCapability, PluginCatalog, PluginCatalogEntry,
    PluginCatalogRelease, PluginCatalogSource, PluginCatalogSourceKind, PluginCommandAction,
    PluginCommandContribution, PluginCommandSurface, PluginContributions, PluginEngines,
    PluginExecutionProfile, PluginManifest, PluginMcpServerContribution, PluginPanelContribution,
    PluginPanelUiKind, PluginSettingContribution, PluginSettingControl, PluginSettingDependency,
    PluginSettingType, PluginSettingsScope, PluginSettingsSectionContribution,
    PluginSettingsSectionMode, PluginSkillContribution, PluginUiNavigationKind,
    PluginValidationCheck,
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
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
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
    #[serde(default, rename = "settingsSections", alias = "settings_sections")]
    pub settings_sections: Vec<StrictPluginSettingsSection>,
    #[serde(default, rename = "composerMentions", alias = "composer_mentions")]
    pub composer_mentions: Vec<String>,
    #[serde(default)]
    pub commands: Vec<StrictPluginCommand>,
    #[serde(default, rename = "mcpServers", alias = "mcp_servers")]
    pub mcp_servers: Vec<StrictPluginMcpServer>,
    #[serde(default)]
    pub agents: Vec<StrictPluginAgent>,
    #[serde(default)]
    pub skills: Vec<StrictPluginSkill>,
}

/// Strict skill contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginSkill {
    pub name: String,
    pub description: String,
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
    #[serde(default)]
    pub control: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default, rename = "dependsOn", alias = "depends_on")]
    pub depends_on: Option<StrictPluginSettingDependency>,
    #[serde(default)]
    pub secret: bool,
}

/// Strict dependency condition for one setting.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginSettingDependency {
    pub key: String,
    pub equals: Value,
}

/// Strict settings section contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginSettingsSection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub order: Option<u32>,
    #[serde(default, rename = "parentId", alias = "parent_id")]
    pub parent_id: Option<String>,
    pub mode: String,
    #[serde(default, rename = "panelId", alias = "panel_id")]
    pub panel_id: Option<String>,
    #[serde(default, rename = "settingKeys", alias = "setting_keys")]
    pub setting_keys: Vec<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

/// Strict command contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginCommand {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub surfaces: Vec<String>,
    #[serde(default)]
    pub action: Option<StrictPluginCommandAction>,
}

/// Strict declarative navigation action for one command.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginCommandAction {
    pub kind: String,
    #[serde(default, rename = "sectionId", alias = "section_id")]
    pub section_id: Option<String>,
    #[serde(default, rename = "panelId", alias = "panel_id")]
    pub panel_id: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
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

/// Strict Agent Team agent contribution.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictPluginAgent {
    #[serde(rename = "agentId", alias = "agent_id")]
    pub agent_id: String,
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
    #[serde(rename = "catalogVersion", alias = "catalog_version")]
    pub catalog_version: u32,
    pub name: String,
    pub owner: String,
    #[serde(default)]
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
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
}

/// Strict catalog git source. The catalog JSON input spells the ref as `ref`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictCatalogSource {
    pub kind: String,
    pub url: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub path: String,
}

/// Strict catalog release.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrictCatalogRelease {
    pub version: String,
    #[serde(rename = "contentHash", alias = "content_hash")]
    pub content_hash: String,
    pub commit: String,
    pub execution: String,
    #[serde(rename = "minimumBraid", alias = "minimum_braid")]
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

/// Read and convert a catalog file using the strict parser.
pub fn load_catalog_file(path: &Path) -> PluginResult<PluginCatalog> {
    let raw = fs::read_to_string(path).map_err(|error| {
        PluginError::Validation(format!("cannot read catalog {}: {error}", path.display()))
    })?;
    let strict = parse_strict_catalog_str(&raw)?;
    strict_catalog_to_protocol(strict)
}

/// Itemized strict validation checks for a parsed catalog document.
pub fn strict_catalog_checks(strict: &StrictPluginCatalog) -> Vec<PluginValidationCheck> {
    let mut checks = Vec::new();
    checks.push(PluginValidationCheck {
        code: "catalog_schema".into(),
        passed: strict.schema == "braid-catalog",
        message: if strict.schema == "braid-catalog" {
            "schema is braid-catalog".into()
        } else {
            format!(
                "catalog schema must be `braid-catalog`, found `{}`",
                strict.schema
            )
        },
    });
    checks.push(PluginValidationCheck {
        code: "catalog_version".into(),
        passed: strict.catalog_version == 1,
        message: if strict.catalog_version == 1 {
            "catalogVersion is 1".into()
        } else {
            format!(
                "catalog catalogVersion must be 1, found {}",
                strict.catalog_version
            )
        },
    });
    let identity_ok = !strict.name.trim().is_empty() && !strict.owner.trim().is_empty();
    checks.push(PluginValidationCheck {
        code: "catalog_identity".into(),
        passed: identity_ok,
        message: if identity_ok {
            "catalog name and owner are non-empty".into()
        } else {
            "catalog name and owner must not be empty".into()
        },
    });

    let mut entry_failures = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for entry in &strict.plugins {
        if entry.id.trim().is_empty() {
            entry_failures.push("catalog plugin id must not be empty".to_string());
        } else if !seen_ids.insert(entry.id.clone()) {
            entry_failures.push(format!("duplicate catalog plugin id `{}`", entry.id));
        }
    }
    checks.push(PluginValidationCheck {
        code: "catalog_entries".into(),
        passed: entry_failures.is_empty(),
        message: if entry_failures.is_empty() {
            format!("{} catalog entries have unique ids", strict.plugins.len())
        } else {
            entry_failures.join("; ")
        },
    });

    let mut source_failures = Vec::new();
    for entry in &strict.plugins {
        if let Err(error) = build_catalog_source(
            &entry.source.kind,
            &entry.source.url,
            &entry.source.git_ref,
            &entry.source.path,
        ) {
            source_failures.push(format!("entry `{}`: {error}", entry.id));
        }
    }
    checks.push(PluginValidationCheck {
        code: "catalog_sources".into(),
        passed: source_failures.is_empty(),
        message: if source_failures.is_empty() {
            "catalog entry sources are git repositories with safe relative paths".into()
        } else {
            source_failures.join("; ")
        },
    });

    let mut release_failures = Vec::new();
    for entry in &strict.plugins {
        if entry.releases.is_empty() {
            release_failures.push(format!(
                "catalog entry `{}` must declare at least one release",
                entry.id
            ));
            continue;
        }
        for release in &entry.releases {
            if let Err(error) = build_catalog_release(
                &release.version,
                &release.content_hash,
                &release.commit,
                &release.execution,
                &release.minimum_braid,
                release.changelog.clone(),
                &release.capabilities,
            ) {
                release_failures.push(format!("entry `{}`: {error}", entry.id));
            }
        }
    }
    checks.push(PluginValidationCheck {
        code: "catalog_releases".into(),
        passed: release_failures.is_empty(),
        message: if release_failures.is_empty() {
            "catalog releases carry pinned commits, content hashes and closed spellings".into()
        } else {
            release_failures.join("; ")
        },
    });

    let mut metadata_failures = Vec::new();
    for entry in &strict.plugins {
        if let Err(error) = validate_catalog_metadata(
            entry.license.as_deref(),
            entry.repository.as_deref(),
            entry.homepage.as_deref(),
        ) {
            metadata_failures.push(format!("entry `{}`: {error}", entry.id));
        }
    }
    checks.push(PluginValidationCheck {
        code: "catalog_metadata".into(),
        passed: metadata_failures.is_empty(),
        message: if metadata_failures.is_empty() {
            "catalog metadata URLs are valid https URLs".into()
        } else {
            metadata_failures.join("; ")
        },
    });
    checks
}

/// Convert a strict catalog into the authoritative wire catalog type.
pub fn strict_catalog_to_protocol(strict: StrictPluginCatalog) -> PluginResult<PluginCatalog> {
    let checks = strict_catalog_checks(&strict);
    let failures: Vec<String> = checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| format!("{}: {}", check.code, check.message))
        .collect();
    if !failures.is_empty() {
        return Err(PluginError::Validation(failures.join("; ")));
    }
    let mut plugins = Vec::with_capacity(strict.plugins.len());
    for entry in strict.plugins {
        let source = build_catalog_source(
            &entry.source.kind,
            &entry.source.url,
            &entry.source.git_ref,
            &entry.source.path,
        )?;
        let mut releases = Vec::with_capacity(entry.releases.len());
        for release in entry.releases {
            releases.push(build_catalog_release(
                &release.version,
                &release.content_hash,
                &release.commit,
                &release.execution,
                &release.minimum_braid,
                release.changelog,
                &release.capabilities,
            )?);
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
            source,
            releases,
            license: entry.license,
            repository: entry.repository,
            homepage: entry.homepage,
        });
    }
    Ok(PluginCatalog {
        schema: strict.schema,
        catalog_version: strict.catalog_version,
        name: strict.name,
        owner: strict.owner,
        plugins,
    })
}

/// Lenient catalog entry used by the tolerant runtime parser.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TolerantCatalogEntry {
    id: String,
    name: String,
    description: String,
    categories: Vec<String>,
    official: bool,
    source: Option<Value>,
    releases: Vec<Value>,
    license: Option<String>,
    repository: Option<String>,
    homepage: Option<String>,
}

/// Lenient catalog source used by the tolerant runtime parser.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TolerantCatalogSource {
    kind: String,
    url: String,
    #[serde(rename = "ref", alias = "git_ref")]
    git_ref: String,
    path: String,
}

/// Lenient catalog release used by the tolerant runtime parser.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TolerantCatalogRelease {
    version: String,
    #[serde(rename = "contentHash", alias = "content_hash")]
    content_hash: String,
    commit: String,
    execution: String,
    #[serde(rename = "minimumBraid", alias = "minimum_braid")]
    minimum_braid: String,
    changelog: Option<String>,
    capabilities: Vec<String>,
}

/// Parse a catalog document fed from a fetched Git repository.
///
/// The catalog identity must be valid, while individual plugin entries are parsed tolerantly:
/// unknown keys are ignored at every level, invalid releases and invalid entries are skipped with
/// a warning, and the first entry wins when ids collide.
pub fn parse_tolerant_catalog_str(raw: &str) -> PluginResult<PluginCatalog> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| PluginError::Validation(format!("catalog parse failed: {error}")))?;
    let Value::Object(object) = value else {
        return Err(PluginError::Validation(
            "catalog document must be a JSON object".into(),
        ));
    };
    let schema = object
        .get("schema")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if schema != "braid-catalog" {
        return Err(PluginError::Validation(format!(
            "catalog schema must be `braid-catalog`, found `{schema}`"
        )));
    }
    let catalog_version = object
        .get("catalogVersion")
        .or_else(|| object.get("catalog_version"))
        .and_then(Value::as_u64)
        .ok_or_else(|| PluginError::Validation("catalog catalogVersion is required".into()))?;
    if catalog_version != 1 {
        return Err(PluginError::Validation(format!(
            "catalog catalogVersion must be 1, found {catalog_version}"
        )));
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let owner = object
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if name.trim().is_empty() || owner.trim().is_empty() {
        return Err(PluginError::Validation(
            "catalog name and owner must not be empty".into(),
        ));
    }
    let plugins_value = object
        .get("plugins")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let Value::Array(raw_plugins) = plugins_value else {
        return Err(PluginError::Validation(
            "catalog plugins must be an array".into(),
        ));
    };
    let mut plugins = Vec::with_capacity(raw_plugins.len());
    let mut seen_ids = std::collections::HashSet::new();
    for (index, raw_entry) in raw_plugins.into_iter().enumerate() {
        match tolerant_entry_to_protocol(raw_entry) {
            Ok(entry) => {
                if !seen_ids.insert(entry.id.clone()) {
                    tracing::warn!(
                        target: "braid_plugins",
                        "ignoring duplicate catalog plugin entry `{}` at index {index}",
                        entry.id
                    );
                    continue;
                }
                plugins.push(entry);
            }
            Err(error) => {
                tracing::warn!(
                    target: "braid_plugins",
                    "skipping invalid catalog plugin entry at index {index}: {error}"
                );
            }
        }
    }
    Ok(PluginCatalog {
        schema: schema.to_owned(),
        catalog_version: catalog_version as u32,
        name: name.to_owned(),
        owner: owner.to_owned(),
        plugins,
    })
}

fn tolerant_entry_to_protocol(raw: Value) -> PluginResult<PluginCatalogEntry> {
    let entry: TolerantCatalogEntry = serde_json::from_value(raw)
        .map_err(|error| PluginError::Validation(format!("catalog entry parse failed: {error}")))?;
    let source_value = entry
        .source
        .ok_or_else(|| PluginError::Validation("catalog entry source is required".into()))?;
    let source: TolerantCatalogSource = serde_json::from_value(source_value).map_err(|error| {
        PluginError::Validation(format!("catalog entry source parse failed: {error}"))
    })?;
    let source = build_catalog_source(&source.kind, &source.url, &source.git_ref, &source.path)?;
    let mut releases = Vec::with_capacity(entry.releases.len());
    for raw_release in entry.releases {
        let parsed: TolerantCatalogRelease = match serde_json::from_value(raw_release) {
            Ok(parsed) => parsed,
            Err(error) => {
                tracing::warn!(
                    target: "braid_plugins",
                    "skipping invalid release in catalog entry `{}`: {error}",
                    entry.id
                );
                continue;
            }
        };
        match build_catalog_release(
            &parsed.version,
            &parsed.content_hash,
            &parsed.commit,
            &parsed.execution,
            &parsed.minimum_braid,
            parsed.changelog,
            &parsed.capabilities,
        ) {
            Ok(release) => releases.push(release),
            Err(error) => tracing::warn!(
                target: "braid_plugins",
                "skipping invalid release in catalog entry `{}`: {error}",
                entry.id
            ),
        }
    }
    if releases.is_empty() {
        return Err(PluginError::Validation(format!(
            "catalog entry `{}` has no valid releases",
            entry.id
        )));
    }
    let entry = build_catalog_entry(
        entry.id,
        entry.name,
        entry.description,
        entry.categories,
        entry.official,
        source,
        releases,
        normalize_tolerant_metadata(entry.license, None, "license"),
        normalize_tolerant_metadata(entry.repository, Some("repository"), "repository"),
        normalize_tolerant_metadata(entry.homepage, Some("homepage"), "homepage"),
    )?;
    Ok(entry)
}

fn normalize_tolerant_metadata(
    raw: Option<String>,
    url_check: Option<&str>,
    label: &str,
) -> Option<String> {
    let value = raw?;
    if label == "license" {
        return (!value.trim().is_empty()).then_some(value);
    }
    if url_check.is_some() && validate_https_url(&value).is_err() {
        tracing::warn!(
            target: "braid_plugins",
            "ignoring invalid catalog {label} URL `{value}`"
        );
        return None;
    }
    Some(value)
}

/// Validate an https metadata URL.
pub fn validate_https_url(raw: &str) -> Result<(), String> {
    if raw
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(format!("`{raw}` is not a valid https URL"));
    }
    let Some(rest) = raw.strip_prefix("https://") else {
        return Err(format!("`{raw}` must be an https URL"));
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err(format!("`{raw}` must have a host"));
    }
    Ok(())
}

fn validate_catalog_metadata(
    license: Option<&str>,
    repository: Option<&str>,
    homepage: Option<&str>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    if let Some(license) = license
        && license.trim().is_empty()
    {
        failures.push("license must not be empty".to_string());
    }
    if let Some(repository) = repository
        && let Err(error) = validate_https_url(repository)
    {
        failures.push(format!("repository {error}"));
    }
    if let Some(homepage) = homepage
        && let Err(error) = validate_https_url(homepage)
    {
        failures.push(format!("homepage {error}"));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// Validate a catalog source git path: empty for the repository root or safe relative segments.
pub fn validate_catalog_source_path(path: &str) -> Result<(), String> {
    if path.contains('\\') {
        return Err("`path` must not contain backslashes".into());
    }
    if path.starts_with('/') {
        return Err("`path` must be relative to the repository root".into());
    }
    if path.is_empty() {
        return Ok(());
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains('\0') {
            return Err(
                "`path` must be a safe relative path without `.` or `..` segments".to_string(),
            );
        }
    }
    Ok(())
}

/// Build one validated catalog source from raw catalog fields.
pub fn build_catalog_source(
    kind: &str,
    url: &str,
    git_ref: &str,
    path: &str,
) -> PluginResult<PluginCatalogSource> {
    let kind = parse_catalog_source_kind(kind)?;
    if url.trim().is_empty() {
        return Err(PluginError::Validation(
            "catalog source url must not be empty".into(),
        ));
    }
    if git_ref.trim().is_empty() {
        return Err(PluginError::Validation(
            "catalog source ref must not be empty".into(),
        ));
    }
    validate_catalog_source_path(path).map_err(PluginError::Validation)?;
    Ok(PluginCatalogSource {
        kind,
        url: url.to_owned(),
        git_ref: git_ref.to_owned(),
        path: path.to_owned(),
    })
}

/// Build one validated catalog release from raw catalog fields.
#[allow(clippy::too_many_arguments)]
pub fn build_catalog_release(
    version: &str,
    content_hash: &str,
    commit: &str,
    execution: &str,
    minimum_braid: &str,
    changelog: Option<String>,
    capabilities: &[String],
) -> PluginResult<PluginCatalogRelease> {
    if crate::validate::parse_version(version).is_err() {
        return Err(PluginError::Validation(format!(
            "catalog release version `{version}` must be semantic versioning"
        )));
    }
    if content_hash.len() != 64 || !content_hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PluginError::Validation(format!(
            "catalog release {version} contentHash must be a 64-char hex hash"
        )));
    }
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PluginError::Validation(format!(
            "catalog release {version} commit must be a full 40-char hex commit"
        )));
    }
    let execution = parse_execution_profile(execution)?;
    if minimum_braid.trim().is_empty() {
        return Err(PluginError::Validation(format!(
            "catalog release {version} minimumBraid must not be empty"
        )));
    }
    let mut parsed_capabilities = Vec::with_capacity(capabilities.len());
    for capability in capabilities {
        parsed_capabilities.push(parse_capability(capability)?);
    }
    Ok(PluginCatalogRelease {
        version: version.to_owned(),
        content_hash: content_hash.to_owned(),
        commit: commit.to_owned(),
        execution,
        minimum_braid: minimum_braid.to_owned(),
        changelog,
        capabilities: parsed_capabilities,
    })
}

/// Build one validated catalog entry from already parsed pieces.
#[allow(clippy::too_many_arguments)]
pub fn build_catalog_entry(
    id: String,
    name: String,
    description: String,
    categories: Vec<String>,
    official: bool,
    source: PluginCatalogSource,
    releases: Vec<PluginCatalogRelease>,
    license: Option<String>,
    repository: Option<String>,
    homepage: Option<String>,
) -> PluginResult<PluginCatalogEntry> {
    if id.trim().is_empty() {
        return Err(PluginError::Validation(
            "catalog plugin id must not be empty".into(),
        ));
    }
    if releases.is_empty() {
        return Err(PluginError::Validation(format!(
            "catalog entry `{id}` must declare at least one release"
        )));
    }
    validate_catalog_metadata(
        license.as_deref(),
        repository.as_deref(),
        homepage.as_deref(),
    )
    .map_err(|error| PluginError::Validation(format!("entry `{id}`: {error}")))?;
    Ok(PluginCatalogEntry {
        id,
        name,
        description,
        categories,
        official,
        source,
        releases,
        license,
        repository,
        homepage,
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
        let control = setting
            .control
            .as_deref()
            .map(parse_setting_control)
            .transpose()?;
        let depends_on = setting
            .depends_on
            .as_ref()
            .map(|dependency| PluginSettingDependency {
                key: dependency.key.clone(),
                equals: dependency.equals.clone(),
            });
        settings.push(PluginSettingContribution {
            key: setting.key.clone(),
            title: setting.title.clone(),
            description: setting.description.clone(),
            setting_type: parse_setting_type(&setting.setting_type)?,
            default_value: setting.default_value.clone(),
            enum_values: setting.enum_values.clone(),
            control,
            placeholder: setting.placeholder.clone(),
            min: setting.min,
            max: setting.max,
            step: setting.step,
            group: setting.group.clone(),
            depends_on,
            secret: setting.secret,
        });
    }

    let mut settings_sections = Vec::with_capacity(contributions.settings_sections.len());
    for section in &contributions.settings_sections {
        let mode = parse_settings_section_mode(&section.mode)?;
        let mut scopes = Vec::with_capacity(section.scopes.len());
        for scope in &section.scopes {
            scopes.push(parse_settings_scope(scope)?);
        }
        if scopes.is_empty() {
            scopes.push(PluginSettingsScope::Global);
        }
        settings_sections.push(PluginSettingsSectionContribution {
            id: section.id.clone(),
            title: section.title.clone(),
            description: section.description.clone(),
            icon: section.icon.clone(),
            order: section.order.unwrap_or(500),
            parent_id: section.parent_id.clone(),
            mode,
            panel_id: section.panel_id.clone(),
            setting_keys: section.setting_keys.clone(),
            scopes,
            keywords: section.keywords.clone(),
        });
    }

    let mut commands = Vec::with_capacity(contributions.commands.len());
    for command in &contributions.commands {
        let mut surfaces = Vec::with_capacity(command.surfaces.len());
        for surface in &command.surfaces {
            surfaces.push(parse_command_surface(surface)?);
        }
        let action = match &command.action {
            Some(action) => Some(PluginCommandAction {
                kind: parse_navigation_kind(&action.kind)?,
                section_id: action.section_id.clone(),
                panel_id: action.panel_id.clone(),
                scope: action.scope.clone(),
            }),
            None => None,
        };
        commands.push(PluginCommandContribution {
            id: command.id.clone(),
            title: command.title.clone(),
            description: command.description.clone(),
            icon: command.icon.clone(),
            surfaces,
            action,
        });
    }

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

    let agents = contributions
        .agents
        .iter()
        .map(|agent| PluginAgentContribution {
            agent_id: agent.agent_id.clone(),
            display_name: agent.display_name.clone(),
            can_delegate: agent.can_delegate,
            max_child_depth: agent.max_child_depth,
            system_prompt: agent.system_prompt.clone(),
        })
        .collect();

    let skills = contributions
        .skills
        .iter()
        .map(|skill| PluginSkillContribution {
            name: skill.name.clone(),
            description: skill.description.clone(),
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
            settings_sections,
            composer_mentions: contributions.composer_mentions.clone(),
            commands,
            mcp_servers,
            agents,
            skills,
        },
        license: strict.license.clone(),
        repository: strict.repository.clone(),
        homepage: strict.homepage.clone(),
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
        "agent:orchestrate" => Ok(PluginCapability::AgentOrchestrate),
        "worktree:manage" => Ok(PluginCapability::WorktreeManage),
        "approval:request" => Ok(PluginCapability::ApprovalRequest),
        "workspace:read" => Ok(PluginCapability::WorkspaceRead),
        "storage:own" => Ok(PluginCapability::StorageOwn),
        "settings:own" => Ok(PluginCapability::SettingsOwn),
        "mcp:register" => Ok(PluginCapability::McpRegister),
        "notifications:show" => Ok(PluginCapability::NotificationsShow),
        "providers:read" => Ok(PluginCapability::ProvidersRead),
        other => Err(PluginError::Validation(format!(
            "unknown capability `{other}`"
        ))),
    }
}

/// Parse a closed panel UI kind spelling.
pub fn parse_panel_ui(raw: &str) -> PluginResult<PluginPanelUiKind> {
    match raw {
        "components" => Ok(PluginPanelUiKind::Components),
        "html" => Err(PluginError::Validation(
            "panel ui kind `html` is not supported; panels must use ui `components`".into(),
        )),
        other => Err(PluginError::Validation(format!(
            "unknown panel ui kind `{other}`"
        ))),
    }
}

/// Parse a closed command surface spelling.
pub fn parse_command_surface(raw: &str) -> PluginResult<PluginCommandSurface> {
    match raw {
        "palette" => Ok(PluginCommandSurface::Palette),
        "thread_actions" => Ok(PluginCommandSurface::ThreadActions),
        "session_context" => Ok(PluginCommandSurface::SessionContext),
        other => Err(PluginError::Validation(format!(
            "unknown command surface `{other}`"
        ))),
    }
}

/// Parse a closed declarative navigation kind spelling.
pub fn parse_navigation_kind(raw: &str) -> PluginResult<PluginUiNavigationKind> {
    match raw {
        "open_settings_section" => Ok(PluginUiNavigationKind::OpenSettingsSection),
        "open_panel" => Ok(PluginUiNavigationKind::OpenPanel),
        other => Err(PluginError::Validation(format!(
            "unknown navigation kind `{other}`"
        ))),
    }
}

/// Parse a closed settings section mode spelling.
pub fn parse_settings_section_mode(raw: &str) -> PluginResult<PluginSettingsSectionMode> {
    match raw {
        "form" => Ok(PluginSettingsSectionMode::Form),
        "panel" => Ok(PluginSettingsSectionMode::Panel),
        "hybrid" => Ok(PluginSettingsSectionMode::Hybrid),
        other => Err(PluginError::Validation(format!(
            "unknown settings section mode `{other}`"
        ))),
    }
}

/// Parse a closed settings scope spelling.
pub fn parse_settings_scope(raw: &str) -> PluginResult<PluginSettingsScope> {
    match raw {
        "global" => Ok(PluginSettingsScope::Global),
        "project" => Ok(PluginSettingsScope::Project),
        "thread" => Ok(PluginSettingsScope::Thread),
        other => Err(PluginError::Validation(format!(
            "unknown settings scope `{other}`"
        ))),
    }
}

/// Parse a closed setting control spelling.
pub fn parse_setting_control(raw: &str) -> PluginResult<PluginSettingControl> {
    match raw {
        "text" => Ok(PluginSettingControl::Text),
        "textarea" => Ok(PluginSettingControl::Textarea),
        "password" => Ok(PluginSettingControl::Password),
        "number" => Ok(PluginSettingControl::Number),
        "select" => Ok(PluginSettingControl::Select),
        "switch" => Ok(PluginSettingControl::Switch),
        "checkbox" => Ok(PluginSettingControl::Checkbox),
        other => Err(PluginError::Validation(format!(
            "unknown setting control `{other}`"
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

fn parse_catalog_source_kind(raw: &str) -> PluginResult<PluginCatalogSourceKind> {
    match raw {
        "git" => Ok(PluginCatalogSourceKind::Git),
        other => Err(PluginError::Validation(format!(
            "unknown catalog source kind `{other}`; catalogs require `git` sources"
        ))),
    }
}
