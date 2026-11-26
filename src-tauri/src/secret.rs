//! OS-native credential storage for the desktop host.
//!
//! Production wires the platform keystore through `keyring-core`; automated tests use an
//! in-memory mock so they never trigger a locked-keychain or GUI prompt.

use std::sync::Arc;

use async_trait::async_trait;
use braid_core::ports::{SecretError, SecretStore};
use keyring_core::{CredentialStore, Entry, Error as KeyringError};

/// Service name every desktop credential is filed under in the platform keystore.
const SERVICE: &str = "dev.braid.app";

/// A [`SecretStore`] backed by one `keyring-core` credential store.
pub struct KeyringSecretStore {
    store: Arc<CredentialStore>,
    service: &'static str,
}

impl KeyringSecretStore {
    /// Wrap an already constructed credential store.
    pub fn new(store: Arc<CredentialStore>) -> Self {
        Self {
            store,
            service: SERVICE,
        }
    }

    fn entry(&self, key: &str) -> Result<Entry, SecretError> {
        if key.trim().is_empty() {
            return Err(SecretError::Backend(
                "secret key must not be empty".to_owned(),
            ));
        }
        self.store
            .build(self.service, key, None)
            .map_err(map_keyring_error)
    }
}

#[async_trait]
impl SecretStore for KeyringSecretStore {
    async fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        match self.entry(key)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(map_keyring_error(error)),
        }
    }

    async fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.entry(key)?
            .set_password(value)
            .map_err(map_keyring_error)
    }

    async fn delete(&self, key: &str) -> Result<(), SecretError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(map_keyring_error(error)),
        }
    }
}

/// Build the production store from the platform's native keystore.
pub fn native_store() -> Result<KeyringSecretStore, SecretError> {
    let store = platform_store()?;
    Ok(KeyringSecretStore::new(store))
}

/// Build a process-local, non-interactive store for automated tests.
pub fn mock_store() -> Result<KeyringSecretStore, SecretError> {
    let store: Arc<CredentialStore> =
        keyring_core::mock::Store::new().map_err(map_keyring_error)?;
    Ok(KeyringSecretStore::new(store))
}

#[cfg(target_os = "macos")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    let store: Arc<CredentialStore> =
        apple_native_keyring_store::keychain::Store::new().map_err(map_keyring_error)?;
    Ok(store)
}

#[cfg(target_os = "windows")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    let store: Arc<CredentialStore> =
        windows_native_keyring_store::Store::new().map_err(map_keyring_error)?;
    Ok(store)
}

#[cfg(target_os = "linux")]
fn platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    let store: Arc<CredentialStore> =
        linux_keyutils_keyring_store::Store::new().map_err(map_keyring_error)?;
    Ok(store)
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn platform_store() -> Result<Arc<CredentialStore>, SecretError> {
    Err(SecretError::Unavailable(
        "no native keyring store is available on this platform".to_owned(),
    ))
}

fn map_keyring_error(error: KeyringError) -> SecretError {
    match error {
        KeyringError::NoStorageAccess(detail) => SecretError::Denied(detail.to_string()),
        KeyringError::NoEntry => SecretError::Backend("credential not found".to_owned()),
        other => SecretError::Backend(other.to_string()),
    }
}
