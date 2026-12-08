//! Behavior tests for the untrusted workspace configuration reader, the action `cwd` sandbox,
//! the canonical command hash and the on-disk trust store.
//!
//! These tests use real temporary directories and files only; no internal component is mocked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use braid_core::trust::{
    TrustStore, canonical_sha256, parse_workspace_config, validate_action_cwd,
};
use braid_protocol::domain::{PermissionMode, QuickActionCommand, QuickActionTrustStatus};

fn write_braid_config(root: &Path, contents: &str) -> PathBuf {
    let dir = root.join(".braid");
    std::fs::create_dir_all(&dir).expect("create .braid dir");
    let path = dir.join("config.toml");
    std::fs::write(&path, contents).expect("write .braid/config.toml");
    path
}

fn action(
    command: &str,
    args: &[&str],
    cwd: &str,
    env: BTreeMap<String, String>,
) -> QuickActionCommand {
    QuickActionCommand {
        action_id: "build".to_string(),
        command: command.to_string(),
        args: args.iter().map(|value| value.to_string()).collect(),
        cwd: cwd.to_string(),
        env,
    }
}

// REQ-005 / AC-008, AC-009
#[test]
fn full_access_permission_is_clamped_to_supervised_with_a_warning() {
    let dir = tempfile::tempdir().expect("temp workspace root");
    let path = write_braid_config(
        dir.path(),
        r#"
permission_mode = "full_access"

[[quick_actions]]
action_id = "build"
command = "cargo"
args = ["build"]
cwd = "."

[quick_actions.env]
RUSTFLAGS = "-D warnings"
"#,
    );

    let parsed = parse_workspace_config(&path);
    assert_eq!(
        parsed.permission_mode,
        PermissionMode::Supervised,
        "full_access must be clamped to supervised"
    );
    assert_eq!(
        parsed.actions.len(),
        1,
        "the declared action must still be read"
    );
    assert_eq!(parsed.actions[0].action_id, "build");
    assert_eq!(parsed.actions[0].command, "cargo");
    assert!(
        parsed
            .warnings
            .iter()
            .any(|warning| !warning.message.is_empty()),
        "a privilege clamp must surface a TrustWarning"
    );
}

// REQ-004 / AC-012
#[test]
fn auto_and_auto_accept_edits_permission_modes_are_clamped_to_supervised() {
    for declared in ["auto", "auto_accept_edits"] {
        let dir = tempfile::tempdir().expect("temp workspace root");
        let path = write_braid_config(
            dir.path(),
            &format!(
                r#"
permission_mode = "{declared}"

[[quick_actions]]
action_id = "build"
command = "cargo"
args = ["build"]
cwd = "."
"#
            ),
        );

        let parsed = parse_workspace_config(&path);
        assert_eq!(
            parsed.permission_mode,
            PermissionMode::Supervised,
            "{declared} must be clamped to supervised"
        );
        assert_eq!(
            parsed.actions.len(),
            1,
            "the declared action must still be read for {declared}"
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| !warning.message.is_empty()),
            "a privilege clamp must surface a TrustWarning for {declared}"
        );
    }
}

// REQ-005 / AC-008
#[test]
fn malformed_or_wrong_typed_config_fails_safe_without_actions() {
    for contents in [
        "permission_mode = \"full_access\"\nthis is not = = valid toml",
        "permission_mode = 42\n",
        "quick_actions = \"not an array\"\n",
    ] {
        let dir = tempfile::tempdir().expect("temp workspace root");
        let path = write_braid_config(dir.path(), contents);
        let parsed = parse_workspace_config(&path);
        assert_eq!(
            parsed.permission_mode,
            PermissionMode::Supervised,
            "a parse failure must clamp to supervised: {contents}"
        );
        assert!(
            parsed.actions.is_empty(),
            "a parse failure must run zero actions: {contents}"
        );
        assert!(
            !parsed.warnings.is_empty(),
            "a parse failure must surface a TrustWarning: {contents}"
        );
    }
}

// REQ-005 / AC-008, AC-009: hostile or malformed env keys fail safe while valid keys are kept.
#[test]
fn action_env_keys_are_validated_fail_safe() {
    for bad_key in ["X$(touch pwned)", "BAD-KEY", "A B"] {
        let dir = tempfile::tempdir().expect("temp workspace root");
        let contents = format!(
            r#"
[[quick_actions]]
action_id = "build"
command = "cargo"
args = ["build"]
cwd = "."

[quick_actions.env]
"{bad_key}" = "value"
"#
        );
        let path = write_braid_config(dir.path(), &contents);
        let parsed = parse_workspace_config(&path);
        assert_eq!(
            parsed.permission_mode,
            PermissionMode::Supervised,
            "a hostile env key must not raise permissions: {bad_key}"
        );
        assert!(
            parsed.actions.is_empty(),
            "an action with an invalid env key must be skipped: {bad_key}"
        );
        assert!(
            parsed
                .warnings
                .iter()
                .any(|warning| !warning.message.is_empty()),
            "an invalid env key must surface a TrustWarning: {bad_key}"
        );
    }

    let dir = tempfile::tempdir().expect("temp workspace root");
    let path = write_braid_config(
        dir.path(),
        r#"
[[quick_actions]]
action_id = "build"
command = "cargo"
args = ["build"]
cwd = "."

[quick_actions.env]
FOO_BAR = "value"
"#,
    );
    let parsed = parse_workspace_config(&path);
    assert_eq!(parsed.actions.len(), 1, "a valid env key keeps the action");
    assert_eq!(
        parsed.actions[0].env.get("FOO_BAR").map(String::as_str),
        Some("value")
    );
    assert!(
        parsed.warnings.is_empty(),
        "a valid env key must not warn: {:?}",
        parsed.warnings
    );
}

// REQ-005 / AC-008
#[test]
fn action_cwd_must_be_relative_and_resolve_inside_the_workspace_root() {
    let dir = tempfile::tempdir().expect("temp workspace root");
    let root = dir.path().canonicalize().expect("canonical workspace root");
    std::fs::create_dir_all(root.join("src")).expect("create src dir");

    assert!(
        validate_action_cwd(&root, ".").is_ok(),
        "the workspace root itself is a safe cwd"
    );
    assert!(
        validate_action_cwd(&root, "src").is_ok(),
        "a child directory is a safe cwd"
    );

    let mut unsafe_cwd = vec![
        root.to_string_lossy().to_string(),
        "/etc".to_string(),
        "../outside".to_string(),
        "src/../..".to_string(),
        "bad\0cwd".to_string(),
    ];

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().expect("outside temp dir");
        let outside_root = outside
            .path()
            .canonicalize()
            .expect("canonical outside root");
        std::fs::create_dir_all(outside_root.join("nested")).expect("escaping target dir");
        std::os::unix::fs::symlink(outside_root.join("nested"), root.join("escape"))
            .expect("symlink escaping the workspace");
        unsafe_cwd.push("escape".to_string());
    }

    for cwd in unsafe_cwd {
        let warning = validate_action_cwd(&root, &cwd)
            .expect_err("absolute, traversing, NUL or symlink-escaping cwd must be refused");
        assert!(
            !warning.message.is_empty(),
            "a refused cwd must carry a readable TrustWarning"
        );
    }
}

// REQ-005 / AC-009
#[test]
fn canonical_hash_ignores_env_key_order_but_tracks_every_command_byte() {
    let mut env_a = BTreeMap::new();
    env_a.insert("B".to_string(), "two".to_string());
    env_a.insert("A".to_string(), "one".to_string());
    let base = canonical_sha256("build", &[action("cargo", &["build"], ".", env_a)]);

    let mut env_b = BTreeMap::new();
    env_b.insert("A".to_string(), "one".to_string());
    env_b.insert("B".to_string(), "two".to_string());
    assert_eq!(
        canonical_sha256("build", &[action("cargo", &["build"], ".", env_b)]),
        base,
        "key insertion order must not change the digest"
    );

    let mut changed_env = BTreeMap::new();
    changed_env.insert("A".to_string(), "one".to_string());
    changed_env.insert("B".to_string(), "CHANGED".to_string());
    let variants = [
        action("cargoX", &["build"], ".", BTreeMap::new()),
        action("cargo", &["buildX"], ".", BTreeMap::new()),
        action("cargo", &["build"], "src", BTreeMap::new()),
        action("cargo", &["build"], ".", changed_env),
    ];
    for changed in variants {
        assert_ne!(
            canonical_sha256("build", std::slice::from_ref(&changed)),
            base,
            "changing any command byte, args, cwd or env value must change the digest"
        );
    }
    assert_ne!(
        canonical_sha256(
            "other",
            &[action("cargo", &["build"], ".", BTreeMap::new())]
        ),
        base,
        "the action id participates in the digest"
    );
    assert_eq!(
        base.len(),
        64,
        "the digest must be a full SHA-256 hex string"
    );
}

// REQ-005 / AC-009
#[test]
fn trust_store_tracks_hash_changes_and_retrust_overwrites_prior_hash() {
    let dir = tempfile::tempdir().expect("temp data dir");
    let root = dir.path().canonicalize().expect("canonical project root");
    let other_root = root.join("other");
    std::fs::create_dir_all(&other_root).expect("create a second project root");
    let path = dir.path().join("trusted_actions.json");
    let store = TrustStore::new(&path);

    let first = "a".repeat(64);
    let second = "b".repeat(64);
    assert_eq!(
        store.status(&root, "build", &first).expect("first lookup"),
        QuickActionTrustStatus::Untrusted
    );
    store.trust(&root, "build", &first).expect("record trust");
    assert_eq!(
        store
            .status(&root, "build", &first)
            .expect("trusted lookup"),
        QuickActionTrustStatus::Trusted
    );
    assert_eq!(
        store
            .status(&root, "build", &second)
            .expect("changed command"),
        QuickActionTrustStatus::HashChanged
    );
    assert_eq!(
        store
            .status(&other_root, "build", &first)
            .expect("other project"),
        QuickActionTrustStatus::Untrusted,
        "trust is keyed by canonical project root as well"
    );

    store.trust(&root, "build", &second).expect("re-trust");
    assert_eq!(
        store
            .status(&root, "build", &second)
            .expect("new hash trusted"),
        QuickActionTrustStatus::Trusted
    );
    assert_eq!(
        store
            .status(&root, "build", &first)
            .expect("old hash invalidated"),
        QuickActionTrustStatus::HashChanged,
        "re-trusting must overwrite the prior hash for the same (root, action)"
    );
}

// REQ-005 / AC-009
#[test]
fn trust_store_file_is_private_on_unix() {
    let dir = tempfile::tempdir().expect("temp data dir");
    let root = dir.path().canonicalize().expect("canonical project root");
    let path = dir.path().join("trusted_actions.json");
    let store = TrustStore::new(&path);
    store
        .trust(&root, "build", &"c".repeat(64))
        .expect("persist trust");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("trust store metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the trust store must be private on Unix");
    }
}
