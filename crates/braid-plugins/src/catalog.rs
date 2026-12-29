//! Git-backed marketplace catalog configuration, snapshot cache and pinned-commit checkout.
//!
//! Braid fetches the configured catalog repository with the system `git` binary into a local
//! snapshot cache, validates the catalog tolerantly at runtime, and installs only releases pinned
//! to a commit with a verified content hash.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use braid_protocol::plugin::{PluginCatalog, PluginContributions};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::audit::now_millis;
use crate::error::{PluginError, PluginResult};
use crate::manifest::{parse_tolerant_catalog_str, validate_catalog_source_path};
use crate::validate::{load_validated_manifest, read_package_readme, validate_plugin_directory};

/// Default official catalog repository.
pub const DEFAULT_OFFICIAL_CATALOG_URL: &str = "https://github.com/hengboy/braid-plugins.git";
/// Default official catalog branch.
pub const DEFAULT_OFFICIAL_CATALOG_REF: &str = "main";
/// Maximum age of a snapshot before `list_plugins` triggers a stale refresh.
pub const CATALOG_STALE_AGE_MS: i64 = 6 * 60 * 60 * 1000;
/// Bounded wait for stale, bootstrap and manual refresh flows on the list path.
pub const CATALOG_REFRESH_TIMEOUT: Duration = Duration::from_secs(8);
/// Maximum accepted `braid-catalog.json` size.
pub const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;
/// Snapshot cache format version.
pub const SNAPSHOT_SCHEMA_VERSION: u32 = 1;

const GIT_FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(120);

/// Configured remote catalog source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCatalogSourceConfig {
    pub url: String,
    pub git_ref: String,
}

impl PluginCatalogSourceConfig {
    /// The default official catalog repository and branch.
    pub fn official() -> Self {
        Self {
            url: DEFAULT_OFFICIAL_CATALOG_URL.to_owned(),
            git_ref: DEFAULT_OFFICIAL_CATALOG_REF.to_owned(),
        }
    }
}

impl Default for PluginCatalogSourceConfig {
    fn default() -> Self {
        Self::official()
    }
}

/// Per-entry detail enriched from the catalog repository checkout.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogEntryDetails {
    pub manifest_version: String,
    pub contributes: PluginContributions,
    pub readme: Option<String>,
}

/// Locally cached catalog snapshot persisted at `<data_dir>/plugin-catalog/snapshot.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CatalogSnapshot {
    pub schema_version: u32,
    pub url: String,
    pub git_ref: String,
    pub commit: String,
    pub fetched_at: i64,
    pub catalog: PluginCatalog,
    pub entries: BTreeMap<String, CatalogEntryDetails>,
}

/// Path of the persisted catalog snapshot.
pub fn catalog_snapshot_path(data_dir: &Path) -> PathBuf {
    data_dir.join("plugin-catalog").join("snapshot.json")
}

/// Load the persisted snapshot, reporting `None` when absent or for another source.
pub fn load_catalog_snapshot(
    data_dir: &Path,
    url: &str,
    git_ref: &str,
) -> Result<Option<CatalogSnapshot>, String> {
    let path = catalog_snapshot_path(data_dir);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot inspect catalog snapshot: {error}")),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("catalog snapshot must be a regular file".into());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|error| format!("cannot read catalog snapshot {}: {error}", path.display()))?;
    let snapshot: CatalogSnapshot = serde_json::from_str(&raw)
        .map_err(|error| format!("catalog snapshot is corrupt: {error}"))?;
    if snapshot.schema_version != SNAPSHOT_SCHEMA_VERSION {
        return Err(format!(
            "unsupported catalog snapshot schema version {}",
            snapshot.schema_version
        ));
    }
    if snapshot.url != url || snapshot.git_ref != git_ref {
        return Ok(None);
    }
    Ok(Some(snapshot))
}

/// Persist one snapshot atomically.
pub fn save_catalog_snapshot(data_dir: &Path, snapshot: &CatalogSnapshot) -> PluginResult<()> {
    crate::store::write_json_atomic(&catalog_snapshot_path(data_dir), snapshot)
}

/// Run one system `git` command with bounded time and no interactive terminal prompts.
pub async fn run_git(args: &[&str], cwd: Option<&Path>, timeout: Duration) -> PluginResult<String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let output = match tokio::time::timeout(timeout, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(error)) => {
            return Err(PluginError::InvalidState(format!(
                "cannot run git {}: {error}",
                args.join(" ")
            )));
        }
        Err(_) => {
            return Err(PluginError::InvalidState(format!(
                "git {} timed out",
                args.join(" ")
            )));
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let detail = if stderr.is_empty() {
            format!("exited with {}", output.status)
        } else {
            stderr
        };
        return Err(PluginError::InvalidState(format!(
            "git {} failed: {detail}",
            args.join(" ")
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Resolve a safe catalog source path inside a checked-out repository.
pub fn resolve_source_root(repo: &Path, relative: &str) -> PluginResult<PathBuf> {
    validate_catalog_source_path(relative).map_err(PluginError::Validation)?;
    let mut current = repo.to_path_buf();
    if !relative.is_empty() {
        for segment in relative.split('/') {
            current.push(segment);
            let meta = fs::symlink_metadata(&current).map_err(|error| {
                PluginError::Validation(format!(
                    "plugin source path `{relative}` is unavailable: {error}"
                ))
            })?;
            if meta.file_type().is_symlink() {
                return Err(PluginError::Validation(format!(
                    "plugin source path `{relative}` must not contain symlinks"
                )));
            }
            if !meta.is_dir() {
                return Err(PluginError::Validation(format!(
                    "plugin source path `{relative}` must be a directory"
                )));
            }
        }
    }
    let canonical_repo = fs::canonicalize(repo)?;
    let canonical_root = fs::canonicalize(&current)?;
    if !canonical_root.starts_with(&canonical_repo) {
        return Err(PluginError::Validation(
            "plugin source path escapes the repository".into(),
        ));
    }
    Ok(canonical_root)
}

fn read_catalog_document(root: &Path) -> PluginResult<String> {
    let path = root.join("braid-catalog.json");
    let meta = fs::symlink_metadata(&path).map_err(|error| {
        PluginError::Validation(format!(
            "catalog repository has no braid-catalog.json: {error}"
        ))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(PluginError::Validation(
            "braid-catalog.json must be a regular non-symlink file".into(),
        ));
    }
    if meta.len() > MAX_CATALOG_BYTES {
        return Err(PluginError::Validation(format!(
            "braid-catalog.json exceeds the maximum of {MAX_CATALOG_BYTES} bytes"
        )));
    }
    let file = fs::File::open(&path)?;
    let mut bytes = Vec::new();
    file.take(MAX_CATALOG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CATALOG_BYTES {
        return Err(PluginError::Validation(format!(
            "braid-catalog.json exceeds the maximum of {MAX_CATALOG_BYTES} bytes"
        )));
    }
    String::from_utf8(bytes).map_err(|error| {
        PluginError::Validation(format!("braid-catalog.json is not UTF-8: {error}"))
    })
}

/// Fetch the configured catalog ref, parse it tolerantly and enrich same-repository entries.
pub async fn fetch_catalog_snapshot(url: &str, git_ref: &str) -> PluginResult<CatalogSnapshot> {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo)?;
    run_git(&["init", "--quiet"], Some(&repo), GIT_FETCH_TIMEOUT).await?;
    run_git(
        &["remote", "add", "origin", url],
        Some(&repo),
        GIT_FETCH_TIMEOUT,
    )
    .await?;
    run_git(
        &["fetch", "--quiet", "--depth", "1", "origin", git_ref],
        Some(&repo),
        GIT_FETCH_TIMEOUT,
    )
    .await?;
    run_git(
        &["checkout", "--quiet", "--detach", "FETCH_HEAD"],
        Some(&repo),
        GIT_FETCH_TIMEOUT,
    )
    .await?;
    let commit = run_git(&["rev-parse", "HEAD"], Some(&repo), GIT_FETCH_TIMEOUT).await?;
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PluginError::InvalidState(format!(
            "catalog repository resolved an invalid commit `{commit}`"
        )));
    }
    let raw = read_catalog_document(&repo)?;
    let catalog = parse_tolerant_catalog_str(&raw)?;
    let mut entries = BTreeMap::new();
    for entry in &catalog.plugins {
        if entry.source.url != url {
            continue;
        }
        let root = match resolve_source_root(&repo, &entry.source.path) {
            Ok(root) => root,
            Err(error) => {
                tracing::warn!(
                    target: "braid_plugins",
                    "skipping catalog entry `{}` details: {error}",
                    entry.id
                );
                continue;
            }
        };
        let report = validate_plugin_directory(&root);
        if !report.valid {
            tracing::warn!(
                target: "braid_plugins",
                "skipping catalog entry `{}` details: plugin tree is invalid",
                entry.id
            );
            continue;
        }
        let manifest = match load_validated_manifest(&root) {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!(
                    target: "braid_plugins",
                    "skipping catalog entry `{}` details: {error}",
                    entry.id
                );
                continue;
            }
        };
        if format!("{}.{}", manifest.publisher, manifest.id) != entry.id {
            tracing::warn!(
                target: "braid_plugins",
                "skipping catalog entry `{}` details: manifest identity does not match",
                entry.id
            );
            continue;
        }
        let readme = read_package_readme(&root);
        entries.insert(
            entry.id.clone(),
            CatalogEntryDetails {
                manifest_version: manifest.version.clone(),
                contributes: manifest.contributes.clone(),
                readme,
            },
        );
    }
    Ok(CatalogSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        url: url.to_owned(),
        git_ref: git_ref.to_owned(),
        commit,
        fetched_at: now_millis(),
        catalog,
        entries,
    })
}

/// Clone one repository and check out a pinned commit, returning the safe plugin root.
pub async fn checkout_pinned_commit(
    url: &str,
    commit: &str,
    relative_path: &str,
) -> PluginResult<(tempfile::TempDir, PathBuf, String)> {
    if commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(PluginError::Validation(format!(
            "pinned commit `{commit}` must be a full 40-char hex commit"
        )));
    }
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    let repo_arg = repo.to_string_lossy().to_string();
    run_git(
        &["clone", "--quiet", "--no-checkout", url, &repo_arg],
        Some(temp.path()),
        GIT_CLONE_TIMEOUT,
    )
    .await?;
    if run_git(
        &["checkout", "--quiet", "--detach", commit],
        Some(&repo),
        GIT_FETCH_TIMEOUT,
    )
    .await
    .is_err()
    {
        run_git(
            &["fetch", "--quiet", "origin", commit],
            Some(&repo),
            GIT_FETCH_TIMEOUT,
        )
        .await?;
        run_git(
            &["checkout", "--quiet", "--detach", commit],
            Some(&repo),
            GIT_FETCH_TIMEOUT,
        )
        .await?;
    }
    let checked_out = run_git(&["rev-parse", "HEAD"], Some(&repo), GIT_FETCH_TIMEOUT).await?;
    if !checked_out.eq_ignore_ascii_case(commit) {
        return Err(PluginError::InvalidState(format!(
            "checked out commit {checked_out} does not match pinned release commit {commit}"
        )));
    }
    let root = resolve_source_root(&repo, relative_path)?;
    Ok((temp, root, checked_out))
}
