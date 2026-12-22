//! Chromium Manifest V3 unpacked extension management persisted per space profile.

use std::path::{Path, PathBuf};

use braid_protocol::browser::BrowserExtensionEntry;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{BrowserError, BrowserResult};

/// File name of the per-profile extension registry JSON.
pub const EXTENSIONS_FILE: &str = "extensions.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExtensionRegistry {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    extensions: Vec<BrowserExtensionEntry>,
}

fn default_version() -> u32 {
    1
}

impl Default for ExtensionRegistry {
    fn default() -> Self {
        Self {
            version: default_version(),
            extensions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExtensionManifest {
    name: String,
    version: String,
}

/// Validate an unpacked extension directory and its `manifest.json`.
///
/// Only Manifest V3 extensions with a non-empty `name` and `version` are accepted;
/// Manifest V2 directories are rejected with an explicit error.
pub fn validate_unpacked_extension(raw_path: &str) -> BrowserResult<(PathBuf, String)> {
    let path = validate_extension_directory(raw_path)?;
    let _ = extension_manifest(&path)?;
    Ok((path.clone(), extension_id_for_path(&path)))
}

fn validate_extension_directory(raw_path: &str) -> BrowserResult<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(BrowserError::InvalidRequest(
            "extension path is empty".to_owned(),
        ));
    }
    assert_safe_extension_path(trimmed)?;
    let candidate = PathBuf::from(trimmed);
    if !candidate.exists() {
        return Err(BrowserError::InvalidRequest(format!(
            "extension directory does not exist: {}",
            candidate.display()
        )));
    }
    if !candidate.is_dir() {
        return Err(BrowserError::InvalidRequest(format!(
            "extension path is not a directory: {}",
            candidate.display()
        )));
    }
    let canonical = candidate.canonicalize().map_err(|error| {
        BrowserError::InvalidRequest(format!(
            "extension directory could not be resolved: {error}"
        ))
    })?;
    assert_safe_extension_path(&canonical.to_string_lossy())?;
    Ok(canonical)
}

fn assert_safe_extension_path(path: &str) -> BrowserResult<()> {
    if path
        .chars()
        .any(|character| matches!(character, ',' | '\n' | '\r' | '\0'))
    {
        return Err(BrowserError::InvalidRequest(
            "extension path must not contain commas or newlines".to_owned(),
        ));
    }
    Ok(())
}

fn extension_manifest(path: &Path) -> BrowserResult<ExtensionManifest> {
    let manifest_path = path.join("manifest.json");
    let bytes = std::fs::read(&manifest_path).map_err(|error| {
        BrowserError::InvalidRequest(format!(
            "extension manifest.json could not be read at {}: {error}",
            manifest_path.display()
        ))
    })?;
    let manifest_json: Value = serde_json::from_slice(&bytes).map_err(|error| {
        BrowserError::InvalidRequest(format!("extension manifest.json is invalid JSON: {error}"))
    })?;
    let object = manifest_json.as_object().ok_or_else(|| {
        BrowserError::InvalidRequest("extension manifest.json must be a JSON object".to_owned())
    })?;
    let manifest_version = object
        .get("manifest_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            BrowserError::InvalidRequest(
                "extension manifest.json must declare an integer `manifest_version`".to_owned(),
            )
        })?;
    if manifest_version == 2 {
        return Err(BrowserError::InvalidRequest(
            "Manifest V2 extensions are not supported; only Manifest V3 \
             (`manifest_version: 3`) is allowed"
                .to_owned(),
        ));
    }
    if manifest_version != 3 {
        return Err(BrowserError::InvalidRequest(format!(
            "unsupported extension manifest_version {manifest_version}; only Manifest V3 \
             (`manifest_version: 3`) is allowed"
        )));
    }
    Ok(ExtensionManifest {
        name: object
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                BrowserError::InvalidRequest(
                    "extension manifest.json must declare a non-empty `name`".to_owned(),
                )
            })?
            .to_owned(),
        version: object
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                BrowserError::InvalidRequest(
                    "extension manifest.json must declare a non-empty `version`".to_owned(),
                )
            })?
            .to_owned(),
    })
}

fn extension_id_for_path(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    format!("ext-{}", &hex::encode(&digest[..8]))
}

fn registry_path(profile_dir: &Path) -> PathBuf {
    profile_dir.join(EXTENSIONS_FILE)
}

fn load_registry(profile_dir: &Path) -> BrowserResult<ExtensionRegistry> {
    let path = registry_path(profile_dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ExtensionRegistry::default());
        }
        Err(error) => return Err(BrowserError::Io(error)),
    };
    serde_json::from_slice(&bytes)
        .map_err(|error| BrowserError::Internal(format!("extension registry is invalid: {error}")))
}

fn save_registry(profile_dir: &Path, registry: &ExtensionRegistry) -> BrowserResult<()> {
    std::fs::create_dir_all(profile_dir)?;
    let path = registry_path(profile_dir);
    let tmp = profile_dir.join(format!(".{EXTENSIONS_FILE}.tmp"));
    let bytes = serde_json::to_vec_pretty(registry)?;
    std::fs::write(&tmp, &bytes)?;
    crate::identity::set_private_file_permissions(&tmp)?;
    std::fs::rename(&tmp, &path)?;
    crate::identity::set_private_file_permissions(&path)?;
    Ok(())
}

/// List extensions configured for one space profile.
pub fn list_extensions(profile_dir: &Path) -> BrowserResult<Vec<BrowserExtensionEntry>> {
    Ok(load_registry(profile_dir)?.extensions)
}

/// Validate and register one unpacked MV3 extension directory for a profile.
pub fn load_unpacked_extension(
    profile_dir: &Path,
    raw_path: &str,
) -> BrowserResult<BrowserExtensionEntry> {
    let (path, extension_id) = validate_unpacked_extension(raw_path)?;
    let manifest = extension_manifest(&path)?;
    let path_string = path.to_string_lossy().into_owned();
    let mut registry = load_registry(profile_dir)?;
    let entry = if let Some(existing) = registry
        .extensions
        .iter_mut()
        .find(|entry| entry.path == path_string || entry.extension_id == extension_id)
    {
        existing.extension_id = extension_id;
        existing.name = manifest.name;
        existing.version = manifest.version;
        existing.path = path_string;
        existing.enabled = true;
        existing.clone()
    } else {
        let entry = BrowserExtensionEntry {
            extension_id,
            name: manifest.name,
            version: manifest.version,
            path: path_string,
            enabled: true,
        };
        registry.extensions.push(entry.clone());
        entry
    };
    save_registry(profile_dir, &registry)?;
    Ok(entry)
}

/// Enable or disable one configured extension.
pub fn toggle_extension(
    profile_dir: &Path,
    extension_id: &str,
    enabled: bool,
) -> BrowserResult<BrowserExtensionEntry> {
    let mut registry = load_registry(profile_dir)?;
    let entry = registry
        .extensions
        .iter_mut()
        .find(|entry| entry.extension_id == extension_id)
        .ok_or_else(|| BrowserError::NotFound(format!("browser extension `{extension_id}`")))?;
    entry.enabled = enabled;
    let updated = entry.clone();
    save_registry(profile_dir, &registry)?;
    Ok(updated)
}

/// Remove one configured extension from a profile.
pub fn remove_extension(profile_dir: &Path, extension_id: &str) -> BrowserResult<()> {
    let mut registry = load_registry(profile_dir)?;
    let before = registry.extensions.len();
    registry
        .extensions
        .retain(|entry| entry.extension_id != extension_id);
    if registry.extensions.len() == before {
        return Err(BrowserError::NotFound(format!(
            "browser extension `{extension_id}`"
        )));
    }
    save_registry(profile_dir, &registry)
}

/// Build the `--load-extension=...` Chromium argument for currently enabled extensions.
pub fn load_extension_arg(profile_dir: &Path) -> BrowserResult<Option<String>> {
    let registry = load_registry(profile_dir)?;
    let mut paths = Vec::new();
    for entry in registry.extensions.iter().filter(|entry| entry.enabled) {
        assert_safe_extension_path(&entry.path)?;
        if entry.path.trim().is_empty() {
            return Err(BrowserError::InvalidRequest(
                "enabled extension path is empty".to_owned(),
            ));
        }
        paths.push(entry.path.clone());
    }
    if paths.is_empty() {
        Ok(None)
    } else {
        Ok(Some(format!("--load-extension={}", paths.join(","))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_extension(root: &Path, name: &str, manifest: Value) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("extension dir");
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_vec(&manifest).expect("manifest json"),
        )
        .expect("write manifest");
        dir
    }

    fn mv3_manifest(name: &str) -> Value {
        serde_json::json!({
            "manifest_version": 3,
            "name": name,
            "version": "1.2.3",
        })
    }

    #[test]
    fn accepts_mv3_and_rejects_mv2_with_clear_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mv3 = make_extension(dir.path(), "mv3", mv3_manifest("MV3 Test"));
        let (path, _) = validate_unpacked_extension(&mv3.to_string_lossy()).expect("MV3 valid");
        assert_eq!(path, mv3.canonicalize().expect("canonical"));

        let mv2 = make_extension(
            dir.path(),
            "mv2",
            serde_json::json!({
                "manifest_version": 2,
                "name": "MV2 Test",
                "version": "1.0",
            }),
        );
        let error =
            validate_unpacked_extension(&mv2.to_string_lossy()).expect_err("MV2 must be rejected");
        let message = error.to_string();
        assert!(
            message.contains("Manifest V2"),
            "unexpected error: {message}"
        );
        assert!(
            message.contains("Manifest V3"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn rejects_missing_directory_and_unsafe_paths() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("missing");
        assert!(validate_unpacked_extension(&missing.to_string_lossy()).is_err());
        let mv3 = make_extension(dir.path(), "mv3", mv3_manifest("Unsafe"));
        let raw = mv3.to_string_lossy();
        let with_comma = format!("{raw},/tmp/evil");
        assert!(validate_unpacked_extension(&with_comma).is_err());
        let with_newline = format!("{raw}\n--evil");
        assert!(validate_unpacked_extension(&with_newline).is_err());
    }

    #[test]
    fn persists_list_toggle_remove_and_builds_launch_argument() {
        let profile = tempfile::tempdir().expect("profile dir");
        let ext_root = tempfile::tempdir().expect("ext dir");
        let one = make_extension(ext_root.path(), "one", mv3_manifest("One"));
        let two = make_extension(ext_root.path(), "two", mv3_manifest("Two"));

        let first =
            load_unpacked_extension(profile.path(), &one.to_string_lossy()).expect("load first");
        assert!(first.enabled);
        assert_eq!(first.name, "One");
        assert_eq!(first.version, "1.2.3");
        let second =
            load_unpacked_extension(profile.path(), &two.to_string_lossy()).expect("load second");
        assert_ne!(first.extension_id, second.extension_id);

        let listed = list_extensions(profile.path()).expect("list extensions");
        assert_eq!(listed.len(), 2);
        let arg = load_extension_arg(profile.path())
            .expect("load arg")
            .expect("arg present");
        assert!(arg.starts_with("--load-extension="));
        assert!(arg.contains(&one.canonicalize().unwrap().to_string_lossy().into_owned()));
        assert!(arg.contains(&two.canonicalize().unwrap().to_string_lossy().into_owned()));

        let disabled =
            toggle_extension(profile.path(), &first.extension_id, false).expect("toggle off");
        assert!(!disabled.enabled);
        let arg = load_extension_arg(profile.path())
            .expect("load arg")
            .expect("arg present");
        assert!(!arg.contains(&one.canonicalize().unwrap().to_string_lossy().into_owned()));
        assert!(arg.contains("--load-extension="));

        remove_extension(profile.path(), &second.extension_id).expect("remove second");
        assert_eq!(list_extensions(profile.path()).expect("list").len(), 1);
        assert!(matches!(
            remove_extension(profile.path(), "missing"),
            Err(BrowserError::NotFound(_))
        ));
    }

    #[test]
    fn launch_argument_rejects_injected_paths_in_registry() {
        let profile = tempfile::tempdir().expect("profile dir");
        let registry = serde_json::json!({
            "version": 1,
            "extensions": [{
                "extension_id": "ext-evil",
                "name": "Evil",
                "version": "1.0",
                "path": "/tmp/evil\n--disable-web-security",
                "enabled": true,
            }]
        });
        std::fs::write(
            profile.path().join(EXTENSIONS_FILE),
            serde_json::to_vec(&registry).expect("json"),
        )
        .expect("write registry");
        assert!(load_extension_arg(profile.path()).is_err());
    }
}
