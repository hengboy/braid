//! Deterministic plugin tree content hashing and consent fingerprinting.

use std::fs;
use std::path::{Component, Path, PathBuf};

use braid_protocol::plugin::PluginManifest;
use sha2::{Digest, Sha256};

use crate::error::{PluginError, PluginResult};

/// Domain separation prefix for the deterministic plugin tree hash.
pub const TREE_HASH_DOMAIN: &[u8] = b"braid-plugin-tree\0";

/// Domain separation prefix for the consent fingerprint.
pub const CONSENT_FINGERPRINT_DOMAIN: &[u8] = b"braid-plugin-consent\0";

/// Maximum number of files accepted inside one plugin tree.
pub const MAX_PLUGIN_FILES: usize = 2_000;

/// Maximum total uncompressed bytes accepted inside one plugin tree.
pub const MAX_PLUGIN_BYTES: u64 = 50 * 1024 * 1024;

/// Hash a plugin package tree deterministically.
///
/// Files are sorted lexicographically by their UTF-8 relative path (excluding `.git`), prefixed
/// with `braid-plugin-tree\0`, and framed as
/// `<path_len>\0<utf8_path>\0<byte_len>\0<file_bytes>` into SHA-256.
pub fn hash_plugin_tree(root: &Path) -> PluginResult<String> {
    let metadata = fs::symlink_metadata(root).map_err(|error| {
        PluginError::Hash(format!(
            "cannot read plugin root {}: {error}",
            root.display()
        ))
    })?;
    if metadata.file_type().is_symlink() {
        return Err(PluginError::Hash(
            "plugin root must not be a symlink".into(),
        ));
    }
    if !metadata.is_dir() {
        return Err(PluginError::Hash("plugin root must be a directory".into()));
    }

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut total_bytes: u64 = 0;
    collect_files(root, root, &mut files, &mut total_bytes)?;
    files.sort_by(|left, right| left.0.cmp(&right.0));

    let mut hasher = Sha256::new();
    hasher.update(TREE_HASH_DOMAIN);
    for (relative, absolute) in files {
        let bytes = fs::read(&absolute).map_err(|error| {
            PluginError::Hash(format!("cannot read {}: {error}", absolute.display()))
        })?;
        let path_len = relative.len();
        hasher.update(path_len.to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(relative.as_bytes());
        hasher.update([0u8]);
        hasher.update(bytes.len().to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(&bytes);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<(String, PathBuf)>,
    total_bytes: &mut u64,
) -> PluginResult<()> {
    let entries = fs::read_dir(directory).map_err(|error| {
        PluginError::Hash(format!("cannot list {}: {error}", directory.display()))
    })?;
    for entry in entries {
        let entry =
            entry.map_err(|error| PluginError::Hash(format!("cannot list entry: {error}")))?;
        let file_name = entry.file_name();
        let name = file_name
            .to_str()
            .ok_or_else(|| PluginError::Hash("plugin paths must be valid UTF-8".into()))?;
        if name == ".git" {
            continue;
        }
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            PluginError::Hash(format!("cannot inspect {}: {error}", path.display()))
        })?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            return Err(PluginError::Hash(format!(
                "symlinks are not allowed in plugin packages: {}",
                path.display()
            )));
        }
        if file_type.is_dir() {
            collect_files(root, &path, files, total_bytes)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(root).map_err(|_| {
                PluginError::Hash(format!("path escaped plugin root: {}", path.display()))
            })?;
            let relative = safe_relative_string(relative)?;
            let size = metadata.len();
            *total_bytes = total_bytes.saturating_add(size);
            if files.len() + 1 > MAX_PLUGIN_FILES {
                return Err(PluginError::Hash(format!(
                    "plugin exceeds the maximum of {MAX_PLUGIN_FILES} files"
                )));
            }
            if *total_bytes > MAX_PLUGIN_BYTES {
                return Err(PluginError::Hash(format!(
                    "plugin exceeds the maximum of {MAX_PLUGIN_BYTES} uncompressed bytes"
                )));
            }
            files.push((relative, path));
        } else {
            return Err(PluginError::Hash(format!(
                "unsupported file type in plugin package: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn safe_relative_string(path: &Path) -> PluginResult<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value
                    .to_str()
                    .ok_or_else(|| PluginError::Hash("plugin paths must be valid UTF-8".into()))?;
                parts.push(value);
            }
            _ => {
                return Err(PluginError::Hash(format!(
                    "path traversal is not allowed: {}",
                    path.display()
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(PluginError::Hash("empty relative path".into()));
    }
    Ok(parts.join("/"))
}

/// Compute the consent fingerprint over sorted capabilities, execution, main presence and hash.
pub fn compute_consent_fingerprint(manifest: &PluginManifest, content_hash: &str) -> String {
    let mut capabilities: Vec<&str> = manifest
        .capabilities
        .iter()
        .map(|capability| capability.as_str())
        .collect();
    capabilities.sort_unstable();
    capabilities.dedup();

    let mut hasher = Sha256::new();
    hasher.update(CONSENT_FINGERPRINT_DOMAIN);
    hasher.update(b"execution\0");
    hasher.update(manifest.execution.as_str().as_bytes());
    hasher.update([0u8]);
    hasher.update(b"main\0");
    hasher.update(if manifest.main.is_some() {
        b"present".as_slice()
    } else {
        b"absent".as_slice()
    });
    hasher.update([0u8]);
    hasher.update(b"capabilities\0");
    for capability in capabilities {
        hasher.update((capability.len()).to_string().as_bytes());
        hasher.update([0u8]);
        hasher.update(capability.as_bytes());
        hasher.update([0u8]);
    }
    hasher.update(b"contentHash\0");
    hasher.update(content_hash.as_bytes());
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_changes_on_byte_mutation() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("braid-plugin.json"), "{}").unwrap();
        fs::create_dir_all(temp.path().join("ui")).unwrap();
        fs::write(temp.path().join("ui/panel.json"), "[]").unwrap();
        let first = hash_plugin_tree(temp.path()).unwrap();
        let second = hash_plugin_tree(temp.path()).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);

        fs::write(temp.path().join("ui/panel.json"), "[1]").unwrap();
        let mutated = hash_plugin_tree(temp.path()).unwrap();
        assert_ne!(first, mutated);
    }

    #[test]
    fn hash_skips_git_and_rejects_symlink() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join("a.txt"), "a").unwrap();
        fs::create_dir_all(temp.path().join(".git")).unwrap();
        fs::write(temp.path().join(".git/HEAD"), "ref").unwrap();
        let clean = hash_plugin_tree(temp.path()).unwrap();

        fs::remove_dir_all(temp.path().join(".git")).unwrap();
        assert_eq!(clean, hash_plugin_tree(temp.path()).unwrap());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path().join("a.txt"), temp.path().join("link"))
                .unwrap();
            let error = hash_plugin_tree(temp.path()).unwrap_err();
            assert!(error.to_string().contains("symlink"));
        }
    }
}
