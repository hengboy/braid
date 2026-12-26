use crate::common;

use std::fs;
use std::path::Path;

use braid_plugins::{
    hash_plugin_tree, host_version, load_catalog_file, validate_plugin_directory,
    validate_plugin_path,
};
use braid_protocol::plugin::{PluginExecutionProfile, PluginValidationReport};
use common::*;
use serde_json::json;

fn failed_codes(report: &PluginValidationReport) -> Vec<String> {
    report
        .checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| check.code.clone())
        .collect()
}

#[test]
fn official_packages_validate_and_catalog_hashes_match() {
    let catalog = load_catalog_file(&official_catalog_path()).expect("official catalog must parse");
    assert_eq!(catalog.schema, "braid-catalog");
    assert_eq!(catalog.plugins.len(), 3);

    for (name, execution) in [
        ("collaboration", PluginExecutionProfile::Sidecar),
        ("quick-prompts", PluginExecutionProfile::Declarative),
        ("workspace-notes", PluginExecutionProfile::SandboxedUi),
    ] {
        let dir = official_plugin_dir(name);
        let report = validate_plugin_directory(&dir);
        assert!(
            report.valid,
            "official plugin {name} must validate: {:?}",
            report.checks
        );
        assert_eq!(
            report.qualified_key.as_deref(),
            Some(format!("braid.{name}").as_str())
        );
        assert_eq!(report.version.as_deref(), Some("1.0.0"));
        assert_eq!(report.execution, Some(execution));
        let hash = hash_plugin_tree(&dir).unwrap();
        assert_eq!(report.content_hash.as_deref(), Some(hash.as_str()));

        let entry = catalog
            .plugins
            .iter()
            .find(|entry| entry.id == format!("braid.{name}"))
            .unwrap_or_else(|| panic!("catalog entry for {name}"));
        assert!(entry.official);
        assert_eq!(entry.releases.len(), 1);
        assert_eq!(entry.releases[0].version, "1.0.0");
        assert_eq!(
            entry.releases[0].content_hash.as_deref(),
            Some(hash.as_str()),
            "catalog contentHash for {name} must match the deterministic tree hash"
        );
        assert_eq!(
            entry.source.kind,
            braid_protocol::plugin::PluginInstallSourceKind::LocalPath
        );
        assert_eq!(entry.source.location, format!("plugins/{name}"));
    }

    let collaboration = validate_plugin_directory(&official_plugin_dir("collaboration"));
    let catalog_entry = catalog
        .plugins
        .iter()
        .find(|entry| entry.id == "braid.collaboration")
        .unwrap();
    assert!(
        collaboration.checks.len() >= 12,
        "validation must report itemized checks"
    );
    assert_eq!(catalog_entry.releases[0].minimum_braid, host_version());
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
        "role:orchestrate",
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
