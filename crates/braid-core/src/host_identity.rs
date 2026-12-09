//! Durable per-host identity persisted as a small JSON document.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

/// Label generated when the machine exposes no host name.
const DEFAULT_DISPLAY_NAME: &str = "Local Host";

/// Labels treated as generated rather than operator-chosen, replaced on load so an existing
/// identity file shows the current name without rewriting the document.
const GENERATED_DISPLAY_NAMES: [&str; 2] = ["Local Host", "Braid Host"];

/// Machine host name resolved at most once per process.
static MACHINE_HOSTNAME: OnceLock<Option<String>> = OnceLock::new();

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
                if GENERATED_DISPLAY_NAMES.contains(&identity.display_name.as_str()) {
                    identity.display_name = default_display_name();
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

/// Human label for this machine: the exported name when the environment carries one, otherwise
/// the operating system's host name, then the generated fallback.
fn default_display_name() -> String {
    machine_hostname().unwrap_or_else(|| DEFAULT_DISPLAY_NAME.to_string())
}

/// Resolve the machine host name once, so a load that still holds a generated label never repeats
/// the lookup.
fn machine_hostname() -> Option<String> {
    MACHINE_HOSTNAME
        .get_or_init(resolve_machine_hostname)
        .clone()
}

fn resolve_machine_hostname() -> Option<String> {
    ["HOSTNAME", "COMPUTERNAME"]
        .iter()
        .find_map(|key| {
            std::env::var(key)
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .or_else(os_hostname)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

#[cfg(unix)]
fn os_hostname() -> Option<String> {
    // Maximum hostname length including the NULL terminator.
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is valid for writes of the length passed to `gethostname`.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    std::str::from_utf8(&buffer[..end]).ok().map(str::to_owned)
}

#[cfg(not(unix))]
fn os_hostname() -> Option<String> {
    None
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
