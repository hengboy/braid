//! Strict plugin package validation and safe archive extraction.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use braid_protocol::plugin::{
    PluginCapability, PluginExecutionProfile, PluginManifest, PluginPanelUiKind, PluginSettingType,
    PluginSettingsSectionMode, PluginUiNavigationKind, PluginValidationCheck,
    PluginValidationReport,
};
use flate2::read::GzDecoder;
use serde_json::Value;

use crate::error::{PluginError, PluginResult};
use crate::hash::{MAX_PLUGIN_BYTES, MAX_PLUGIN_FILES, hash_plugin_tree};
use crate::manifest::{
    StrictPluginManifest, StrictPluginSetting, parse_capability, parse_command_surface,
    parse_execution_profile, parse_navigation_kind, parse_panel_ui, parse_setting_control,
    parse_setting_type, parse_settings_scope, parse_settings_section_mode,
    parse_strict_catalog_str, parse_strict_manifest_file, strict_catalog_checks,
    strict_manifest_to_protocol,
};

/// Controlled icon tokens a settings section may reference.
const SETTINGS_SECTION_ICONS: [&str; 24] = [
    "blocks",
    "users",
    "sparkles",
    "notebook",
    "wrench",
    "terminal",
    "bot",
    "git-branch",
    "database",
    "globe",
    "shield",
    "bell",
    "code",
    "file-text",
    "folder",
    "layers",
    "layout-grid",
    "message-square",
    "search",
    "sliders",
    "zap",
    "cpu",
    "key",
    "workflow",
];

/// Running Braid host version advertised to plugin engine ranges.
pub fn host_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Parse a strict `major.minor.patch` semantic version.
pub fn parse_version(raw: &str) -> Result<(u64, u64, u64), String> {
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 {
        return Err(format!(
            "`{raw}` must have three dot-separated numeric components"
        ));
    }
    let mut numbers = [0u64; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("`{raw}` has a non-numeric version component"));
        }
        if part.len() > 1 && part.starts_with('0') {
            return Err(format!("`{raw}` has a leading zero in a version component"));
        }
        numbers[index] = part
            .parse::<u64>()
            .map_err(|_| format!("`{raw}` has an out-of-range version component"))?;
    }
    Ok((numbers[0], numbers[1], numbers[2]))
}

/// Parse an engine range in the form `>=x.y.z`.
pub fn parse_engine_range(raw: &str) -> Result<(u64, u64, u64), String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix(">=") else {
        return Err(format!("engine range `{raw}` must start with `>=`"));
    };
    parse_version(rest.trim())
}

/// Privilege ordering for execution profiles.
pub fn execution_privilege_rank(profile: PluginExecutionProfile) -> u8 {
    match profile {
        PluginExecutionProfile::Data => 0,
        PluginExecutionProfile::Declarative => 1,
        PluginExecutionProfile::SandboxedUi => 2,
        PluginExecutionProfile::Sidecar => 3,
        PluginExecutionProfile::Unknown => 255,
    }
}

/// Whether one capability is restricted to the sidecar execution profile.
pub fn is_privileged_capability(capability: PluginCapability) -> bool {
    matches!(
        capability,
        PluginCapability::AgentSpawn
            | PluginCapability::AgentOrchestrate
            | PluginCapability::WorktreeManage
            | PluginCapability::ThreadWakeup
            | PluginCapability::ApprovalRequest
    )
}

/// Whether a manifest id or publisher segment matches the qualified identifier grammar.
pub fn identity_segment_valid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes.len() > 48 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

fn skill_name_valid(raw: &str) -> bool {
    raw.strip_prefix('/').is_some_and(identity_segment_valid)
}

/// Maximum declared skill contributions per plugin.
const MAX_PLUGIN_SKILLS: usize = 32;
/// Maximum characters of one skill contribution description.
const MAX_PLUGIN_SKILL_DESCRIPTION_CHARS: usize = 240;
/// Maximum bytes read from a package `README.md`.
pub const MAX_PACKAGE_README_BYTES: usize = 64 * 1024;

/// Read a bounded package-root `README.md` when it is a regular non-symlink UTF-8 file.
///
/// Returns `None` when the file is missing, a symlink or non-regular file, larger than 64 KiB,
/// not valid UTF-8 or empty after trimming. CRLF newlines are normalized to LF and the result is
/// trimmed.
pub(crate) fn read_package_readme(root: &Path) -> Option<String> {
    let path = root.join("README.md");
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() > MAX_PACKAGE_README_BYTES as u64 {
        return None;
    }
    let file = File::open(&path).ok()?;
    let mut bytes = Vec::new();
    file.take((MAX_PACKAGE_README_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_PACKAGE_README_BYTES {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let trimmed = text.replace("\r\n", "\n");
    let trimmed = trimmed.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validate a plugin directory and return an itemized report.
pub fn validate_plugin_directory(root: &Path) -> PluginValidationReport {
    let mut checks = Vec::new();
    let mut report = PluginValidationReport::default();

    let root_meta = match fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(error) => {
            checks.push(PluginValidationCheck {
                code: "package_root".into(),
                passed: false,
                message: format!("cannot inspect {}: {error}", root.display()),
            });
            report.checks = checks;
            return report;
        }
    };
    if root_meta.file_type().is_symlink() {
        checks.push(PluginValidationCheck {
            code: "package_root".into(),
            passed: false,
            message: "plugin root must not be a symlink".into(),
        });
        report.checks = checks;
        return report;
    }
    if !root_meta.is_dir() {
        checks.push(PluginValidationCheck {
            code: "package_root".into(),
            passed: false,
            message: "plugin path must be a directory".into(),
        });
        report.checks = checks;
        return report;
    }
    checks.push(PluginValidationCheck {
        code: "package_root".into(),
        passed: true,
        message: "package root is a directory".into(),
    });

    let manifest_path = root.join("braid-plugin.json");
    let manifest_meta = fs::symlink_metadata(&manifest_path);
    let manifest_ok =
        matches!(&manifest_meta, Ok(meta) if meta.is_file() && !meta.file_type().is_symlink());
    checks.push(PluginValidationCheck {
        code: "manifest_file".into(),
        passed: manifest_ok,
        message: if manifest_ok {
            "root braid-plugin.json exists".into()
        } else {
            "root braid-plugin.json is missing or is not a regular file".into()
        },
    });
    if !manifest_ok {
        report.checks = checks;
        return report;
    }

    let strict = match parse_strict_manifest_file(root) {
        Ok(strict) => {
            checks.push(PluginValidationCheck {
                code: "manifest_strict".into(),
                passed: true,
                message: "braid-plugin.json parsed in strict mode with no unknown fields".into(),
            });
            strict
        }
        Err(error) => {
            checks.push(PluginValidationCheck {
                code: "manifest_strict".into(),
                passed: false,
                message: error.to_string(),
            });
            report.checks = checks;
            return report;
        }
    };

    validate_strict(root, &strict, &mut checks, &mut report);
    report.valid = !checks.is_empty() && checks.iter().all(|check| check.passed);
    report.checks = checks;
    report
}

fn validate_strict(
    root: &Path,
    strict: &StrictPluginManifest,
    checks: &mut Vec<PluginValidationCheck>,
    report: &mut PluginValidationReport,
) {
    let id_valid = identity_segment_valid(&strict.id);
    let publisher_valid = identity_segment_valid(&strict.publisher);
    if !strict.id.trim().is_empty() && !strict.publisher.trim().is_empty() {
        report.qualified_key = Some(format!("{}.{}", strict.publisher, strict.id));
    }
    if !strict.version.trim().is_empty() {
        report.version = Some(strict.version.clone());
    }

    checks.push(PluginValidationCheck {
        code: "schema".into(),
        passed: strict.schema == "braid-plugin",
        message: if strict.schema == "braid-plugin" {
            "schema is braid-plugin".into()
        } else {
            format!("schema must be `braid-plugin`, found `{}`", strict.schema)
        },
    });

    let identity_message = if id_valid && publisher_valid {
        "id and publisher match the qualified identifier grammar".into()
    } else {
        format!(
            "id `{}` and publisher `{}` must each match ^[a-z0-9][a-z0-9-]{{1,47}}$",
            strict.id, strict.publisher
        )
    };
    checks.push(PluginValidationCheck {
        code: "identity".into(),
        passed: id_valid && publisher_valid,
        message: identity_message,
    });

    let version_valid = parse_version(&strict.version).is_ok();
    checks.push(PluginValidationCheck {
        code: "version_semver".into(),
        passed: version_valid,
        message: match parse_version(&strict.version) {
            Ok(_) => format!("version {} is valid semantic versioning", strict.version),
            Err(reason) => format!("invalid plugin version: {reason}"),
        },
    });

    let mut engine_required = None;
    let engine_range_error = match parse_engine_range(&strict.engines.braid) {
        Ok(required) => {
            engine_required = Some(required);
            None
        }
        Err(reason) => Some(reason),
    };
    checks.push(PluginValidationCheck {
        code: "engine_range".into(),
        passed: engine_range_error.is_none(),
        message: engine_range_error.unwrap_or_else(|| {
            format!("engines.braid `{}` is a valid range", strict.engines.braid)
        }),
    });

    match (engine_required, parse_version(host_version())) {
        (Some(required), Ok(host)) => {
            let satisfied = host >= required;
            checks.push(PluginValidationCheck {
                code: "engine_host".into(),
                passed: satisfied,
                message: format!(
                    "plugin requires braid >= {}.{}.{}; host version is {}",
                    required.0,
                    required.1,
                    required.2,
                    host_version()
                ),
            });
        }
        (Some(required), Err(reason)) => {
            checks.push(PluginValidationCheck {
                code: "engine_host".into(),
                passed: false,
                message: format!(
                    "host version cannot be compared with >= {}.{}.{}: {reason}",
                    required.0, required.1, required.2
                ),
            });
        }
        (None, _) => {
            checks.push(PluginValidationCheck {
                code: "engine_host".into(),
                passed: false,
                message: "engine compatibility cannot be checked without a valid range".into(),
            });
        }
    }

    let execution = parse_execution_profile(&strict.execution);
    match &execution {
        Ok(profile) => report.execution = Some(*profile),
        Err(_error) => report.execution = None,
    }
    checks.push(PluginValidationCheck {
        code: "execution_profile".into(),
        passed: execution.is_ok(),
        message: match &execution {
            Ok(profile) => format!("execution profile `{}` is recognized", profile.as_str()),
            Err(error) => error.to_string(),
        },
    });

    let mut parsed_capabilities = Vec::with_capacity(strict.capabilities.len());
    let mut capability_errors = Vec::new();
    for raw in &strict.capabilities {
        match parse_capability(raw) {
            Ok(capability) => parsed_capabilities.push(capability),
            Err(error) => capability_errors.push(error.to_string()),
        }
    }
    checks.push(PluginValidationCheck {
        code: "capabilities".into(),
        passed: capability_errors.is_empty(),
        message: if capability_errors.is_empty() {
            format!(
                "{} declared capabilities are within the closed host capability set",
                strict.capabilities.len()
            )
        } else {
            capability_errors.join("; ")
        },
    });

    let execution_guard_result = match &execution {
        Ok(profile) => check_execution_guards(strict, *profile, &parsed_capabilities),
        Err(_) => Err(vec![
            "cannot check execution guards for an unknown profile".to_string(),
        ]),
    };
    checks.push(match &execution_guard_result {
        Ok(()) => PluginValidationCheck {
            code: "execution_guards".into(),
            passed: true,
            message: "contributions and capabilities match the declared execution profile".into(),
        },
        Err(violations) => PluginValidationCheck {
            code: "execution_guards".into(),
            passed: false,
            message: violations.join("; "),
        },
    });

    let main_check = check_main_entry(root, strict, execution.as_ref().ok());
    checks.push(main_check);

    let mut panel_failures = Vec::new();
    let mut panel_ids = HashSet::new();
    for panel in &strict.contributes.panels {
        if panel.id.trim().is_empty() {
            panel_failures.push("panel id must not be empty".to_string());
        } else if !panel_ids.insert(panel.id.clone()) {
            panel_failures.push(format!("duplicate panel id `{}`", panel.id));
        }
        if panel.title.trim().is_empty() {
            panel_failures.push(format!("panel `{}` title must not be empty", panel.id));
        }
        if panel.id.contains("://")
            || panel.id.contains("..")
            || panel.id.contains('\\')
            || panel.id.starts_with('/')
            || panel.id.contains('?')
            || panel
                .id
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            panel_failures.push(format!(
                "panel id `{}` must be a plugin-local identifier, not a URL or path",
                panel.id
            ));
        }
        if let Err(error) = parse_panel_ui(&panel.ui) {
            panel_failures.push(format!("panel `{}`: {error}", panel.id));
        }
        match safe_package_file(root, &panel.entry) {
            Ok(()) => {}
            Err(reason) => panel_failures.push(format!(
                "panel `{}` entry `{}` is invalid: {reason}",
                panel.id, panel.entry
            )),
        }
        if let Some(icon) = &panel.icon
            && let Err(reason) = safe_package_file(root, icon)
        {
            panel_failures.push(format!(
                "panel `{}` icon `{icon}` is invalid: {reason}",
                panel.id
            ));
        }
    }
    checks.push(PluginValidationCheck {
        code: "panel_entries".into(),
        passed: panel_failures.is_empty(),
        message: if panel_failures.is_empty() {
            format!(
                "{} panel entries and icons exist inside the package",
                strict.contributes.panels.len()
            )
        } else {
            panel_failures.join("; ")
        },
    });

    let declared_setting_keys: HashSet<String> = strict
        .contributes
        .settings
        .iter()
        .filter(|setting| !setting.key.trim().is_empty())
        .map(|setting| setting.key.clone())
        .collect();
    let mut setting_failures = Vec::new();
    let mut setting_keys = HashSet::new();
    for setting in &strict.contributes.settings {
        let key = setting.key.clone();
        if key.trim().is_empty() {
            setting_failures.push("setting key must not be empty".to_string());
            continue;
        }
        if !setting_keys.insert(key.clone()) {
            setting_failures.push(format!("duplicate setting key `{key}`"));
        }
        if setting.title.trim().is_empty() {
            setting_failures.push(format!("setting `{key}` title must not be empty"));
        }
        match parse_setting_type(&setting.setting_type) {
            Ok(setting_type) => {
                if let Some(default) = &setting.default_value
                    && !value_matches_setting_type(default, setting_type)
                {
                    setting_failures.push(format!(
                        "setting `{key}` default does not match type `{}`",
                        setting.setting_type
                    ));
                }
                if !setting.enum_values.is_empty() {
                    if setting_type != PluginSettingType::String {
                        setting_failures.push(format!(
                            "setting `{key}` enum is only allowed for type `string`, found `{}`",
                            setting.setting_type
                        ));
                    }
                    if setting
                        .enum_values
                        .iter()
                        .any(|entry| entry.trim().is_empty())
                    {
                        setting_failures
                            .push(format!("setting `{key}` enum entries must not be empty"));
                    }
                    if let Some(default) = &setting.default_value {
                        let in_enum = default.as_str().is_some_and(|text| {
                            setting.enum_values.iter().any(|allowed| allowed == text)
                        });
                        if !in_enum {
                            setting_failures.push(format!(
                                "setting `{key}` default must be a string present in the declared enum"
                            ));
                        }
                    }
                }
            }
            Err(error) => setting_failures.push(format!("setting `{key}`: {error}")),
        }
        if let Some(control) = &setting.control
            && let Err(error) = parse_setting_control(control)
        {
            setting_failures.push(format!("setting `{key}`: {error}"));
        }
        if let Some(placeholder) = &setting.placeholder
            && placeholder.chars().count() > 120
        {
            setting_failures.push(format!(
                "setting `{key}` placeholder must be at most 120 characters"
            ));
        }
        for (name, value) in [
            ("min", setting.min),
            ("max", setting.max),
            ("step", setting.step),
        ] {
            if let Some(number) = value
                && !number.is_finite()
            {
                setting_failures.push(format!("setting `{key}` {name} must be a finite number"));
            }
        }
        if let (Some(min), Some(max)) = (setting.min, setting.max)
            && min.is_finite()
            && max.is_finite()
            && min > max
        {
            setting_failures.push(format!(
                "setting `{key}` min {min} must not exceed max {max}"
            ));
        }
        if let Some(step) = setting.step
            && step.is_finite()
            && step <= 0.0
        {
            setting_failures.push(format!("setting `{key}` step must be greater than 0"));
        }
        if let Some(dependency) = &setting.depends_on {
            if dependency.key.trim().is_empty() {
                setting_failures.push(format!("setting `{key}` dependsOn key must not be empty"));
            } else if dependency.key == key {
                setting_failures.push(format!(
                    "setting `{key}` dependsOn must reference another setting"
                ));
            } else if !declared_setting_keys.contains(&dependency.key) {
                setting_failures.push(format!(
                    "setting `{key}` dependsOn references undeclared setting `{}`",
                    dependency.key
                ));
            }
        }
    }
    if let Some(cycle_key) = find_setting_dependency_cycle(&strict.contributes.settings) {
        setting_failures.push(format!(
            "setting dependency cycle detected involving `{cycle_key}`"
        ));
    }
    checks.push(PluginValidationCheck {
        code: "settings".into(),
        passed: setting_failures.is_empty(),
        message: if setting_failures.is_empty() {
            format!(
                "{} declared settings are well-formed",
                strict.contributes.settings.len()
            )
        } else {
            setting_failures.join("; ")
        },
    });

    let mut section_failures = Vec::new();
    let component_panel_ids: HashSet<String> = strict
        .contributes
        .panels
        .iter()
        .filter(|panel| matches!(parse_panel_ui(&panel.ui), Ok(PluginPanelUiKind::Components)))
        .map(|panel| panel.id.clone())
        .collect();
    let all_section_ids: HashSet<String> = strict
        .contributes
        .settings_sections
        .iter()
        .filter(|section| !section.id.trim().is_empty())
        .map(|section| section.id.clone())
        .collect();
    let mut seen_section_ids = HashSet::new();
    for section in &strict.contributes.settings_sections {
        let label = if section.id.trim().is_empty() {
            "<empty>"
        } else {
            section.id.as_str()
        };
        if !identity_segment_valid(&section.id) {
            section_failures.push(format!(
                "settings section id `{}` must match ^[a-z0-9][a-z0-9-]{{1,47}}$",
                section.id
            ));
        } else if !seen_section_ids.insert(section.id.clone()) {
            section_failures.push(format!("duplicate settings section id `{}`", section.id));
        }
        let title_len = section.title.trim().chars().count();
        if title_len == 0 {
            section_failures.push(format!(
                "settings section `{label}` title must not be empty"
            ));
        } else if title_len > 48 {
            section_failures.push(format!(
                "settings section `{label}` title must be at most 48 characters"
            ));
        }
        if let Some(description) = &section.description
            && description.chars().count() > 200
        {
            section_failures.push(format!(
                "settings section `{label}` description must be at most 200 characters"
            ));
        }
        if let Some(icon) = &section.icon
            && !SETTINGS_SECTION_ICONS.contains(&icon.as_str())
        {
            section_failures.push(format!(
                "settings section `{label}` icon `{icon}` is not in the approved icon set"
            ));
        }
        if let Some(order) = section.order
            && order > 1000
        {
            section_failures.push(format!(
                "settings section `{label}` order {order} exceeds the maximum of 1000"
            ));
        }
        if let Some(parent_id) = &section.parent_id {
            if parent_id == &section.id {
                section_failures.push(format!(
                    "settings section `{label}` cannot be its own parent"
                ));
            } else if !all_section_ids.contains(parent_id) {
                section_failures.push(format!(
                    "settings section `{label}` parentId `{parent_id}` must reference another declared settings section"
                ));
            } else if strict
                .contributes
                .settings_sections
                .iter()
                .find(|candidate| &candidate.id == parent_id)
                .is_some_and(|parent| parent.parent_id.is_some())
            {
                section_failures.push(format!(
                    "settings section `{label}` parentId `{parent_id}` must be a top-level section; nesting deeper than 2 levels is not allowed"
                ));
            }
        }
        match parse_settings_section_mode(&section.mode) {
            Ok(mode) => {
                match mode {
                    PluginSettingsSectionMode::Form => {
                        if section.panel_id.is_some() {
                            section_failures.push(format!(
                                "settings section `{label}` mode `form` must not declare panelId"
                            ));
                        }
                    }
                    PluginSettingsSectionMode::Panel => {
                        match &section.panel_id {
                            Some(panel_id) if component_panel_ids.contains(panel_id) => {}
                            Some(panel_id) => section_failures.push(format!(
                                "settings section `{label}` panelId `{panel_id}` must reference a declared panel with ui `components`"
                            )),
                            None => section_failures.push(format!(
                                "settings section `{label}` mode `panel` requires panelId"
                            )),
                        }
                        if !section.setting_keys.is_empty() {
                            section_failures.push(format!(
                                "settings section `{label}` mode `panel` must not declare settingKeys"
                            ));
                        }
                    }
                    PluginSettingsSectionMode::Hybrid => match &section.panel_id {
                        Some(panel_id) if component_panel_ids.contains(panel_id) => {}
                        Some(panel_id) => section_failures.push(format!(
                            "settings section `{label}` panelId `{panel_id}` must reference a declared panel with ui `components`"
                        )),
                        None => section_failures.push(format!(
                            "settings section `{label}` mode `hybrid` requires panelId"
                        )),
                    },
                    PluginSettingsSectionMode::Unknown => {}
                }
                if !matches!(mode, PluginSettingsSectionMode::Panel) {
                    for key in &section.setting_keys {
                        if key.trim().is_empty() {
                            section_failures.push(format!(
                                "settings section `{label}` settingKeys must not contain empty keys"
                            ));
                        } else if !declared_setting_keys.contains(key) {
                            section_failures.push(format!(
                                "settings section `{label}` settingKeys references undeclared setting `{key}`"
                            ));
                        }
                    }
                }
            }
            Err(error) => section_failures.push(format!("settings section `{label}`: {error}")),
        }
        let mut seen_scopes = HashSet::new();
        for scope in &section.scopes {
            match parse_settings_scope(scope) {
                Ok(parsed) => {
                    if !seen_scopes.insert(parsed) {
                        section_failures.push(format!(
                            "settings section `{label}` has duplicate scope `{scope}`"
                        ));
                    }
                }
                Err(error) => section_failures.push(format!("settings section `{label}`: {error}")),
            }
        }
        if section.keywords.len() > 16 {
            section_failures.push(format!(
                "settings section `{label}` may declare at most 16 keywords"
            ));
        }
        for keyword in &section.keywords {
            let length = keyword.chars().count();
            if !(1..=32).contains(&length) {
                section_failures.push(format!(
                    "settings section `{label}` keyword `{keyword}` must be 1..=32 characters"
                ));
            }
        }
    }
    checks.push(PluginValidationCheck {
        code: "settings_sections".into(),
        passed: section_failures.is_empty(),
        message: if section_failures.is_empty() {
            format!(
                "{} declared settings sections are well-formed",
                strict.contributes.settings_sections.len()
            )
        } else {
            section_failures.join("; ")
        },
    });

    let mut contribution_failures = Vec::new();
    let mut seen_command_ids = HashSet::new();
    for command in &strict.contributes.commands {
        let label = if command.id.trim().is_empty() {
            "<empty>"
        } else {
            command.id.as_str()
        };
        if command.id.trim().is_empty() || command.title.trim().is_empty() {
            contribution_failures.push("command id and title must not be empty".to_string());
        } else if !seen_command_ids.insert(command.id.clone()) {
            contribution_failures.push(format!("duplicate command id `{}`", command.id));
        }
        if let Some(icon) = &command.icon
            && !SETTINGS_SECTION_ICONS.contains(&icon.as_str())
        {
            contribution_failures.push(format!(
                "command `{label}` icon `{icon}` is not in the approved icon set"
            ));
        }
        let mut seen_surfaces = HashSet::new();
        for surface in &command.surfaces {
            match parse_command_surface(surface) {
                Ok(parsed) => {
                    if !seen_surfaces.insert(parsed) {
                        contribution_failures.push(format!(
                            "command `{label}` has duplicate surface `{surface}`"
                        ));
                    }
                }
                Err(error) => contribution_failures.push(format!("command `{label}`: {error}")),
            }
        }
        if let Some(action) = &command.action {
            match parse_navigation_kind(&action.kind) {
                Ok(PluginUiNavigationKind::OpenSettingsSection) => {
                    if action.panel_id.is_some() {
                        contribution_failures.push(format!(
                            "command `{label}` action `open_settings_section` must not declare panelId"
                        ));
                    }
                    match &action.section_id {
                        Some(section_id) if all_section_ids.contains(section_id) => {}
                        Some(section_id) => contribution_failures.push(format!(
                            "command `{label}` action `open_settings_section` references undeclared settings section `{section_id}`"
                        )),
                        None => contribution_failures.push(format!(
                            "command `{label}` action `open_settings_section` requires sectionId"
                        )),
                    }
                }
                Ok(PluginUiNavigationKind::OpenPanel) => {
                    if action.section_id.is_some() {
                        contribution_failures.push(format!(
                            "command `{label}` action `open_panel` must not declare sectionId"
                        ));
                    }
                    match &action.panel_id {
                        Some(panel_id) if component_panel_ids.contains(panel_id) => {}
                        Some(panel_id) => contribution_failures.push(format!(
                            "command `{label}` action `open_panel` references undeclared panel `{panel_id}`"
                        )),
                        None => contribution_failures.push(format!(
                            "command `{label}` action `open_panel` requires panelId"
                        )),
                    }
                }
                Ok(PluginUiNavigationKind::Unknown) => contribution_failures.push(format!(
                    "command `{label}` action kind `{}` is unknown",
                    action.kind
                )),
                Err(error) => contribution_failures.push(format!("command `{label}`: {error}")),
            }
            if let Some(scope) = &action.scope
                && let Err(error) = parse_settings_scope(scope)
            {
                contribution_failures.push(format!("command `{label}`: {error}"));
            }
        }
    }
    for server in &strict.contributes.mcp_servers {
        if server.name.trim().is_empty() || server.transport.trim().is_empty() {
            contribution_failures
                .push("MCP server name and transport must not be empty".to_string());
        }
    }
    for agent in &strict.contributes.agents {
        if agent.agent_id.trim().is_empty() || agent.display_name.trim().is_empty() {
            contribution_failures.push("agent id and display name must not be empty".to_string());
        }
        if agent.max_child_depth > 8 {
            contribution_failures.push(format!(
                "agent `{}` maxChildDepth {} exceeds the host limit of 8",
                agent.agent_id, agent.max_child_depth
            ));
        }
    }
    if strict
        .contributes
        .composer_mentions
        .iter()
        .any(|mention| mention.trim().is_empty())
    {
        contribution_failures.push("composer mentions must not be empty".to_string());
    }
    if strict.contributes.skills.len() > MAX_PLUGIN_SKILLS {
        contribution_failures.push(format!(
            "at most {MAX_PLUGIN_SKILLS} skills may be declared, found {}",
            strict.contributes.skills.len()
        ));
    }
    let mut seen_skill_names = HashSet::new();
    for skill in &strict.contributes.skills {
        let label = if skill.name.trim().is_empty() {
            "<empty>"
        } else {
            skill.name.as_str()
        };
        if !skill_name_valid(&skill.name) {
            contribution_failures.push(format!(
                "skill `{}` name must match ^/[a-z0-9][a-z0-9-]{{1,47}}$",
                skill.name
            ));
        } else if !seen_skill_names.insert(skill.name.clone()) {
            contribution_failures.push(format!("duplicate skill name `{}`", skill.name));
        }
        let description_len = skill.description.chars().count();
        if skill.description.trim().is_empty() {
            contribution_failures.push(format!("skill `{label}` description must not be empty"));
        } else if description_len > MAX_PLUGIN_SKILL_DESCRIPTION_CHARS {
            contribution_failures.push(format!(
                "skill `{label}` description must be at most {MAX_PLUGIN_SKILL_DESCRIPTION_CHARS} characters"
            ));
        }
    }
    checks.push(PluginValidationCheck {
        code: "contributions".into(),
        passed: contribution_failures.is_empty(),
        message: if contribution_failures.is_empty() {
            "commands, MCP servers, agents, composer mentions and skills are well-formed".into()
        } else {
            contribution_failures.join("; ")
        },
    });

    match hash_plugin_tree(root) {
        Ok(hash) => {
            report.content_hash = Some(hash.clone());
            checks.push(PluginValidationCheck {
                code: "tree_safety_hash".into(),
                passed: true,
                message: format!("tree hash computed deterministically as {hash}"),
            });
        }
        Err(error) => {
            checks.push(PluginValidationCheck {
                code: "tree_safety_hash".into(),
                passed: false,
                message: error.to_string(),
            });
        }
    }
}

fn check_execution_guards(
    strict: &StrictPluginManifest,
    profile: PluginExecutionProfile,
    capabilities: &[PluginCapability],
) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    if !strict.contributes.panels.is_empty()
        && !matches!(
            profile,
            PluginExecutionProfile::SandboxedUi | PluginExecutionProfile::Sidecar
        )
    {
        violations.push(format!(
            "execution profile `{}` cannot contribute panels",
            profile.as_str()
        ));
    }
    for capability in capabilities {
        if is_privileged_capability(*capability) && profile != PluginExecutionProfile::Sidecar {
            violations.push(format!(
                "privileged capability `{}` requires execution profile `sidecar`, found `{}`",
                capability.as_str(),
                profile.as_str()
            ));
        }
    }
    if profile == PluginExecutionProfile::Data && strict.main.is_some() {
        violations.push("execution profile `data` forbids main".into());
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn check_main_entry(
    root: &Path,
    strict: &StrictPluginManifest,
    execution: Option<&PluginExecutionProfile>,
) -> PluginValidationCheck {
    match execution {
        Some(PluginExecutionProfile::Sidecar) => match &strict.main {
            Some(main) => match safe_package_file(root, main) {
                Ok(()) => {
                    let path = root.join(main);
                    let is_script =
                        main.ends_with(".mjs") || main.ends_with(".js") || main.ends_with(".sh");
                    if !is_script && !is_executable_file(&path) {
                        PluginValidationCheck {
                            code: "main_entry".into(),
                            passed: false,
                            message: format!(
                                "sidecar main `{main}` must be executable or use .mjs/.js/.sh"
                            ),
                        }
                    } else {
                        PluginValidationCheck {
                            code: "main_entry".into(),
                            passed: true,
                            message: format!("sidecar main `{main}` exists inside the package"),
                        }
                    }
                }
                Err(reason) => PluginValidationCheck {
                    code: "main_entry".into(),
                    passed: false,
                    message: format!("sidecar main `{main}` is invalid: {reason}"),
                },
            },
            None => PluginValidationCheck {
                code: "main_entry".into(),
                passed: false,
                message: "execution profile `sidecar` requires a main entrypoint".into(),
            },
        },
        Some(profile) => {
            if strict.main.is_some() {
                PluginValidationCheck {
                    code: "main_entry".into(),
                    passed: false,
                    message: format!(
                        "execution profile `{}` forbids a main entrypoint or process",
                        profile.as_str()
                    ),
                }
            } else {
                PluginValidationCheck {
                    code: "main_entry".into(),
                    passed: true,
                    message: format!(
                        "no main entrypoint declared for profile `{}`",
                        profile.as_str()
                    ),
                }
            }
        }
        None => PluginValidationCheck {
            code: "main_entry".into(),
            passed: false,
            message: "cannot verify main entrypoint for an unknown execution profile".into(),
        },
    }
}

fn find_setting_dependency_cycle(settings: &[StrictPluginSetting]) -> Option<String> {
    let dependencies: HashMap<&str, &str> = settings
        .iter()
        .filter_map(|setting| {
            setting
                .depends_on
                .as_ref()
                .map(|dependency| (setting.key.as_str(), dependency.key.as_str()))
        })
        .collect();
    for start in dependencies.keys() {
        let mut visited = HashSet::new();
        let mut current = Some(*start);
        while let Some(node) = current {
            if !visited.insert(node) {
                return Some(node.to_string());
            }
            current = dependencies.get(node).copied();
        }
    }
    None
}

fn value_matches_setting_type(value: &Value, setting_type: PluginSettingType) -> bool {
    match setting_type {
        PluginSettingType::String => value.is_string(),
        PluginSettingType::Number => value.is_number(),
        PluginSettingType::Integer => {
            value.is_i64()
                || value.is_u64()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        PluginSettingType::Boolean => value.is_boolean(),
        PluginSettingType::Unknown => false,
    }
}

/// Check that a relative package path is safe, exists and stays within `root`.
pub fn safe_package_file(root: &Path, relative: &str) -> Result<(), String> {
    let path = safe_relative_path(relative)?;
    let candidate = root.join(&path);
    let meta = fs::symlink_metadata(&candidate)
        .map_err(|error| format!("file does not exist ({error})"))?;
    if meta.file_type().is_symlink() {
        return Err("symlink is not allowed".into());
    }
    if !meta.is_file() {
        return Err("path must point to a regular file".into());
    }
    let canonical_root = fs::canonicalize(root).map_err(|error| error.to_string())?;
    let canonical_candidate = fs::canonicalize(&candidate).map_err(|error| error.to_string())?;
    if !canonical_candidate.starts_with(&canonical_root) {
        return Err("path escapes the package root".into());
    }
    Ok(())
}

/// Lexically validate a package-relative path.
pub fn safe_relative_path(relative: &str) -> Result<PathBuf, String> {
    if relative.trim().is_empty() {
        return Err("path must not be empty".into());
    }
    if relative.contains('\\') {
        return Err("backslashes are not allowed in package paths".into());
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return Err("absolute paths are not allowed".into());
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                if value.to_str().is_none() {
                    return Err("path must be valid UTF-8".into());
                }
                normalized.push(value);
            }
            _ => return Err("path traversal or non-normal path components are not allowed".into()),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err("path must not be empty".into());
    }
    Ok(normalized)
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

/// Validate a local `braid-catalog.json` document strictly and return an itemized report.
pub fn validate_catalog_file(path: &Path) -> PluginValidationReport {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            return failure_report(
                "catalog_schema",
                format!("cannot inspect catalog {}: {error}", path.display()),
            );
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return failure_report(
            "catalog_schema",
            format!("catalog {} must be a regular file", path.display()),
        );
    }
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            return failure_report(
                "catalog_schema",
                format!("cannot read catalog {}: {error}", path.display()),
            );
        }
    };
    let strict = match parse_strict_catalog_str(&raw) {
        Ok(strict) => strict,
        Err(error) => return failure_report("catalog_schema", error.to_string()),
    };
    let checks = strict_catalog_checks(&strict);
    let valid = !checks.is_empty() && checks.iter().all(|check| check.passed);
    PluginValidationReport {
        valid,
        checks,
        ..PluginValidationReport::default()
    }
}

/// Validate a local directory or `.tar.gz`/`.tar` archive.
pub fn validate_plugin_path(path: &Path) -> PluginValidationReport {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            validate_plugin_directory(path)
        }
        Ok(meta) if meta.is_file() => {
            let temp = match tempfile::tempdir() {
                Ok(temp) => temp,
                Err(error) => return failure_report("package_root", error.to_string()),
            };
            if let Err(error) = extract_archive_to(path, temp.path()) {
                return failure_report("archive_extract", error.to_string());
            }
            let root = resolve_extracted_root(temp.path());
            validate_plugin_directory(&root)
        }
        Ok(_) => failure_report(
            "package_root",
            "plugin path must be a directory or a regular archive file".to_string(),
        ),
        Err(error) => failure_report("package_root", format!("cannot inspect package: {error}")),
    }
}

fn failure_report(code: &str, message: String) -> PluginValidationReport {
    PluginValidationReport {
        valid: false,
        checks: vec![PluginValidationCheck {
            code: code.into(),
            passed: false,
            message,
        }],
        ..PluginValidationReport::default()
    }
}

/// Find the package root inside an extracted archive.
pub fn resolve_extracted_root(extracted: &Path) -> PathBuf {
    if extracted.join("braid-plugin.json").is_file() {
        return extracted.to_path_buf();
    }
    if let Ok(entries) = fs::read_dir(extracted) {
        let names: Vec<_> = entries.filter_map(Result::ok).collect();
        if names.len() == 1 {
            let candidate = names[0].path();
            if candidate.is_dir() && candidate.join("braid-plugin.json").is_file() {
                return candidate;
            }
        }
    }
    extracted.to_path_buf()
}

/// Safely extract a plugin archive into `dest`, rejecting traversal, symlinks and size abuse.
pub fn extract_archive_to(archive_path: &Path, dest: &Path) -> PluginResult<()> {
    fs::create_dir_all(dest)?;
    let mut file = File::open(archive_path).map_err(|error| {
        PluginError::Archive(format!("cannot open {}: {error}", archive_path.display()))
    })?;
    let mut magic = [0u8; 2];
    let read = file.read(&mut magic).unwrap_or(0);
    let gzip = read == 2 && magic == [0x1f, 0x8b];
    drop(file);
    let file = File::open(archive_path)?;
    let reader: Box<dyn Read> = if gzip {
        Box::new(GzDecoder::new(BufReader::new(file)))
    } else {
        Box::new(BufReader::new(file))
    };
    let mut tar = tar::Archive::new(reader);
    let mut file_count: usize = 0;
    let mut total_bytes: u64 = 0;

    let entries = tar
        .entries()
        .map_err(|error| PluginError::Archive(format!("cannot iterate archive: {error}")))?;
    for entry in entries {
        let mut entry = entry
            .map_err(|error| PluginError::Archive(format!("corrupt archive entry: {error}")))?;
        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && !entry_type.is_dir() {
            return Err(PluginError::Archive(
                "archives may only contain regular files and directories".into(),
            ));
        }
        let entry_path = entry
            .path()
            .map_err(|error| PluginError::Archive(format!("invalid archive path: {error}")))?
            .into_owned();
        let relative = sanitize_archive_path(&entry_path)?;
        if entry_type.is_file() {
            file_count += 1;
            if file_count > MAX_PLUGIN_FILES {
                return Err(PluginError::Archive(format!(
                    "archive exceeds the maximum of {MAX_PLUGIN_FILES} files"
                )));
            }
            let size = entry.size();
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > MAX_PLUGIN_BYTES {
                return Err(PluginError::Archive(format!(
                    "archive exceeds the maximum of {MAX_PLUGIN_BYTES} uncompressed bytes"
                )));
            }
        }
        let target = dest.join(&relative);
        if entry_type.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            entry
                .unpack(&target)
                .map_err(|error| PluginError::Archive(format!("cannot extract file: {error}")))?;
        }
    }
    Ok(())
}

fn sanitize_archive_path(path: &Path) -> PluginResult<PathBuf> {
    if path.is_absolute() {
        return Err(PluginError::Archive(
            "archive contains an absolute path".into(),
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => normalized.push(value),
            Component::CurDir => {}
            _ => {
                return Err(PluginError::Archive(format!(
                    "archive contains a path traversal entry: {}",
                    path.display()
                )));
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(PluginError::Archive(
            "archive contains an empty path".into(),
        ));
    }
    Ok(normalized)
}

/// Read a validated plugin directory into the authoritative wire manifest.
pub fn load_validated_manifest(root: &Path) -> PluginResult<PluginManifest> {
    let strict = parse_strict_manifest_file(root)?;
    strict_manifest_to_protocol(&strict)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_package_readme_reads_regular_utf8_and_normalizes_newlines() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(read_package_readme(temp.path()), None);

        fs::write(temp.path().join("README.md"), "  # Title\r\n\r\nBody  \n").unwrap();
        assert_eq!(
            read_package_readme(temp.path()).as_deref(),
            Some("# Title\n\nBody")
        );

        fs::write(temp.path().join("README.md"), "   \n\t").unwrap();
        assert_eq!(read_package_readme(temp.path()), None);

        fs::write(temp.path().join("README.md"), [0xffu8, 0xfe]).unwrap();
        assert_eq!(read_package_readme(temp.path()), None);
    }

    #[test]
    fn read_package_readme_enforces_size_bound_and_regular_file() {
        let temp = tempfile::tempdir().unwrap();
        let exact = vec![b'a'; MAX_PACKAGE_README_BYTES];
        fs::write(temp.path().join("README.md"), &exact).unwrap();
        assert_eq!(
            read_package_readme(temp.path()).map(|text| text.len()),
            Some(MAX_PACKAGE_README_BYTES)
        );

        let oversized = vec![b'a'; MAX_PACKAGE_README_BYTES + 1];
        fs::write(temp.path().join("README.md"), &oversized).unwrap();
        assert_eq!(read_package_readme(temp.path()), None);

        fs::remove_file(temp.path().join("README.md")).unwrap();
        fs::create_dir(temp.path().join("README.md")).unwrap();
        assert_eq!(read_package_readme(temp.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn read_package_readme_ignores_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("pkg");
        fs::create_dir(&root).unwrap();
        let target = temp.path().join("outside.md");
        fs::write(&target, "# Outside\n").unwrap();
        std::os::unix::fs::symlink(&target, root.join("README.md")).unwrap();
        assert_eq!(read_package_readme(&root), None);
    }
}
