//! Installation filesystem layout, lockfile, provenance and atomic staging primitives.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use braid_protocol::plugin::{
    PluginCapability, PluginExecutionProfile, PluginInstallSource, PluginManifest,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{PluginError, PluginResult};
use crate::hash::hash_plugin_tree;

/// Lockfile filename under `<data_dir>/plugins/`.
pub const LOCKFILE_NAME: &str = "plugins.lock.json";
/// Active version pointer filename inside one plugin directory.
pub const CURRENT_POINTER_NAME: &str = "current";
/// Immutable provenance directory inside one plugin directory.
pub const PROVENANCE_DIR: &str = ".install-provenance";

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generate a unique staging nonce without relying on external randomness.
pub fn nonce() -> String {
    let counter = NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, counter)
}

/// Root directory holding installed plugin trees and the lockfile.
pub fn plugins_root(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins")
}

/// Root directory holding isolated plugin settings, storage and audit log.
pub fn plugins_data_root(data_dir: &Path) -> PathBuf {
    data_dir.join("plugins-data")
}

/// Directory for one qualified plugin key under `<data_dir>/plugins/`.
pub fn plugin_store_dir(data_dir: &Path, qualified_key: &str) -> PathBuf {
    plugins_root(data_dir).join(qualified_key)
}

/// Isolated data directory for one qualified plugin key.
pub fn plugin_data_dir(data_dir: &Path, qualified_key: &str) -> PathBuf {
    plugins_data_root(data_dir).join(qualified_key)
}

/// Path of `plugins.lock.json`.
pub fn lockfile_path(data_dir: &Path) -> PathBuf {
    plugins_root(data_dir).join(LOCKFILE_NAME)
}

/// Path of one immutable version directory.
pub fn version_dir(data_dir: &Path, qualified_key: &str, content_hash: &str) -> PathBuf {
    plugin_store_dir(data_dir, qualified_key).join(content_hash)
}

/// Path of one immutable provenance document.
pub fn provenance_path(data_dir: &Path, qualified_key: &str, content_hash: &str) -> PathBuf {
    plugin_store_dir(data_dir, qualified_key)
        .join(PROVENANCE_DIR)
        .join(format!("{content_hash}.json"))
}

/// Authoritative lockfile persisted at `<data_dir>/plugins/plugins.lock.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginLockfile {
    pub revision: u64,
    pub plugins: BTreeMap<String, LockedPlugin>,
}

/// One lockfile record for an installed or previously uninstalled plugin.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LockedPlugin {
    pub qualified_key: String,
    pub id: String,
    pub publisher: String,
    pub version: String,
    pub content_hash: String,
    pub previous_content_hash: Option<String>,
    pub previous_version: Option<String>,
    pub consent_fingerprint: String,
    pub enabled: bool,
    pub installed: bool,
    /// Set when the operator uninstalled the plugin so bootstrap never reinstalls it.
    pub uninstalled: bool,
    /// Explicit dismissal marker retained across restarts.
    pub dismissed: bool,
    pub official: bool,
    pub categories: Vec<String>,
    pub source: PluginInstallSource,
    pub changelog: Option<String>,
    pub catalog_commit: Option<String>,
    pub catalog_source_url: Option<String>,
    pub installed_at: i64,
    pub updated_at: i64,
}

impl LockedPlugin {
    /// Whether the plugin is currently installed on disk.
    pub fn is_installed(&self) -> bool {
        self.installed && !self.uninstalled
    }
}

/// Immutable provenance and consent snapshot for one installed content hash.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallProvenance {
    pub qualified_key: String,
    pub content_hash: String,
    pub consent_fingerprint: String,
    pub version: String,
    pub execution: PluginExecutionProfile,
    pub capabilities: Vec<PluginCapability>,
    pub main_present: bool,
    pub manifest: PluginManifest,
    pub source: PluginInstallSource,
    pub official: bool,
    pub categories: Vec<String>,
    pub changelog: Option<String>,
    pub catalog_commit: Option<String>,
    pub catalog_source_url: Option<String>,
    pub installed_at: i64,
}

impl Default for InstallProvenance {
    fn default() -> Self {
        Self {
            qualified_key: String::new(),
            content_hash: String::new(),
            consent_fingerprint: String::new(),
            version: String::new(),
            execution: PluginExecutionProfile::Data,
            capabilities: Vec::new(),
            main_present: false,
            manifest: PluginManifest::default(),
            source: PluginInstallSource::default(),
            official: false,
            categories: Vec::new(),
            changelog: None,
            catalog_commit: None,
            catalog_source_url: None,
            installed_at: 0,
        }
    }
}

/// Load the lockfile, reporting whether it existed before this read.
pub fn load_lockfile(data_dir: &Path) -> PluginResult<(PluginLockfile, bool)> {
    let path = lockfile_path(data_dir);
    if !path.exists() {
        return Ok((PluginLockfile::default(), false));
    }
    let raw = fs::read_to_string(&path)?;
    let lockfile = serde_json::from_str(&raw)?;
    Ok((lockfile, true))
}

/// Persist the lockfile atomically.
pub fn save_lockfile(data_dir: &Path, lockfile: &PluginLockfile) -> PluginResult<()> {
    write_json_atomic(&lockfile_path(data_dir), lockfile)
}

/// Write bytes to a sibling temporary path and rename into place.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> PluginResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PluginError::InvalidState("path has no file name".into()))?;
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", nonce()));
    fs::write(&temp, bytes)?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

/// Atomically write one JSON document.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> PluginResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    atomic_write(path, &bytes)
}

/// Atomically write the active `current` content hash pointer.
pub fn write_current_pointer(
    data_dir: &Path,
    qualified_key: &str,
    content_hash: &str,
) -> PluginResult<()> {
    let path = plugin_store_dir(data_dir, qualified_key).join(CURRENT_POINTER_NAME);
    atomic_write(&path, content_hash.as_bytes())
}

/// Read the active `current` content hash pointer, when present.
pub fn read_current_pointer(data_dir: &Path, qualified_key: &str) -> Option<String> {
    let path = plugin_store_dir(data_dir, qualified_key).join(CURRENT_POINTER_NAME);
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Write immutable provenance once per content hash.
pub fn write_provenance(data_dir: &Path, provenance: &InstallProvenance) -> PluginResult<()> {
    let path = provenance_path(
        data_dir,
        &provenance.qualified_key,
        &provenance.content_hash,
    );
    if path.exists() {
        return Ok(());
    }
    write_json_atomic(&path, provenance)
}

/// Read one provenance document.
pub fn read_provenance(
    data_dir: &Path,
    qualified_key: &str,
    content_hash: &str,
) -> PluginResult<InstallProvenance> {
    let path = provenance_path(data_dir, qualified_key, content_hash);
    if !path.exists() {
        return Err(PluginError::NotFound(format!(
            "provenance for {qualified_key}@{content_hash} is missing"
        )));
    }
    let raw = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&raw)?)
}

/// Recursively copy a validated plugin tree, preserving permissions and skipping `.git`.
pub fn copy_tree(source: &Path, dest: &Path) -> PluginResult<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let source_path = entry.path();
        let metadata = fs::symlink_metadata(&source_path)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(PluginError::Validation(format!(
                "symlinks are not allowed in plugin packages: {}",
                source_path.display()
            )));
        }
        let dest_path = dest.join(&name);
        if file_type.is_dir() {
            copy_tree(&source_path, &dest_path)?;
        } else if file_type.is_file() {
            fs::copy(&source_path, &dest_path)?;
            fs::set_permissions(&dest_path, metadata.permissions())?;
        } else {
            return Err(PluginError::Validation(format!(
                "unsupported file type in plugin package: {}",
                source_path.display()
            )));
        }
    }
    Ok(())
}

/// Stage a package into `.staging-<nonce>`, verify its deterministic hash and rename it into
/// the immutable `<contentHash>` directory.
pub fn stage_version_tree(
    data_dir: &Path,
    qualified_key: &str,
    source_root: &Path,
    expected_hash: &str,
) -> PluginResult<PathBuf> {
    let store_dir = plugin_store_dir(data_dir, qualified_key);
    fs::create_dir_all(&store_dir)?;
    let target = store_dir.join(expected_hash);
    if target.exists() {
        let existing_hash = hash_plugin_tree(&target)?;
        if existing_hash == expected_hash {
            return Ok(target);
        }
        return Err(PluginError::Hash(format!(
            "existing immutable directory {expected_hash} has mismatched content"
        )));
    }
    let staging = store_dir.join(format!(".staging-{}", nonce()));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    let result = (|| -> PluginResult<()> {
        copy_tree(source_root, &staging)?;
        let staged_hash = hash_plugin_tree(&staging)?;
        if staged_hash != expected_hash {
            return Err(PluginError::Hash(format!(
                "staged content hash {staged_hash} does not match validated hash {expected_hash}"
            )));
        }
        fs::rename(&staging, &target)?;
        Ok(())
    })();
    if result.is_err() && staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    result?;
    Ok(target)
}

/// Keep only the listed content-hash directories inside one plugin store and remove staging
/// leftovers.
pub fn retain_versions(data_dir: &Path, qualified_key: &str, keep: &[String]) -> PluginResult<()> {
    let store_dir = plugin_store_dir(data_dir, qualified_key);
    if !store_dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&store_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name == CURRENT_POINTER_NAME || name == PROVENANCE_DIR {
            continue;
        }
        let keep_dir = keep.iter().any(|hash| hash == name);
        let is_staging = name.starts_with(".staging-");
        if is_staging || (!keep_dir && entry.file_type()?.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

/// Read persisted settings overrides for one plugin, splitting secret settings out of the
/// ordinary `settings.json` document. Legacy secret values stored in `settings.json` are
/// migrated into `secrets.json` on read.
pub fn read_settings_overrides(
    data_dir: &Path,
    qualified_key: &str,
    manifest: &PluginManifest,
) -> PluginResult<BTreeMap<String, Value>> {
    let dir = plugin_data_dir(data_dir, qualified_key);
    let secrets = read_settings_map(&dir.join("secrets.json"), "secrets.json")?;
    let stored = read_settings_map(&dir.join("settings.json"), "settings.json")?;
    let mut ordinary = BTreeMap::new();
    let mut migrated = BTreeMap::new();
    for (key, value) in stored {
        if setting_is_secret(manifest, &key) {
            migrated.insert(key, value);
        } else {
            ordinary.insert(key, value);
        }
    }
    let mut secrets = secrets;
    if !migrated.is_empty() {
        ensure_private_plugin_data_dir(&dir)?;
        for (key, value) in migrated {
            secrets.entry(key).or_insert(value);
        }
        write_secret_settings(&dir, &secrets)?;
        write_json_atomic(&dir.join("settings.json"), &ordinary)?;
    }
    let mut merged = ordinary;
    for (key, value) in secrets {
        merged.insert(key, value);
    }
    Ok(merged)
}

/// Persist settings overrides atomically, separating secret settings into `secrets.json`.
pub fn write_settings_overrides(
    data_dir: &Path,
    qualified_key: &str,
    manifest: &PluginManifest,
    overrides: &BTreeMap<String, Value>,
) -> PluginResult<()> {
    let dir = ensure_private_plugin_data_dir(&plugin_data_dir(data_dir, qualified_key))?;
    let mut ordinary = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    for (key, value) in overrides {
        if setting_is_secret(manifest, key) {
            secrets.insert(key.clone(), value.clone());
        } else {
            ordinary.insert(key.clone(), value.clone());
        }
    }
    write_json_atomic(&dir.join("settings.json"), &ordinary)?;
    write_secret_settings(&dir, &secrets)
}

/// Ensure `<data_dir>/plugins-data/<key>/settings.json` and `storage.json` exist.
pub fn ensure_plugin_data_dir(data_dir: &Path, qualified_key: &str) -> PluginResult<PathBuf> {
    let dir = ensure_private_plugin_data_dir(&plugin_data_dir(data_dir, qualified_key))?;
    let settings = dir.join("settings.json");
    if !settings.exists() {
        atomic_write(&settings, b"{}\n")?;
    }
    let storage = dir.join("storage.json");
    if !storage.exists() {
        atomic_write(&storage, b"{}\n")?;
    }
    Ok(dir)
}

fn setting_is_secret(manifest: &PluginManifest, key: &str) -> bool {
    manifest
        .contributes
        .settings
        .iter()
        .any(|setting| setting.key == key && setting.secret)
}

fn read_settings_map(path: &Path, label: &str) -> PluginResult<BTreeMap<String, Value>> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let raw = fs::read_to_string(path)?;
    let value: Value = serde_json::from_str(&raw)?;
    let object = value
        .as_object()
        .ok_or_else(|| PluginError::InvalidState(format!("{label} must contain a JSON object")))?;
    Ok(object
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect())
}

fn ensure_private_plugin_data_dir(dir: &Path) -> PluginResult<PathBuf> {
    fs::create_dir_all(dir)?;
    set_directory_mode_private(dir)?;
    Ok(dir.to_path_buf())
}

#[cfg(unix)]
fn set_directory_mode_private(dir: &Path) -> PluginResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(dir)?.permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(dir, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_directory_mode_private(_dir: &Path) -> PluginResult<()> {
    Ok(())
}

fn write_secret_settings(dir: &Path, secrets: &BTreeMap<String, Value>) -> PluginResult<()> {
    set_directory_mode_private(dir)?;
    write_json_atomic_private(&dir.join("secrets.json"), secrets)
}

fn write_json_atomic_private<T: Serialize>(path: &Path, value: &T) -> PluginResult<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    atomic_write_private(path, &bytes)
}

fn atomic_write_private(path: &Path, bytes: &[u8]) -> PluginResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PluginError::InvalidState("path has no file name".into()))?;
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", nonce()));
    fs::write(&temp, bytes)?;
    let result = (|| -> PluginResult<()> {
        set_secret_file_mode(&temp)?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn set_secret_file_mode(path: &Path) -> PluginResult<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_secret_file_mode(_path: &Path) -> PluginResult<()> {
    Ok(())
}

/// Remove a plugin's store directory if it exists.
pub fn remove_plugin_store(data_dir: &Path, qualified_key: &str) -> PluginResult<()> {
    let dir = plugin_store_dir(data_dir, qualified_key);
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// Remove a plugin's isolated data directory if it exists.
pub fn remove_plugin_data(data_dir: &Path, qualified_key: &str) -> PluginResult<()> {
    let dir = plugin_data_dir(data_dir, qualified_key);
    if dir.exists() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

/// Root directory of one plugin's isolated key-value storage.
pub fn kv_root(data_dir: &Path, qualified_key: &str) -> PathBuf {
    plugin_data_dir(data_dir, qualified_key).join("kv")
}

/// Validate one isolated KV key (ASCII `[A-Za-z0-9._-]{1,128}`, never `.`/`..`).
pub fn validate_kv_key(key: &str) -> PluginResult<()> {
    if key.is_empty() || key.len() > 128 {
        return Err(PluginError::Validation(
            "kv key must be 1..=128 characters".into(),
        ));
    }
    if key == "." || key == ".." {
        return Err(PluginError::Validation(
            "kv key must not be a dot segment".into(),
        ));
    }
    let valid = key
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'));
    if !valid {
        return Err(PluginError::Validation(
            "kv key must contain only ASCII letters, digits, `.`, `_` and `-`".into(),
        ));
    }
    Ok(())
}

fn validate_qualified_key(qualified_key: &str) -> PluginResult<()> {
    if qualified_key.is_empty()
        || qualified_key == "."
        || qualified_key == ".."
        || qualified_key.contains(['/', '\\', '\0'])
    {
        return Err(PluginError::Validation(
            "plugin key must be a single safe path segment".into(),
        ));
    }
    Ok(())
}

fn ensure_kv_root(data_dir: &Path, qualified_key: &str) -> PluginResult<PathBuf> {
    validate_qualified_key(qualified_key)?;
    let root = kv_root(data_dir, qualified_key);
    fs::create_dir_all(&root)?;
    let root_meta = fs::symlink_metadata(&root)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(PluginError::Validation(
            "kv root must be a regular directory".into(),
        ));
    }
    Ok(fs::canonicalize(&root).unwrap_or(root))
}

fn kv_file_path(
    data_dir: &Path,
    qualified_key: &str,
    key: &str,
) -> PluginResult<(PathBuf, PathBuf)> {
    validate_kv_key(key)?;
    let root = ensure_kv_root(data_dir, qualified_key)?;
    let path = root.join(format!("{key}.json"));
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(PluginError::Validation(format!(
                    "kv entry `{key}` must be a regular file"
                )));
            }
            let canonical = fs::canonicalize(&path)?;
            if canonical.parent() != Some(root.as_path()) {
                return Err(PluginError::Validation(format!(
                    "kv entry `{key}` escapes the plugin kv root"
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok((root, path))
}

/// Read one KV entry, returning `None` when the key is absent.
pub fn kv_get(data_dir: &Path, qualified_key: &str, key: &str) -> PluginResult<Option<Value>> {
    let (_, path) = kv_file_path(data_dir, qualified_key, key)?;
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(serde_json::from_str(&raw)?))
}

/// Write one KV entry atomically, enforcing the per-value and per-plugin quotas.
///
/// Returns the number of serialized bytes stored.
pub fn kv_set(data_dir: &Path, qualified_key: &str, key: &str, value: &Value) -> PluginResult<u64> {
    let (root, path) = kv_file_path(data_dir, qualified_key, key)?;
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > crate::bridge::MAX_KV_VALUE_BYTES {
        return Err(PluginError::Validation(format!(
            "kv value exceeds maximum size of {} bytes",
            crate::bridge::MAX_KV_VALUE_BYTES
        )));
    }
    let existing = match fs::symlink_metadata(&path) {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };
    let used = kv_used_bytes_in(&root)?;
    let retained = used.saturating_sub(existing);
    let new_total = retained.saturating_add(bytes.len() as u64);
    if new_total > crate::bridge::MAX_KV_TOTAL_BYTES {
        return Err(PluginError::Validation(format!(
            "kv storage quota of {} bytes exceeded",
            crate::bridge::MAX_KV_TOTAL_BYTES
        )));
    }
    atomic_write(&path, &bytes)?;
    Ok(bytes.len() as u64)
}

/// Delete one KV entry, returning whether it existed.
pub fn kv_delete(data_dir: &Path, qualified_key: &str, key: &str) -> PluginResult<bool> {
    let (_, path) = kv_file_path(data_dir, qualified_key, key)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// List the keys currently stored for one plugin, sorted.
pub fn kv_list(data_dir: &Path, qualified_key: &str) -> PluginResult<Vec<String>> {
    validate_qualified_key(qualified_key)?;
    let root = kv_root(data_dir, qualified_key);
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let root = fs::canonicalize(&root).unwrap_or(root);
    let mut keys = Vec::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(key) = name.strip_suffix(".json") else {
            continue;
        };
        if validate_kv_key(key).is_err() {
            continue;
        }
        keys.push(key.to_owned());
    }
    keys.sort();
    Ok(keys)
}

/// Total serialized bytes currently used by one plugin's KV storage.
pub fn kv_used_bytes(data_dir: &Path, qualified_key: &str) -> PluginResult<u64> {
    validate_qualified_key(qualified_key)?;
    let root = kv_root(data_dir, qualified_key);
    if !root.is_dir() {
        return Ok(0);
    }
    let root = fs::canonicalize(&root).unwrap_or(root);
    kv_used_bytes_in(&root)
}

fn kv_used_bytes_in(root: &Path) -> PluginResult<u64> {
    if !root.is_dir() {
        return Ok(0);
    }
    let mut total = 0u64;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(key) = name.strip_suffix(".json") else {
            continue;
        };
        if validate_kv_key(key).is_err() {
            continue;
        }
        total = total.saturating_add(entry.metadata()?.len());
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest_with_secret() -> PluginManifest {
        serde_json::from_value(json!({
            "schema": "braid-plugin",
            "id": "guarded",
            "publisher": "acme",
            "name": "Guarded",
            "version": "1.0.0",
            "execution": "declarative",
            "capabilities": ["settings:own"],
            "contributes": {
                "settings": [
                    { "key": "prefix", "title": "Prefix", "type": "string", "default": "hi" },
                    { "key": "api_token", "title": "API token", "type": "string", "default": "", "secret": true },
                    { "key": "backup_token", "title": "Backup token", "type": "string", "default": "", "secret": true }
                ]
            }
        }))
        .expect("manifest fixture")
    }

    #[test]
    fn settings_split_secret_values_and_enforce_modes() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let manifest = manifest_with_secret();
        let key = "acme.guarded";
        let mut overrides = BTreeMap::new();
        overrides.insert("prefix".to_string(), json!("yo"));
        overrides.insert("api_token".to_string(), json!("super-secret"));
        write_settings_overrides(&data_dir, key, &manifest, &overrides).unwrap();

        let dir = plugin_data_dir(&data_dir, key);
        let ordinary: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(ordinary["prefix"], json!("yo"));
        assert!(ordinary.get("api_token").is_none());
        assert!(!ordinary.to_string().contains("super-secret"));
        let secrets: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("secrets.json")).unwrap()).unwrap();
        assert_eq!(secrets["api_token"], json!("super-secret"));
        assert!(secrets.get("prefix").is_none());

        let merged = read_settings_overrides(&data_dir, key, &manifest).unwrap();
        assert_eq!(merged["prefix"], json!("yo"));
        assert_eq!(merged["api_token"], json!("super-secret"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join("secrets.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[test]
    fn legacy_secret_in_settings_migrates_on_read_preferring_existing_secrets() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let manifest = manifest_with_secret();
        let key = "acme.guarded";
        let dir = plugin_data_dir(&data_dir, key);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("settings.json"),
            serde_json::to_string(&json!({
                "prefix": "legacy",
                "api_token": "legacy-secret",
                "backup_token": "legacy-dup"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("secrets.json"),
            serde_json::to_string(&json!({ "backup_token": "authoritative" })).unwrap(),
        )
        .unwrap();

        let merged = read_settings_overrides(&data_dir, key, &manifest).unwrap();
        assert_eq!(merged["prefix"], json!("legacy"));
        assert_eq!(merged["api_token"], json!("legacy-secret"));
        assert_eq!(merged["backup_token"], json!("authoritative"));

        let ordinary: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
        assert_eq!(ordinary, json!({ "prefix": "legacy" }));
        assert!(!ordinary.to_string().contains("secret"));
        let secrets: Value =
            serde_json::from_str(&fs::read_to_string(dir.join("secrets.json")).unwrap()).unwrap();
        assert_eq!(secrets["api_token"], json!("legacy-secret"));
        assert_eq!(secrets["backup_token"], json!("authoritative"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join("secrets.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn remove_plugin_data_removes_secrets_file() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let manifest = manifest_with_secret();
        let key = "acme.guarded";
        let mut overrides = BTreeMap::new();
        overrides.insert("api_token".to_string(), json!("secret"));
        write_settings_overrides(&data_dir, key, &manifest, &overrides).unwrap();
        let dir = plugin_data_dir(&data_dir, key);
        assert!(dir.join("secrets.json").is_file());
        remove_plugin_data(&data_dir, key).unwrap();
        assert!(!dir.exists());
    }
}
