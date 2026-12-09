//! Durable per-host identity persisted as a small JSON document.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

/// Label generated when the machine exposes no host name.
const DEFAULT_DISPLAY_NAME: &str = "Local Host";

/// Label earlier builds generated for that same fallback, replaced on load so an existing
/// identity file shows the current name without rewriting the document.
const LEGACY_DEFAULT_DISPLAY_NAME: &str = "Braid Host";

/// Stable identity of this host.
///
/// `host_id` is a UUIDv7 generated once and reused for the lifetime of the data directory, so
/// clients can namespace their state by host. `display_name` is a human label derived from the
/// machine name and is informational only.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HostIdentity {
    /// UUIDv7 identifying this host across restarts.
    pub host_id: String,
    /// Human-readable machine name shown in clients.
    pub display_name: String,
}

impl HostIdentity {
    /// Load the identity stored at `path`, creating it atomically when absent.
    ///
    /// An existing file is authoritative: unreadable or malformed content is reported as an error
    /// rather than silently replaced, because regenerating the id would orphan previously
    /// namespaced client state. A new file is written with owner-only permissions on Unix through
    /// a sibling temp file plus rename, so other processes never observe a partially written
    /// document.
    pub fn load_or_create(path: &Path) -> Result<HostIdentity, CoreError> {
        match fs::read(path) {
            Ok(bytes) => {
                let mut identity: HostIdentity = serde_json::from_slice(&bytes)?;
                if identity.display_name == LEGACY_DEFAULT_DISPLAY_NAME {
                    identity.display_name = DEFAULT_DISPLAY_NAME.to_string();
                }
                Ok(identity)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let identity = HostIdentity {
                    host_id: Uuid::now_v7().to_string(),
                    display_name: default_display_name(),
                };
                write_atomically(path, &identity)?;
                Ok(identity)
            }
            Err(error) => Err(error.into()),
        }
    }
}

fn default_display_name() -> String {
    ["HOSTNAME", "COMPUTERNAME"]
        .iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .map(|value| value.trim().to_string())
        .unwrap_or_else(|| DEFAULT_DISPLAY_NAME.to_string())
}

fn write_atomically(path: &Path, identity: &HostIdentity) -> Result<(), CoreError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }

    let temp = temp_path(path);
    let bytes = serde_json::to_vec_pretty(identity)?;
    if let Err(error) = write_private_file(&temp, &bytes) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    Ok(())
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), CoreError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "host.json".to_string());
    path.with_file_name(format!(".{name}.tmp-{}", Uuid::now_v7()))
}
