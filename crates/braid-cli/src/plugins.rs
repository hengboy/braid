//! `braid plugin` administration: strict offline validation of a local package and marketplace or
//! lifecycle actions proxied to a running host's `/api/plugins` surface. Validation never touches
//! host discovery or HTTP, so it works with no host running.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};

use crate::client::{CliError, HostEndpoint, Http, segment};

/// Plugin administration actions.
#[derive(Debug, Subcommand)]
pub enum PluginAction {
    /// Validate a local plugin directory or archive offline.
    Validate {
        /// Plugin directory or archive to validate.
        path: PathBuf,
    },
    /// List installed and marketplace-available plugins from a running host.
    List,
    /// Install a plugin from a catalog id, local directory or archive.
    Install {
        /// Catalog plugin id or path to a local directory or archive.
        target: String,
        /// Confirm activating a plugin whose update expands its capabilities.
        #[arg(long)]
        approve_access_growth: bool,
    },
    /// Hot-enable an installed plugin without restarting the host.
    Enable {
        /// Qualified plugin key, for example `braid.collaboration`.
        key: String,
    },
    /// Hot-disable an installed plugin without restarting the host.
    Disable {
        /// Qualified plugin key, for example `braid.collaboration`.
        key: String,
    },
    /// Hot-update an installed plugin from its catalog source.
    Update {
        /// Qualified plugin key, for example `braid.collaboration`.
        key: String,
        /// Confirm updating a plugin whose new version expands its capabilities.
        #[arg(long)]
        approve_access_growth: bool,
    },
    /// Roll an installed plugin back to its retained previous version.
    Rollback {
        /// Qualified plugin key, for example `braid.collaboration`.
        key: String,
    },
    /// Uninstall a plugin from a running host.
    Remove {
        /// Qualified plugin key, for example `braid.collaboration`.
        key: String,
        /// Also delete the plugin's scoped runtime data.
        #[arg(long)]
        purge_data: bool,
    },
}

/// Apply one plugin administration command and return its process exit code.
pub async fn run(action: PluginAction, data_dir: &Path) -> Result<i32> {
    if let PluginAction::Validate { path } = &action {
        let (output, code) = validate_output(path);
        print!("{output}");
        return Ok(code);
    }
    Ok(emit(execute(action, data_dir).await))
}

fn emit(result: Result<Value, CliError>) -> i32 {
    match result {
        Ok(value) => {
            let envelope = json!({ "ok": true, "result": value });
            println!(
                "{}",
                serde_json::to_string_pretty(&envelope).unwrap_or_default()
            );
            0
        }
        Err(error) => {
            eprintln!("error: {}: {}", error.code, error.message);
            1
        }
    }
}

async fn execute(action: PluginAction, data_dir: &Path) -> Result<Value, CliError> {
    let endpoint = HostEndpoint::discover(data_dir)?;
    let http = Http::new(endpoint)?;
    match action {
        PluginAction::Validate { .. } => Err(CliError::new(
            "invalid_state",
            "plugin validation runs offline and never contacts a host",
        )),
        PluginAction::List => http.get("/api/plugins").await,
        PluginAction::Install {
            target,
            approve_access_growth,
        } => {
            let kind = install_source_kind(&target);
            http.post(
                "/api/plugins/install",
                Some(json!({
                    "source": { "kind": kind, "location": target },
                    "approve_access_growth": approve_access_growth,
                })),
            )
            .await
        }
        PluginAction::Enable { key } => {
            http.post(&format!("/api/plugins/{}/enable", segment(&key)), None)
                .await
        }
        PluginAction::Disable { key } => {
            http.post(&format!("/api/plugins/{}/disable", segment(&key)), None)
                .await
        }
        PluginAction::Update {
            key,
            approve_access_growth,
        } => {
            http.post(
                &format!("/api/plugins/{}/update", segment(&key)),
                Some(json!({ "approve_access_growth": approve_access_growth })),
            )
            .await
        }
        PluginAction::Rollback { key } => {
            http.post(&format!("/api/plugins/{}/rollback", segment(&key)), None)
                .await
        }
        PluginAction::Remove { key, purge_data } => {
            http.delete(&format!(
                "/api/plugins/{}?purge_data={purge_data}",
                segment(&key)
            ))
            .await
        }
    }
}

/// Whether an install target names a local path or a catalog plugin id.
fn install_source_kind(target: &str) -> &'static str {
    let looks_like_path = Path::new(target).exists()
        || target.contains('/')
        || target.contains('\\')
        || target.starts_with('.');
    if looks_like_path {
        "local-path"
    } else {
        "catalog"
    }
}

/// Validate one local package offline and render its itemized checks plus summary.
fn validate_output(path: &Path) -> (String, i32) {
    let report = braid_plugins::validate_plugin_path(path);
    let mut output = String::new();
    for check in &report.checks {
        let status = if check.passed { "ok" } else { "fail" };
        let _ = writeln!(output, "{status}: {}: {}", check.code, check.message);
    }
    if let Some(key) = report.qualified_key.as_deref() {
        let _ = writeln!(output, "qualified_key: {key}");
    }
    if let Some(version) = report.version.as_deref() {
        let _ = writeln!(output, "version: {version}");
    }
    if let Some(hash) = report.content_hash.as_deref() {
        let _ = writeln!(output, "content_hash: {hash}");
    }
    let _ = writeln!(output, "valid: {}", report.valid);
    let code = if report.valid { 0 } else { 1 };
    (output, code)
}

#[cfg(test)]
mod tests {
    use super::{PluginAction, install_source_kind, run, validate_output};
    use std::path::{Path, PathBuf};

    fn workspace_notes_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("plugins")
            .join("workspace-notes")
    }

    #[test]
    fn classifies_catalog_ids_and_local_paths() {
        assert_eq!(install_source_kind("braid.collaboration"), "catalog");
        assert_eq!(install_source_kind("plugins/collaboration"), "local-path");
        assert_eq!(install_source_kind("./collaboration"), "local-path");
        assert_eq!(
            install_source_kind("C:\\plugins\\collaboration"),
            "local-path"
        );
    }

    #[tokio::test]
    async fn validate_accepts_bundled_plugin_offline() {
        let data_dir = tempfile::tempdir().expect("create data dir");
        let code = run(
            PluginAction::Validate {
                path: workspace_notes_dir(),
            },
            data_dir.path(),
        )
        .await
        .expect("validation runs offline");
        assert_eq!(code, 0);
    }

    #[tokio::test]
    async fn validate_rejects_invalid_directory() {
        let data_dir = tempfile::tempdir().expect("create data dir");
        let empty_plugin = tempfile::tempdir().expect("create empty plugin dir");
        let code = run(
            PluginAction::Validate {
                path: empty_plugin.path().to_path_buf(),
            },
            data_dir.path(),
        )
        .await
        .expect("validation runs offline");
        assert_eq!(code, 1);
    }

    #[test]
    fn validation_output_items_checks_and_summary() {
        let (output, code) = validate_output(&workspace_notes_dir());
        assert_eq!(code, 0);
        assert!(output.contains("ok: manifest_strict: "));
        assert!(output.contains("ok: tree_safety_hash: "));
        assert!(output.contains("qualified_key: braid.workspace-notes"));
        assert!(output.contains("version: 1.0.0"));
        assert!(output.contains("content_hash: "));
        assert!(output.contains("valid: true"));
    }
}
