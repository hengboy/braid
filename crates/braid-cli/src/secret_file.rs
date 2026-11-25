//! A host-local secret store backed by one permission-restricted JSON document.
//!
//! The headless host has no OS keychain integration, so it keeps the same [`SecretStore`]
//! contract over a `0600` file inside the data directory. Writes go through a synced sibling file
//! and an atomic rename, so a crash never leaves a half-written secret behind and another
//! process never observes a partial document.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use braid_core::ports::{SecretError, SecretStore};

/// Key holding the credential the adapters and the shell authenticate with.
pub const AUTH_TOKEN_KEY: &str = "auth_token";
/// Environment variable supplying the same credential for a single run.
pub const AUTH_TOKEN_ENV: &str = "BRAID_AUTH_TOKEN";

/// File-backed secret storage with owner-only permissions on Unix.
#[derive(Clone, Debug)]
pub struct FileSecretStore {
    path: PathBuf,
}

impl FileSecretStore {
    /// Create a store backed by the JSON document at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

#[async_trait]
impl SecretStore for FileSecretStore {
    /// Read a secret, preferring the per-run credential for the auth-token key.
    ///
    /// A credential inherited from the environment belongs to the process that started it and is
    /// therefore treated as the operator's current intent for this run; the stored value remains
    /// in place for the next start.
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        if key == AUTH_TOKEN_KEY {
            if let Some(token) = environment_token() {
                return Ok(Some(token));
            }
        }
        let path = self.path.clone();
        let key = key.to_owned();
        run_blocking(move || {
            Ok(read_values(&path)?
                .remove(&key)
                .filter(|value| !value.is_empty()))
        })
        .await
    }

    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        let path = self.path.clone();
        let key = key.to_owned();
        let value = value.to_owned();
        run_blocking(move || {
            let mut values = read_values(&path)?;
            values.insert(key, value);
            write_values(&path, &values)
        })
        .await
    }

    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        let path = self.path.clone();
        let key = key.to_owned();
        run_blocking(move || {
            let mut values = read_values(&path)?;
            if values.remove(&key).is_none() {
                return Ok(());
            }
            write_values(&path, &values)
        })
        .await
    }
}

/// The credential supplied through the environment, when it is set and non-empty.
pub fn environment_token() -> Option<String> {
    std::env::var(AUTH_TOKEN_ENV)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Run a blocking file operation off the async worker threads.
async fn run_blocking<T, F>(operation: F) -> Result<T, SecretError>
where
    F: FnOnce() -> Result<T, SecretError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| SecretError::Backend(format!("secret task failed: {error}")))?
}

/// Read every stored secret, treating a missing document as empty.
fn read_values(path: &Path) -> Result<BTreeMap<String, String>, SecretError> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|error| SecretError::Backend(format!("secret document is invalid: {error}"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(SecretError::Backend(format!(
            "secret document could not be read: {error}"
        ))),
    }
}

/// Replace the document with `values` through a synced temporary file and an atomic rename.
fn write_values(path: &Path, values: &BTreeMap<String, String>) -> Result<(), SecretError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| SecretError::Backend(format!("data directory: {error}")))?;
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("secret");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let temporary = path.with_file_name(format!(".{file_name}.tmp-{}-{nanos}", std::process::id()));
    let bytes = serde_json::to_vec(values)
        .map_err(|error| SecretError::Backend(format!("secret document: {error}")))?;

    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let written = (|| -> io::Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();

    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(SecretError::Backend(format!(
            "secret document could not be written: {error}"
        )));
    }
    if let Some(parent) = path.parent() {
        if let Ok(directory) = std::fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}
