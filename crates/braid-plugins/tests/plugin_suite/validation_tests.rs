use crate::common;

use std::fs;
use std::path::Path;

use braid_plugins::{
    hash_plugin_tree, load_catalog_file, load_validated_manifest, parse_command_surface,
    parse_navigation_kind, validate_catalog_file, validate_plugin_directory, validate_plugin_path,
};
use braid_protocol::plugin::{
    PluginCatalogSourceKind, PluginCommandSurface, PluginExecutionProfile, PluginSettingControl,
    PluginSettingsScope, PluginSettingsSectionMode, PluginSkillContribution,
    PluginUiNavigationKind, PluginValidationReport,
};
use common::*;
use serde_json::{Value, json};

fn failed_codes(report: &PluginValidationReport) -> Vec<String> {
    report
        .checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| check.code.clone())
        .collect()
}

#[test]
fn synthetic_catalog_packages_validate_and_catalog_hashes_match() {
    let temp = tempfile::tempdir().unwrap();
    let repo = PluginRepo::new(&temp.path().join("repo"));
    let mut manifest = declarative_manifest("quick-prompts", "1.1.0");
    manifest["publisher"] = json!("braid");
    manifest["name"] = json!("Quick Prompts");
    repo.write_plugin(
        "plugins/quick-prompts",
        &manifest,
        &[("README.md", "# Quick Prompts\n")],
    );
    repo.commit("add quick prompts");
    let release = repo.release_entry(
        "plugins/quick-prompts",
        "declarative",
        &["settings:own"],
        Some("Release note"),
    );
    let hash = release["contentHash"].as_str().unwrap().to_owned();
    let mut entry = repo.catalog_entry(
        "braid.quick-prompts",
        "Quick Prompts",
        "Declarative plugin",
        &["productivity", "prompts"],
        true,
        "plugins/quick-prompts",
        vec![release],
    );
    entry["license"] = json!("MIT");
    entry["repository"] = json!("https://github.com/example/braid-plugins");
    let plugin_commit = repo.head();
    repo.write_catalog(vec![entry]);
    let catalog_path = repo.dir.join("braid-catalog.json");

    let catalog = load_catalog_file(&catalog_path).expect("catalog must parse strictly");
    assert_eq!(catalog.schema, "braid-catalog");
    assert_eq!(catalog.catalog_version, 1);
    assert_eq!(catalog.plugins.len(), 1);
    let entry = &catalog.plugins[0];
    assert!(entry.official);
    assert_eq!(entry.source.kind, PluginCatalogSourceKind::Git);
    assert_eq!(entry.source.url, repo.url);
    assert_eq!(entry.source.git_ref, "main");
    assert_eq!(entry.source.path, "plugins/quick-prompts");
    assert_eq!(entry.license.as_deref(), Some("MIT"));
    let release = &entry.releases[0];
    assert_eq!(release.version, "1.1.0");
    assert_eq!(release.content_hash, hash);
    assert_eq!(release.commit, plugin_commit);
    assert_eq!(release.minimum_braid, "0.1.0");
    assert_eq!(release.execution, PluginExecutionProfile::Declarative);
    assert_eq!(
        release.capabilities,
        vec![braid_protocol::plugin::PluginCapability::SettingsOwn]
    );

    let dir = repo.dir.join("plugins/quick-prompts");
    let report = validate_plugin_directory(&dir);
    assert!(report.valid, "{:?}", report.checks);
    assert_eq!(report.qualified_key.as_deref(), Some("braid.quick-prompts"));
    assert_eq!(report.version.as_deref(), Some("1.1.0"));
    assert_eq!(
        report.content_hash.as_deref(),
        Some(hash.as_str()),
        "deterministic tree hash must match catalog contentHash"
    );
    assert_eq!(
        hash_plugin_tree(&dir).unwrap(),
        hash,
        "package tree hash must be reproducible"
    );
    let catalog_report = validate_catalog_file(&catalog_path);
    assert!(catalog_report.valid, "{:?}", catalog_report.checks);
    for code in [
        "catalog_schema",
        "catalog_version",
        "catalog_identity",
        "catalog_entries",
        "catalog_sources",
        "catalog_releases",
        "catalog_metadata",
    ] {
        assert!(
            catalog_report.checks.iter().any(|check| check.code == code),
            "missing catalog check {code}: {:?}",
            catalog_report.checks
        );
    }
}

#[test]
fn rejects_missing_required_field_and_unknown_fields() {
    let temp = tempfile::tempdir().unwrap();

    let mut missing = declarative_manifest("missing-field", "1.0.0");
    missing.as_object_mut().unwrap().remove("version");
    write_plugin(&temp.path().join("missing"), &missing, &[]);
    let report = validate_plugin_directory(&temp.path().join("missing"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));

    let mut root_unknown = declarative_manifest("root-unknown", "1.0.0");
    root_unknown
        .as_object_mut()
        .unwrap()
        .insert("extra".into(), json!(true));
    write_plugin(&temp.path().join("root-unknown"), &root_unknown, &[]);
    let report = validate_plugin_directory(&temp.path().join("root-unknown"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));

    let mut nested_unknown = declarative_manifest("nested-unknown", "1.0.0");
    nested_unknown["contributes"]["mystery"] = json!("nope");
    write_plugin(&temp.path().join("nested-unknown"), &nested_unknown, &[]);
    let report = validate_plugin_directory(&temp.path().join("nested-unknown"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));

    let mut unknown_execution = declarative_manifest("unknown-exec", "1.0.0");
    unknown_execution["execution"] = json!("wasm");
    write_plugin(&temp.path().join("unknown-exec"), &unknown_execution, &[]);
    let report = validate_plugin_directory(&temp.path().join("unknown-exec"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"execution_profile".to_string()));

    let mut unknown_capability = declarative_manifest("unknown-cap", "1.0.0");
    unknown_capability["capabilities"] = json!(["clipboard:write"]);
    write_plugin(&temp.path().join("unknown-cap"), &unknown_capability, &[]);
    let report = validate_plugin_directory(&temp.path().join("unknown-cap"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"capabilities".to_string()));
}

#[test]
fn rejects_bad_identity_schema_version_and_engine() {
    let temp = tempfile::tempdir().unwrap();

    let mut bad_schema = declarative_manifest("bad-schema", "1.0.0");
    bad_schema["schema"] = json!("braid-plugin-draft");
    write_plugin(&temp.path().join("bad-schema"), &bad_schema, &[]);
    let report = validate_plugin_directory(&temp.path().join("bad-schema"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"schema".to_string()));

    let mut bad_identity = declarative_manifest("Bad_ID", "1.0.0");
    bad_identity["publisher"] = json!("A");
    write_plugin(&temp.path().join("bad-identity"), &bad_identity, &[]);
    let report = validate_plugin_directory(&temp.path().join("bad-identity"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"identity".to_string()));

    let bad_version = declarative_manifest("bad-version", "1.0");
    write_plugin(&temp.path().join("bad-version"), &bad_version, &[]);
    let report = validate_plugin_directory(&temp.path().join("bad-version"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"version_semver".to_string()));

    let mut bad_range = declarative_manifest("bad-range", "1.0.0");
    bad_range["engines"]["braid"] = json!("^1.0.0");
    write_plugin(&temp.path().join("bad-range"), &bad_range, &[]);
    let report = validate_plugin_directory(&temp.path().join("bad-range"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"engine_range".to_string()));

    let mut low_engine = declarative_manifest("low-engine", "1.0.0");
    low_engine["engines"]["braid"] = json!(">=99.0.0");
    write_plugin(&temp.path().join("low-engine"), &low_engine, &[]);
    let report = validate_plugin_directory(&temp.path().join("low-engine"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"engine_host".to_string()));

    let _ = bad_version;
    let _ = bad_schema;
    let _ = bad_identity;
}

#[test]
fn rejects_execution_escalation_and_unsafe_entries() {
    let temp = tempfile::tempdir().unwrap();

    // data forbids main, panels and privileged capabilities.
    let mut data_main = base_manifest("data-main", "acme", "Data Main", "1.0.0", "data");
    data_main["main"] = json!("bin/run.mjs");
    write_plugin(
        &temp.path().join("data-main"),
        &data_main,
        &[("bin/run.mjs", "// noop\n")],
    );
    let report = validate_plugin_directory(&temp.path().join("data-main"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"main_entry".to_string()));

    let mut data_panel = base_manifest("data-panel", "acme", "Data Panel", "1.0.0", "data");
    data_panel["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "ui/p.json"
    }]);
    write_plugin(
        &temp.path().join("data-panel"),
        &data_panel,
        &[("ui/p.json", "{\"kind\":\"text\"}")],
    );
    let report = validate_plugin_directory(&temp.path().join("data-panel"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"execution_guards".to_string()));

    let mut data_priv = base_manifest("data-priv", "acme", "Data Priv", "1.0.0", "data");
    data_priv["capabilities"] = json!(["agent:spawn"]);
    write_plugin(&temp.path().join("data-priv"), &data_priv, &[]);
    let report = validate_plugin_directory(&temp.path().join("data-priv"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"execution_guards".to_string()));

    // declarative forbids main and panels.
    let mut decl_main = declarative_manifest("decl-main", "1.0.0");
    decl_main["main"] = json!("bin/run.js");
    write_plugin(
        &temp.path().join("decl-main"),
        &decl_main,
        &[("bin/run.js", "// noop\n")],
    );
    let report = validate_plugin_directory(&temp.path().join("decl-main"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"main_entry".to_string()));

    let mut decl_panel = declarative_manifest("decl-panel", "1.0.0");
    decl_panel["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "ui/p.json"
    }]);
    write_plugin(
        &temp.path().join("decl-panel"),
        &decl_panel,
        &[("ui/p.json", "{\"kind\":\"text\"}")],
    );
    let report = validate_plugin_directory(&temp.path().join("decl-panel"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"execution_guards".to_string()));

    // sandboxed-ui forbids main and sidecar-only privileged capabilities.
    let mut ui_main = base_manifest("ui-main", "acme", "UI Main", "1.0.0", "sandboxed-ui");
    ui_main["main"] = json!("bin/run.mjs");
    write_plugin(
        &temp.path().join("ui-main"),
        &ui_main,
        &[("bin/run.mjs", "// noop\n")],
    );
    let report = validate_plugin_directory(&temp.path().join("ui-main"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"main_entry".to_string()));

    for capability in [
        "agent:spawn",
        "agent:orchestrate",
        "worktree:manage",
        "thread:wakeup",
    ] {
        let mut ui_priv = base_manifest("ui-priv", "acme", "UI Priv", "1.0.0", "sandboxed-ui");
        ui_priv["capabilities"] = json!([capability]);
        let dir = temp
            .path()
            .join(format!("ui-priv-{}", capability.replace(':', "-")));
        write_plugin(&dir, &ui_priv, &[]);
        let report = validate_plugin_directory(&dir);
        assert!(!report.valid, "sandboxed-ui must reject {capability}");
        assert!(failed_codes(&report).contains(&"execution_guards".to_string()));
    }

    // sidecar requires a main entrypoint that exists inside the package.
    let mut sidecar_missing =
        base_manifest("sidecar-missing", "acme", "Sidecar", "1.0.0", "sidecar");
    sidecar_missing["capabilities"] = json!(["agent:spawn"]);
    write_plugin(&temp.path().join("sidecar-missing"), &sidecar_missing, &[]);
    let report = validate_plugin_directory(&temp.path().join("sidecar-missing"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"main_entry".to_string()));

    let mut sidecar_traversal =
        base_manifest("sidecar-traversal", "acme", "Sidecar", "1.0.0", "sidecar");
    sidecar_traversal["main"] = json!("../escape.mjs");
    write_plugin(
        &temp.path().join("sidecar-traversal"),
        &sidecar_traversal,
        &[],
    );
    let report = validate_plugin_directory(&temp.path().join("sidecar-traversal"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"main_entry".to_string()));

    let mut sidecar_ok = base_manifest("sidecar-ok", "acme", "Sidecar", "1.0.0", "sidecar");
    sidecar_ok["main"] = json!("bin/run.mjs");
    sidecar_ok["capabilities"] = json!(["agent:spawn"]);
    write_plugin(
        &temp.path().join("sidecar-ok"),
        &sidecar_ok,
        &[("bin/run.mjs", "// noop\n")],
    );
    let report = validate_plugin_directory(&temp.path().join("sidecar-ok"));
    assert!(report.valid, "{:?}", report.checks);

    // Panel entry and icon must exist inside the package without traversal.
    let mut missing_entry = base_manifest("missing-entry", "acme", "UI", "1.0.0", "sandboxed-ui");
    missing_entry["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "ui/missing.json"
    }]);
    write_plugin(&temp.path().join("missing-entry"), &missing_entry, &[]);
    let report = validate_plugin_directory(&temp.path().join("missing-entry"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"panel_entries".to_string()));

    let mut traversal_entry =
        base_manifest("traversal-entry", "acme", "UI", "1.0.0", "sandboxed-ui");
    traversal_entry["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "../outside.json"
    }]);
    write_plugin(&temp.path().join("traversal-entry"), &traversal_entry, &[]);
    let report = validate_plugin_directory(&temp.path().join("traversal-entry"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"panel_entries".to_string()));

    let mut missing_icon = base_manifest("missing-icon", "acme", "UI", "1.0.0", "sandboxed-ui");
    missing_icon["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "ui/p.json", "icon": "assets/missing.png"
    }]);
    write_plugin(
        &temp.path().join("missing-icon"),
        &missing_icon,
        &[("ui/p.json", "{\"kind\":\"text\"}")],
    );
    let report = validate_plugin_directory(&temp.path().join("missing-icon"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"panel_entries".to_string()));

    let mut absolute_entry = base_manifest("absolute-entry", "acme", "UI", "1.0.0", "sandboxed-ui");
    absolute_entry["contributes"]["panels"] = json!([{
        "id": "p", "title": "P", "ui": "components", "entry": "/etc/passwd"
    }]);
    write_plugin(&temp.path().join("absolute-entry"), &absolute_entry, &[]);
    let report = validate_plugin_directory(&temp.path().join("absolute-entry"));
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"panel_entries".to_string()));
}

#[cfg(unix)]
#[test]
fn rejects_symlinks_in_packages_and_roots() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("symlinked");
    let manifest = declarative_manifest("symlinked", "1.0.0");
    write_plugin(&dir, &manifest, &[("README.md", "hello")]);
    std::os::unix::fs::symlink(dir.join("README.md"), dir.join("link.md")).unwrap();
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    let codes = failed_codes(&report);
    assert!(codes.contains(&"tree_safety_hash".to_string()), "{codes:?}");

    let root_link = temp.path().join("root-link");
    std::os::unix::fs::symlink(&dir, &root_link).unwrap();
    let report = validate_plugin_directory(&root_link);
    assert!(!report.valid);
    assert_eq!(report.checks[0].code, "package_root");
}

#[test]
fn rejects_file_count_and_size_limits() {
    let temp = tempfile::tempdir().unwrap();
    let many = temp.path().join("many-files");
    let manifest = base_manifest("many-files", "acme", "Many", "1.0.0", "data");
    write_plugin(&many, &manifest, &[]);
    for index in 0..2000 {
        fs::write(many.join(format!("file-{index}.txt")), b"").unwrap();
    }
    let report = validate_plugin_directory(&many);
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"tree_safety_hash".to_string()));
    assert!(
        report
            .checks
            .iter()
            .any(|check| check.code == "tree_safety_hash" && check.message.contains("2000")),
        "{:?}",
        report.checks
    );

    let huge = temp.path().join("huge-file");
    let manifest = base_manifest("huge-file", "acme", "Huge", "1.0.0", "data");
    write_plugin(&huge, &manifest, &[]);
    let file = fs::File::create(huge.join("payload.bin")).unwrap();
    file.set_len(braid_plugins::hash::MAX_PLUGIN_BYTES + 1)
        .unwrap();
    drop(file);
    let report = validate_plugin_directory(&huge);
    assert!(!report.valid);
    assert!(
        report
            .checks
            .iter()
            .any(|check| check.code == "tree_safety_hash" && check.message.contains("uncompressed"))
    );
}

#[test]
fn archive_validation_accepts_root_and_single_directory_layouts() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    write_declarative_plugin(&source, "archived", "1.0.0");

    let flat = temp.path().join("flat.tar.gz");
    archive_directory(&source, None, &flat);
    let report = validate_plugin_path(&flat);
    assert!(report.valid, "{:?}", report.checks);
    assert_eq!(report.qualified_key.as_deref(), Some("acme.archived"));

    let nested = temp.path().join("nested.tar.gz");
    archive_directory(&source, Some("acme.archived"), &nested);
    let report = validate_plugin_path(&nested);
    assert!(report.valid, "{:?}", report.checks);

    // An archive containing a symlink entry must be rejected before extraction.
    let symlink_archive = temp.path().join("symlink.tar.gz");
    {
        let file = fs::File::create(&symlink_archive).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_cksum();
        builder
            .append_data(&mut header, "link", std::io::empty())
            .unwrap();
        builder.finish().unwrap();
        let encoder = builder.into_inner().unwrap();
        encoder.finish().unwrap();
    }
    let report = validate_plugin_path(&symlink_archive);
    assert!(!report.valid);
    assert!(
        report
            .checks
            .iter()
            .any(|check| check.code == "archive_extract")
    );
}

#[test]
fn missing_path_reports_invalid_without_panicking() {
    let report = validate_plugin_path(Path::new("/definitely/not/a/plugin/path"));
    assert!(!report.valid);
    assert_eq!(report.checks[0].code, "package_root");
}

fn section_base_manifest(id: &str) -> Value {
    let mut manifest = base_manifest(id, "acme", "Sections", "1.0.0", "sandboxed-ui");
    manifest["contributes"]["panels"] = json!([{
        "id": "board",
        "title": "Board",
        "ui": "components",
        "entry": "ui/panel.json"
    }]);
    manifest["contributes"]["settings"] = json!([
        {
            "key": "alpha",
            "title": "Alpha",
            "type": "string",
            "default": "a",
            "enum": ["a", "b"],
            "control": "select",
            "placeholder": "choose",
            "group": "General"
        },
        {
            "key": "beta",
            "title": "Beta",
            "type": "integer",
            "default": 1,
            "min": 0,
            "max": 10,
            "step": 1
        }
    ]);
    manifest
}

fn report_for_sections(temp: &Path, name: &str, sections: Value) -> PluginValidationReport {
    let mut manifest = section_base_manifest(name);
    manifest["contributes"]["settingsSections"] = sections;
    let dir = temp.join(name);
    write_plugin(&dir, &manifest, &[("ui/panel.json", "{\"kind\":\"text\"}")]);
    validate_plugin_directory(&dir)
}

#[test]
fn settings_sections_accept_camel_and_snake_case_and_apply_defaults() {
    let temp = tempfile::tempdir().unwrap();

    let mut camel = section_base_manifest("sections-camel");
    camel["contributes"]["settingsSections"] = json!([
        {
            "id": "custom-section",
            "title": "Custom",
            "description": "Custom settings",
            "icon": "sparkles",
            "order": 100,
            "parentId": null,
            "mode": "hybrid",
            "panelId": "board",
            "settingKeys": ["alpha"],
            "scopes": ["global", "project", "thread"],
            "keywords": ["custom", "settings"]
        },
        {
            "id": "child-section",
            "title": "Child",
            "parentId": "custom-section",
            "mode": "form",
            "settingKeys": ["beta"]
        },
        {
            "id": "default-section",
            "title": "Defaults",
            "mode": "form"
        },
        {
            "id": "panel-section",
            "title": "Panel",
            "mode": "panel",
            "panelId": "board"
        }
    ]);
    let camel_dir = temp.path().join("sections-camel");
    write_plugin(
        &camel_dir,
        &camel,
        &[("ui/panel.json", "{\"kind\":\"text\"}")],
    );
    let report = validate_plugin_directory(&camel_dir);
    assert!(report.valid, "{:?}", report.checks);
    let manifest = load_validated_manifest(&camel_dir).expect("manifest must convert");
    assert_eq!(manifest.contributes.settings_sections.len(), 4);
    let custom = &manifest.contributes.settings_sections[0];
    assert_eq!(custom.id, "custom-section");
    assert_eq!(custom.order, 100);
    assert_eq!(custom.mode, PluginSettingsSectionMode::Hybrid);
    assert_eq!(custom.panel_id.as_deref(), Some("board"));
    assert_eq!(custom.setting_keys, vec!["alpha".to_string()]);
    assert_eq!(
        custom.scopes,
        vec![
            PluginSettingsScope::Global,
            PluginSettingsScope::Project,
            PluginSettingsScope::Thread
        ]
    );
    assert_eq!(
        custom.keywords,
        vec!["custom".to_string(), "settings".to_string()]
    );
    let child = &manifest.contributes.settings_sections[1];
    assert_eq!(child.parent_id.as_deref(), Some("custom-section"));
    let defaults = &manifest.contributes.settings_sections[2];
    assert_eq!(defaults.order, 500);
    assert_eq!(defaults.scopes, vec![PluginSettingsScope::Global]);
    assert_eq!(defaults.description, None);
    assert_eq!(defaults.icon, None);
    assert!(defaults.setting_keys.is_empty());
    assert!(defaults.keywords.is_empty());
    let alpha = &manifest.contributes.settings[0];
    assert_eq!(alpha.control, Some(PluginSettingControl::Select));
    assert_eq!(alpha.placeholder.as_deref(), Some("choose"));
    assert_eq!(alpha.group.as_deref(), Some("General"));
    assert!(!alpha.secret);
    let beta = &manifest.contributes.settings[1];
    assert_eq!(beta.min, Some(0.0));
    assert_eq!(beta.max, Some(10.0));
    assert_eq!(beta.step, Some(1.0));

    let mut snake = section_base_manifest("sections-snake");
    snake["contributes"]["settings"] = json!([
        {
            "key": "alpha",
            "title": "Alpha",
            "type": "string",
            "default": "a",
            "secret": false
        },
        {
            "key": "secret_token",
            "title": "Secret",
            "type": "string",
            "secret": true,
            "depends_on": { "key": "alpha", "equals": "a" }
        }
    ]);
    snake["contributes"]["settings_sections"] = json!([
        {
            "id": "snake-section",
            "title": "Snake",
            "parent_id": null,
            "mode": "form",
            "setting_keys": ["alpha", "secret_token"],
            "scopes": ["project"],
            "keywords": ["snake"]
        }
    ]);
    let snake_dir = temp.path().join("sections-snake");
    write_plugin(
        &snake_dir,
        &snake,
        &[("ui/panel.json", "{\"kind\":\"text\"}")],
    );
    let report = validate_plugin_directory(&snake_dir);
    assert!(report.valid, "{:?}", report.checks);
    let manifest = load_validated_manifest(&snake_dir).expect("manifest must convert");
    let secret = &manifest.contributes.settings[1];
    assert!(secret.secret);
    assert_eq!(
        secret
            .depends_on
            .as_ref()
            .map(|dependency| dependency.key.as_str()),
        Some("alpha")
    );
    assert_eq!(
        secret
            .depends_on
            .as_ref()
            .map(|dependency| dependency.equals.clone()),
        Some(json!("a"))
    );
    let section = &manifest.contributes.settings_sections[0];
    assert_eq!(section.order, 500);
    assert_eq!(section.scopes, vec![PluginSettingsScope::Project]);
}

#[test]
fn rejects_unknown_fields_in_settings_sections_and_dependencies() {
    let temp = tempfile::tempdir().unwrap();

    let mut unknown_section = section_base_manifest("unknown-section");
    unknown_section["contributes"]["settingsSections"] = json!([{
        "id": "custom",
        "title": "Custom",
        "mode": "form",
        "mystery": true
    }]);
    let dir = temp.path().join("unknown-section");
    write_plugin(&dir, &unknown_section, &[("ui/panel.json", "{}")]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));

    let mut unknown_dependency = section_base_manifest("unknown-dependency");
    unknown_dependency["contributes"]["settings"][1]["dependsOn"] = json!({
        "key": "alpha",
        "equals": "a",
        "extra": 1
    });
    let dir = temp.path().join("unknown-dependency");
    write_plugin(&dir, &unknown_dependency, &[("ui/panel.json", "{}")]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));
}

#[test]
fn rejects_invalid_settings_sections() {
    let temp = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, Value)> = vec![
        (
            "bad-id",
            json!([{ "id": "Bad_ID", "title": "Bad", "mode": "form" }]),
        ),
        (
            "duplicate-id",
            json!([
                { "id": "same-id", "title": "One", "mode": "form" },
                { "id": "same-id", "title": "Two", "mode": "form" }
            ]),
        ),
        (
            "empty-title",
            json!([{ "id": "no-title", "title": "   ", "mode": "form" }]),
        ),
        (
            "long-title",
            json!([{ "id": "long-title", "title": "x".repeat(49), "mode": "form" }]),
        ),
        (
            "long-description",
            json!([{
                "id": "long-desc",
                "title": "Long",
                "description": "x".repeat(201),
                "mode": "form"
            }]),
        ),
        (
            "icon-url",
            json!([{
                "id": "bad-icon",
                "title": "Icon",
                "icon": "https://evil.example/icon.svg",
                "mode": "form"
            }]),
        ),
        (
            "icon-unknown",
            json!([{
                "id": "bad-icon-name",
                "title": "Icon",
                "icon": "rocket",
                "mode": "form"
            }]),
        ),
        (
            "order-high",
            json!([{ "id": "order", "title": "Order", "order": 1001, "mode": "form" }]),
        ),
        (
            "parent-missing",
            json!([{
                "id": "orphan",
                "title": "Orphan",
                "parentId": "missing-parent",
                "mode": "form"
            }]),
        ),
        (
            "parent-self",
            json!([{ "id": "self-parent", "title": "Self", "parentId": "self-parent", "mode": "form" }]),
        ),
        (
            "three-levels",
            json!([
                { "id": "top-level", "title": "Top", "mode": "form" },
                { "id": "mid-level", "title": "Mid", "parentId": "top-level", "mode": "form" },
                { "id": "deep-level", "title": "Deep", "parentId": "mid-level", "mode": "form" }
            ]),
        ),
        (
            "parent-cycle",
            json!([
                { "id": "cycle-a", "title": "A", "parentId": "cycle-b", "mode": "form" },
                { "id": "cycle-b", "title": "B", "parentId": "cycle-a", "mode": "form" }
            ]),
        ),
        (
            "unknown-mode",
            json!([{ "id": "dialog-mode", "title": "Mode", "mode": "dialog" }]),
        ),
        (
            "panel-missing-panel-id",
            json!([{ "id": "panel-no-id", "title": "Panel", "mode": "panel" }]),
        ),
        (
            "panel-missing-panel",
            json!([{
                "id": "panel-missing",
                "title": "Panel",
                "mode": "panel",
                "panelId": "does-not-exist"
            }]),
        ),
        (
            "panel-html",
            json!([{
                "id": "panel-html",
                "title": "Panel",
                "mode": "panel",
                "panelId": "html-panel"
            }]),
        ),
        (
            "form-with-panel-id",
            json!([{
                "id": "form-panel",
                "title": "Form",
                "mode": "form",
                "panelId": "board"
            }]),
        ),
        (
            "panel-with-setting-keys",
            json!([{
                "id": "panel-keys",
                "title": "Panel",
                "mode": "panel",
                "panelId": "board",
                "settingKeys": ["alpha"]
            }]),
        ),
        (
            "hybrid-without-panel-id",
            json!([{ "id": "hybrid-no-panel", "title": "Hybrid", "mode": "hybrid" }]),
        ),
        (
            "unknown-setting-key",
            json!([{
                "id": "unknown-key",
                "title": "Keys",
                "mode": "form",
                "settingKeys": ["missing_setting"]
            }]),
        ),
        (
            "empty-setting-key",
            json!([{
                "id": "empty-key",
                "title": "Keys",
                "mode": "form",
                "settingKeys": ["  "]
            }]),
        ),
        (
            "unknown-scope",
            json!([{
                "id": "bad-scope",
                "title": "Scope",
                "mode": "form",
                "scopes": ["workspace"]
            }]),
        ),
        (
            "duplicate-scope",
            json!([{
                "id": "dup-scope",
                "title": "Scope",
                "mode": "form",
                "scopes": ["global", "global"]
            }]),
        ),
        (
            "too-many-keywords",
            json!([{
                "id": "many-keywords",
                "title": "Keywords",
                "mode": "form",
                "keywords": (0..17).map(|index| format!("kw-{index}")).collect::<Vec<_>>()
            }]),
        ),
        (
            "long-keyword",
            json!([{
                "id": "long-keyword",
                "title": "Keywords",
                "mode": "form",
                "keywords": ["x".repeat(33)]
            }]),
        ),
        (
            "empty-keyword",
            json!([{
                "id": "empty-keyword",
                "title": "Keywords",
                "mode": "form",
                "keywords": [""]
            }]),
        ),
    ];

    for (name, sections) in cases {
        let report = report_for_sections(temp.path(), name, sections);
        assert!(!report.valid, "case {name} must be rejected");
        let codes = failed_codes(&report);
        assert!(
            codes.contains(&"settings_sections".to_string()),
            "case {name} must fail settings_sections, got {codes:?}: {:?}",
            report.checks
        );
    }

    // A panel mode referencing an html panel fails both panel_entries and settings_sections.
    let mut html_manifest = section_base_manifest("panel-html-check");
    html_manifest["contributes"]["panels"] = json!([{
        "id": "html-panel",
        "title": "HTML",
        "ui": "html",
        "entry": "ui/panel.json"
    }]);
    html_manifest["contributes"]["settingsSections"] = json!([{
        "id": "panel-html-target",
        "title": "Panel",
        "mode": "panel",
        "panelId": "html-panel"
    }]);
    let dir = temp.path().join("panel-html-check");
    write_plugin(&dir, &html_manifest, &[("ui/panel.json", "{}")]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    let codes = failed_codes(&report);
    assert!(codes.contains(&"panel_entries".to_string()), "{codes:?}");
    assert!(
        codes.contains(&"settings_sections".to_string()),
        "{codes:?}"
    );
    let panel_check = report
        .checks
        .iter()
        .find(|check| check.code == "panel_entries")
        .unwrap();
    assert!(
        panel_check.message.contains("html") && panel_check.message.contains("components"),
        "{}",
        panel_check.message
    );
}

#[test]
fn rejects_html_panel_ui() {
    let temp = tempfile::tempdir().unwrap();
    let mut manifest = base_manifest("html-panel", "acme", "HTML", "1.0.0", "sandboxed-ui");
    manifest["contributes"]["panels"] = json!([{
        "id": "p",
        "title": "P",
        "ui": "html",
        "entry": "ui/p.json"
    }]);
    let dir = temp.path().join("html-panel");
    write_plugin(&dir, &manifest, &[("ui/p.json", "{\"kind\":\"text\"}")]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"panel_entries".to_string()));
    let message = &report
        .checks
        .iter()
        .find(|check| check.code == "panel_entries")
        .unwrap()
        .message;
    assert!(message.contains("`html` is not supported"), "{message}");
}

#[test]
fn rejects_invalid_setting_enhancements() {
    let temp = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, Value, Value)> = vec![
        (
            "enum-on-integer",
            json!([{
                "key": "count",
                "title": "Count",
                "type": "integer",
                "enum": ["1", "2"]
            }]),
            json!([]),
        ),
        (
            "enum-empty-entry",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "enum": ["a", ""],
                "default": "a"
            }]),
            json!([]),
        ),
        (
            "default-outside-enum",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "enum": ["a", "b"],
                "default": "c"
            }]),
            json!([]),
        ),
        (
            "unknown-control",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "control": "color"
            }]),
            json!([]),
        ),
        (
            "long-placeholder",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "placeholder": "x".repeat(121)
            }]),
            json!([]),
        ),
        (
            "min-greater-than-max",
            json!([{
                "key": "count",
                "title": "Count",
                "type": "number",
                "min": 5,
                "max": 1
            }]),
            json!([]),
        ),
        (
            "step-zero",
            json!([{
                "key": "count",
                "title": "Count",
                "type": "number",
                "step": 0
            }]),
            json!([]),
        ),
        (
            "step-negative",
            json!([{
                "key": "count",
                "title": "Count",
                "type": "number",
                "step": -1
            }]),
            json!([]),
        ),
        (
            "depends-on-missing",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "dependsOn": { "key": "missing", "equals": true }
            }]),
            json!([]),
        ),
        (
            "depends-on-self",
            json!([{
                "key": "mode",
                "title": "Mode",
                "type": "string",
                "dependsOn": { "key": "mode", "equals": true }
            }]),
            json!([]),
        ),
        (
            "depends-on-cycle",
            json!([
                {
                    "key": "first",
                    "title": "First",
                    "type": "string",
                    "dependsOn": { "key": "second", "equals": true }
                },
                {
                    "key": "second",
                    "title": "Second",
                    "type": "string",
                    "dependsOn": { "key": "first", "equals": true }
                }
            ]),
            json!([]),
        ),
    ];

    for (name, settings, sections) in cases {
        let mut manifest = base_manifest(name, "acme", "Settings", "1.0.0", "declarative");
        manifest["contributes"]["settings"] = settings;
        if sections.as_array().is_some_and(|items| !items.is_empty()) {
            manifest["contributes"]["settingsSections"] = sections;
        }
        let dir = temp.path().join(name);
        write_plugin(&dir, &manifest, &[]);
        let report = validate_plugin_directory(&dir);
        assert!(!report.valid, "case {name} must be rejected");
        let codes = failed_codes(&report);
        assert!(
            codes.contains(&"settings".to_string()),
            "case {name} must fail settings, got {codes:?}: {:?}",
            report.checks
        );
    }
}

fn command_manifest(id: &str) -> Value {
    let mut manifest = base_manifest(id, "acme", "Commands", "1.0.0", "sandboxed-ui");
    manifest["contributes"]["panels"] = json!([{
        "id": "commands-panel",
        "title": "Commands",
        "ui": "components",
        "entry": "ui/panel.json"
    }]);
    manifest["contributes"]["settingsSections"] = json!([{
        "id": "commands-section",
        "title": "Commands",
        "mode": "form"
    }]);
    manifest
}

#[test]
fn parses_command_surfaces_and_navigation_kinds() {
    assert_eq!(
        parse_command_surface("palette").unwrap(),
        PluginCommandSurface::Palette
    );
    assert_eq!(
        parse_command_surface("thread_actions").unwrap(),
        PluginCommandSurface::ThreadActions
    );
    assert_eq!(
        parse_command_surface("session_context").unwrap(),
        PluginCommandSurface::SessionContext
    );
    assert_eq!(
        parse_command_surface("dock").unwrap_err().category(),
        "validation"
    );
    assert_eq!(
        parse_navigation_kind("open_settings_section").unwrap(),
        PluginUiNavigationKind::OpenSettingsSection
    );
    assert_eq!(
        parse_navigation_kind("open_panel").unwrap(),
        PluginUiNavigationKind::OpenPanel
    );
    assert_eq!(
        parse_navigation_kind("execute_script")
            .unwrap_err()
            .category(),
        "validation"
    );
}

#[test]
fn validates_declarative_command_contributions() {
    let temp = tempfile::tempdir().unwrap();
    let mut manifest = command_manifest("cmd-valid");
    manifest["contributes"]["commands"] = json!([
        {
            "id": "cmd.open-section",
            "title": "Open section",
            "description": "Open the section",
            "icon": "sparkles",
            "surfaces": ["palette", "thread_actions", "session_context"],
            "action": {
                "kind": "open_settings_section",
                "sectionId": "commands-section",
                "scope": "thread"
            }
        },
        {
            "id": "cmd.open-panel",
            "title": "Open panel",
            "surfaces": ["palette"],
            "action": {
                "kind": "open_panel",
                "panel_id": "commands-panel"
            }
        }
    ]);
    let dir = temp.path().join("cmd-valid");
    write_plugin(&dir, &manifest, &[("ui/panel.json", "{\"kind\":\"text\"}")]);
    let report = validate_plugin_directory(&dir);
    assert!(report.valid, "{:?}", report.checks);
    let converted = load_validated_manifest(&dir).expect("manifest must convert");
    let commands = &converted.contributes.commands;
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0].id, "cmd.open-section");
    assert_eq!(commands[0].description.as_deref(), Some("Open the section"));
    assert_eq!(commands[0].icon.as_deref(), Some("sparkles"));
    assert_eq!(
        commands[0].surfaces,
        vec![
            PluginCommandSurface::Palette,
            PluginCommandSurface::ThreadActions,
            PluginCommandSurface::SessionContext
        ]
    );
    let section_action = commands[0].action.as_ref().expect("section action");
    assert_eq!(
        section_action.kind,
        PluginUiNavigationKind::OpenSettingsSection
    );
    assert_eq!(
        section_action.section_id.as_deref(),
        Some("commands-section")
    );
    assert_eq!(section_action.panel_id, None);
    assert_eq!(section_action.scope.as_deref(), Some("thread"));

    let panel_action = commands[1].action.as_ref().expect("panel action");
    assert_eq!(panel_action.kind, PluginUiNavigationKind::OpenPanel);
    assert_eq!(panel_action.panel_id.as_deref(), Some("commands-panel"));
    assert_eq!(panel_action.section_id, None);
    assert_eq!(panel_action.scope, None);
    assert_eq!(commands[1].surfaces, vec![PluginCommandSurface::Palette]);
}

#[test]
fn rejects_invalid_command_contributions() {
    let temp = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, Value)> = vec![
        (
            "command-icon-unknown",
            json!({ "id": "cmd.one", "title": "One", "icon": "rocket" }),
        ),
        (
            "command-icon-url",
            json!({ "id": "cmd.one", "title": "One", "icon": "https://evil.example/icon.svg" }),
        ),
        (
            "command-surface-invalid",
            json!({ "id": "cmd.one", "title": "One", "surfaces": ["dock"] }),
        ),
        (
            "command-surface-duplicate",
            json!({ "id": "cmd.one", "title": "One", "surfaces": ["palette", "palette"] }),
        ),
        (
            "command-action-unknown-kind",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": { "kind": "execute_script" }
            }),
        ),
        (
            "command-action-section-missing-id",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": { "kind": "open_settings_section" }
            }),
        ),
        (
            "command-action-section-undeclared",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": { "kind": "open_settings_section", "sectionId": "missing-section" }
            }),
        ),
        (
            "command-action-section-with-panel",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": {
                    "kind": "open_settings_section",
                    "sectionId": "commands-section",
                    "panelId": "commands-panel"
                }
            }),
        ),
        (
            "command-action-section-bad-scope",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": {
                    "kind": "open_settings_section",
                    "sectionId": "commands-section",
                    "scope": "workspace"
                }
            }),
        ),
        (
            "command-action-panel-missing-id",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": { "kind": "open_panel" }
            }),
        ),
        (
            "command-action-panel-undeclared",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": { "kind": "open_panel", "panelId": "missing-panel" }
            }),
        ),
        (
            "command-action-panel-with-section",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": {
                    "kind": "open_panel",
                    "panelId": "commands-panel",
                    "sectionId": "commands-section"
                }
            }),
        ),
        (
            "command-action-panel-bad-scope",
            json!({
                "id": "cmd.one",
                "title": "One",
                "action": {
                    "kind": "open_panel",
                    "panelId": "commands-panel",
                    "scope": "bogus"
                }
            }),
        ),
    ];
    for (name, command) in cases {
        let mut manifest = command_manifest(name);
        manifest["contributes"]["commands"] = json!([command]);
        let dir = temp.path().join(name);
        write_plugin(&dir, &manifest, &[("ui/panel.json", "{\"kind\":\"text\"}")]);
        let report = validate_plugin_directory(&dir);
        assert!(!report.valid, "case {name} must be rejected");
        let codes = failed_codes(&report);
        assert!(
            codes.contains(&"contributions".to_string()),
            "case {name} must fail contributions, got {codes:?}: {:?}",
            report.checks
        );
    }

    // Unknown fields inside a command action are rejected by strict parsing.
    let mut unknown_action = command_manifest("command-action-unknown-field");
    unknown_action["contributes"]["commands"] = json!([{
        "id": "cmd.one",
        "title": "One",
        "action": { "kind": "open_panel", "panelId": "commands-panel", "mystery": true }
    }]);
    let dir = temp.path().join("command-action-unknown-field");
    write_plugin(&dir, &unknown_action, &[("ui/panel.json", "{}")]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    assert!(
        failed_codes(&report).contains(&"manifest_strict".to_string()),
        "{:?}",
        report.checks
    );
}

#[test]
fn skills_default_empty_and_round_trip_in_every_profile() {
    let temp = tempfile::tempdir().unwrap();

    // Manifests written before skills existed still parse and default to an empty list.
    let legacy_dir = temp.path().join("legacy-no-skills");
    write_declarative_plugin(&legacy_dir, "legacy", "1.0.0");
    let report = validate_plugin_directory(&legacy_dir);
    assert!(report.valid, "{:?}", report.checks);
    let legacy = load_validated_manifest(&legacy_dir).expect("legacy manifest converts");
    assert!(legacy.contributes.skills.is_empty());

    for (name, execution, files) in [
        ("skills-data", "data", Vec::new()),
        ("skills-declarative", "declarative", Vec::new()),
        ("skills-sandboxed", "sandboxed-ui", Vec::new()),
        (
            "skills-sidecar",
            "sidecar",
            vec![("bin/run.mjs", "// noop\n")],
        ),
    ] {
        let mut manifest = base_manifest(name, "acme", "Skills", "1.0.0", execution);
        manifest["contributes"]["skills"] = json!([
            {
                "name": "/orchestrate-task",
                "description": "Break a complex request into parallel subtasks."
            },
            {
                "name": "/review-gate",
                "description": "Require an independent Reviewer pass."
            }
        ]);
        if execution == "sidecar" {
            manifest["main"] = json!("bin/run.mjs");
        }
        let dir = temp.path().join(name);
        write_plugin(&dir, &manifest, &files);
        let report = validate_plugin_directory(&dir);
        assert!(
            report.valid,
            "{name} skills must validate: {:?}",
            report.checks
        );
        let converted = load_validated_manifest(&dir).expect("skills manifest converts");
        assert_eq!(
            converted.contributes.skills,
            vec![
                PluginSkillContribution {
                    name: "/orchestrate-task".into(),
                    description: "Break a complex request into parallel subtasks.".into(),
                },
                PluginSkillContribution {
                    name: "/review-gate".into(),
                    description: "Require an independent Reviewer pass.".into(),
                },
            ]
        );
    }
}

#[test]
fn rejects_invalid_skill_contributions() {
    let temp = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, Value)> = vec![
        (
            "skill-no-slash",
            json!([{ "name": "review-gate", "description": "Missing slash." }]),
        ),
        (
            "skill-uppercase",
            json!([{ "name": "/Review-Gate", "description": "Uppercase." }]),
        ),
        (
            "skill-too-short",
            json!([{ "name": "/x", "description": "Single character slug." }]),
        ),
        (
            "skill-underscore",
            json!([{ "name": "/review_gate", "description": "Underscore." }]),
        ),
        (
            "skill-space",
            json!([{ "name": "/review gate", "description": "Space." }]),
        ),
        (
            "skill-duplicate",
            json!([
                { "name": "/review-gate", "description": "First." },
                { "name": "/review-gate", "description": "Second." }
            ]),
        ),
        (
            "skill-empty-description",
            json!([{ "name": "/review-gate", "description": "   " }]),
        ),
        (
            "skill-long-description",
            json!([{ "name": "/review-gate", "description": "x".repeat(241) }]),
        ),
        (
            "skill-too-many",
            json!(
                (0..33)
                    .map(|index| json!({
                        "name": format!("/skill-{index}"),
                        "description": "One skill."
                    }))
                    .collect::<Vec<_>>()
            ),
        ),
    ];
    for (name, skills) in cases {
        let mut manifest = declarative_manifest(name, "1.0.0");
        manifest["contributes"]["skills"] = skills;
        let dir = temp.path().join(name);
        write_plugin(&dir, &manifest, &[]);
        let report = validate_plugin_directory(&dir);
        assert!(!report.valid, "case {name} must be rejected");
        let codes = failed_codes(&report);
        assert!(
            codes.contains(&"contributions".to_string()),
            "case {name} must fail contributions, got {codes:?}: {:?}",
            report.checks
        );
    }

    let valid_dir = temp.path().join("skill-valid-count");
    let mut valid = declarative_manifest("skill-valid-count", "1.0.0");
    valid["contributes"]["skills"] = json!(
        (0..32)
            .map(|index| json!({
                "name": format!("/skill-{index}"),
                "description": "One skill."
            }))
            .collect::<Vec<_>>()
    );
    write_plugin(&valid_dir, &valid, &[]);
    let report = validate_plugin_directory(&valid_dir);
    assert!(report.valid, "{:?}", report.checks);
    let check = report
        .checks
        .iter()
        .find(|check| check.code == "contributions")
        .expect("contributions check");
    assert!(check.message.contains("skills"), "{}", check.message);

    let mut unknown = declarative_manifest("skill-unknown-field", "1.0.0");
    unknown["contributes"]["skills"] = json!([{
        "name": "/review-gate",
        "description": "Unknown field.",
        "icon": "shield"
    }]);
    let dir = temp.path().join("skill-unknown-field");
    write_plugin(&dir, &unknown, &[]);
    let report = validate_plugin_directory(&dir);
    assert!(!report.valid);
    assert!(failed_codes(&report).contains(&"manifest_strict".to_string()));
}
