//! Profile-scoped authenticated-encrypted password vault.
//!
//! Plaintext passwords never leave this module except through an explicit
//! [`PasswordVault::reveal`] call. The vault is sealed with an HMAC-SHA256
//! authenticated stream cipher (encrypt-then-MAC with a random 128-bit nonce)
//! and its 256-bit vault key is stored as a `0600` file outside the browser
//! profile directory. Any authentication or key corruption failure is
//! fail-closed: the vault refuses to decrypt and never rewrites corrupted data.

use std::io::Write;
use std::path::{Path, PathBuf};

use braid_protocol::browser::{
    BrowserPasswordSummary, RevealBrowserPasswordResponse, SaveBrowserPasswordRequest,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};

/// Ciphertext vault file stored inside the space profile directory.
pub const VAULT_FILE: &str = "passwords.vault.json";
/// Sibling private directory (outside the Chrome profile) holding vault keys.
const VAULT_KEY_DIR: &str = ".braid-vault-keys";
const VAULT_VERSION: u32 = 1;
const NONCE_LEN: usize = 16;
const KEY_LEN: usize = 32;
const MAC_LEN: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct VaultEntry {
    entry_id: String,
    origin: String,
    username: String,
    password: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    updated_at: i64,
}

impl VaultEntry {
    fn summary(&self) -> BrowserPasswordSummary {
        BrowserPasswordSummary {
            entry_id: self.entry_id.clone(),
            origin: self.origin.clone(),
            username: self.username.clone(),
            note: self.note.clone(),
            updated_at: self.updated_at,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct VaultPayload {
    #[serde(default)]
    entries: Vec<VaultEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultEnvelope {
    version: u32,
    nonce: String,
    ciphertext: String,
    mac: String,
}

/// Sealed password vault bound to one browser space profile directory.
#[derive(Debug, Clone)]
pub struct PasswordVault {
    profile_dir: PathBuf,
}

impl PasswordVault {
    /// Bind a vault handle to one space profile directory.
    pub fn new(profile_dir: impl Into<PathBuf>) -> Self {
        Self {
            profile_dir: profile_dir.into(),
        }
    }

    /// Filesystem path of the encrypted vault file.
    pub fn vault_path(&self) -> PathBuf {
        self.profile_dir.join(VAULT_FILE)
    }

    /// Filesystem path of the vault key stored outside the browser profile directory.
    pub fn key_path(&self) -> PathBuf {
        vault_key_path(&self.profile_dir)
    }

    /// List saved-password summaries without any plaintext password.
    pub fn list(&self) -> BrowserResult<Vec<BrowserPasswordSummary>> {
        let payload = self.load_payload(false)?;
        let mut entries: Vec<BrowserPasswordSummary> =
            payload.entries.iter().map(VaultEntry::summary).collect();
        entries.sort_by(|left, right| {
            (
                left.origin.as_str(),
                left.username.as_str(),
                left.entry_id.as_str(),
            )
                .cmp(&(
                    right.origin.as_str(),
                    right.username.as_str(),
                    right.entry_id.as_str(),
                ))
        });
        Ok(entries)
    }

    /// Insert or update one credential keyed by `(origin, username)`.
    pub fn save(
        &self,
        request: &SaveBrowserPasswordRequest,
    ) -> BrowserResult<BrowserPasswordSummary> {
        let origin = normalize_origin(&request.origin)?;
        let username = request.username.trim();
        if username.is_empty() {
            return Err(BrowserError::InvalidRequest(
                "password username is empty".to_owned(),
            ));
        }
        if username.len() > 512 {
            return Err(BrowserError::InvalidRequest(
                "password username is too long".to_owned(),
            ));
        }
        if request.password.is_empty() {
            return Err(BrowserError::InvalidRequest(
                "password value is empty".to_owned(),
            ));
        }
        if request.password.len() > 4096 {
            return Err(BrowserError::InvalidRequest(
                "password value is too long".to_owned(),
            ));
        }
        if let Some(note) = &request.note
            && note.len() > 2048
        {
            return Err(BrowserError::InvalidRequest(
                "password note is too long".to_owned(),
            ));
        }
        let note = request
            .note
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let now = braid_core::now_ms();
        let mut payload = self.load_payload(true)?;
        let existing = payload
            .entries
            .iter_mut()
            .find(|entry| entry.origin == origin && entry.username == username);
        let summary = if let Some(entry) = existing {
            entry.password = request.password.clone();
            entry.note = note;
            entry.updated_at = now;
            entry.summary()
        } else {
            let entry = VaultEntry {
                entry_id: Uuid::now_v7().to_string(),
                origin,
                username: username.to_owned(),
                password: request.password.clone(),
                note,
                updated_at: now,
            };
            let summary = entry.summary();
            payload.entries.push(entry);
            summary
        };
        self.save_payload(&payload)?;
        Ok(summary)
    }

    /// Reveal one saved password for an explicit human request.
    pub fn reveal(&self, entry_id: &str) -> BrowserResult<RevealBrowserPasswordResponse> {
        let payload = self.load_payload(false)?;
        let entry = payload
            .entries
            .into_iter()
            .find(|entry| entry.entry_id == entry_id)
            .ok_or_else(|| BrowserError::NotFound(format!("browser password `{entry_id}`")))?;
        Ok(RevealBrowserPasswordResponse {
            entry_id: entry.entry_id,
            origin: entry.origin,
            username: entry.username,
            password: entry.password,
        })
    }

    /// Delete one saved password entry.
    pub fn delete(&self, entry_id: &str) -> BrowserResult<()> {
        let mut payload = self.load_payload(false)?;
        let before = payload.entries.len();
        payload.entries.retain(|entry| entry.entry_id != entry_id);
        if payload.entries.len() == before {
            return Err(BrowserError::NotFound(format!(
                "browser password `{entry_id}`"
            )));
        }
        self.save_payload(&payload)
    }

    fn load_payload(&self, create_key_if_missing: bool) -> BrowserResult<VaultPayload> {
        let vault_path = self.vault_path();
        let bytes = match std::fs::read(&vault_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if create_key_if_missing {
                    let _ = self.load_or_create_key()?;
                }
                return Ok(VaultPayload::default());
            }
            Err(error) => return Err(BrowserError::Io(error)),
        };
        let envelope: VaultEnvelope = serde_json::from_slice(&bytes)
            .map_err(|_| BrowserError::Internal("password vault file is corrupted".to_owned()))?;
        if envelope.version != VAULT_VERSION {
            return Err(BrowserError::Internal(format!(
                "unsupported password vault version {}",
                envelope.version
            )));
        }
        let nonce = hex::decode(&envelope.nonce)
            .map_err(|_| BrowserError::Internal("password vault nonce is corrupted".to_owned()))?;
        let ciphertext = hex::decode(&envelope.ciphertext).map_err(|_| {
            BrowserError::Internal("password vault ciphertext is corrupted".to_owned())
        })?;
        let mac = hex::decode(&envelope.mac)
            .map_err(|_| BrowserError::Internal("password vault MAC is corrupted".to_owned()))?;
        if nonce.len() != NONCE_LEN || mac.len() != MAC_LEN {
            return Err(BrowserError::Internal(
                "password vault envelope is corrupted".to_owned(),
            ));
        }
        let key = self.load_existing_key()?;
        let derived = derive_keys(&key);
        let expected_mac = compute_mac(&derived.mac_key, &nonce, &ciphertext);
        if !constant_time_eq(&expected_mac, &mac) {
            return Err(BrowserError::Internal(
                "password vault authentication failed".to_owned(),
            ));
        }
        let plaintext = xor_keystream(&derived.enc_key, &nonce, &ciphertext);
        serde_json::from_slice(&plaintext)
            .map_err(|_| BrowserError::Internal("password vault payload is corrupted".to_owned()))
    }

    fn save_payload(&self, payload: &VaultPayload) -> BrowserResult<()> {
        let plaintext = serde_json::to_vec(payload)?;
        let key = self.load_or_create_key()?;
        let derived = derive_keys(&key);
        let mut nonce = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce);
        let ciphertext = xor_keystream(&derived.enc_key, &nonce, &plaintext);
        let mac = compute_mac(&derived.mac_key, &nonce, &ciphertext);
        let envelope = VaultEnvelope {
            version: VAULT_VERSION,
            nonce: hex::encode(nonce),
            ciphertext: hex::encode(&ciphertext),
            mac: hex::encode(mac),
        };
        let bytes = serde_json::to_vec_pretty(&envelope)?;
        ensure_private_dir(&self.profile_dir)?;
        write_private_atomic(&self.vault_path(), &bytes)
    }

    fn load_existing_key(&self) -> BrowserResult<[u8; KEY_LEN]> {
        let path = self.key_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(BrowserError::Internal(
                    "password vault key is missing".to_owned(),
                ));
            }
            Err(error) => return Err(BrowserError::Io(error)),
        };
        let key: [u8; KEY_LEN] = bytes
            .as_slice()
            .try_into()
            .map_err(|_| BrowserError::Internal("password vault key is corrupted".to_owned()))?;
        Ok(key)
    }

    fn load_or_create_key(&self) -> BrowserResult<[u8; KEY_LEN]> {
        let path = self.key_path();
        match std::fs::read(&path) {
            Ok(bytes) => bytes
                .as_slice()
                .try_into()
                .map_err(|_| BrowserError::Internal("password vault key is corrupted".to_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut key = [0u8; KEY_LEN];
                rand::rng().fill_bytes(&mut key);
                if let Some(parent) = path.parent() {
                    ensure_private_dir(parent)?;
                }
                write_private_atomic(&path, &key)?;
                Ok(key)
            }
            Err(error) => Err(BrowserError::Io(error)),
        }
    }
}

/// Location of the vault key file for one profile directory, kept outside it.
pub fn vault_key_path(profile_dir: &Path) -> PathBuf {
    let digest = Sha256::digest(profile_dir.to_string_lossy().as_bytes());
    let parent = profile_dir.parent().unwrap_or(profile_dir);
    parent
        .join(VAULT_KEY_DIR)
        .join(format!("{}.key", hex::encode(&digest[..16])))
}

fn normalize_origin(raw: &str) -> BrowserResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BrowserError::InvalidRequest(
            "password origin is empty".to_owned(),
        ));
    }
    if trimmed.len() > 2048 {
        return Err(BrowserError::InvalidRequest(
            "password origin is too long".to_owned(),
        ));
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| {
        BrowserError::InvalidRequest("password origin must be a valid URL".to_owned())
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(BrowserError::InvalidRequest(
            "password origin must use http or https".to_owned(),
        ));
    }
    Ok(parsed.origin().ascii_serialization())
}

fn ensure_private_dir(dir: &Path) -> BrowserResult<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(dir)?.permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(dir, permissions)?;
    }
    Ok(())
}

fn write_private_atomic(path: &Path, bytes: &[u8]) -> BrowserResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| BrowserError::Internal("vault path has no parent directory".to_owned()))?;
    ensure_private_dir(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("vault");
    let tmp = parent.join(format!(".{file_name}.tmp"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&tmp)?.permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(&tmp, permissions)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

struct DerivedKeys {
    enc_key: [u8; 32],
    mac_key: [u8; 32],
}

fn derive_keys(key: &[u8; KEY_LEN]) -> DerivedKeys {
    DerivedKeys {
        enc_key: hmac_sha256(key, b"braid-password-vault-enc-v1"),
        mac_key: hmac_sha256(key, b"braid-password-vault-mac-v1"),
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        inner_pad[index] ^= key_block[index];
        outer_pad[index] ^= key_block[index];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(data);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_digest);
    outer.finalize().into()
}

fn xor_keystream(key: &[u8; 32], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    for chunk in data.chunks(32) {
        let mut message = Vec::with_capacity(nonce.len() + 4);
        message.extend_from_slice(nonce);
        message.extend_from_slice(&counter.to_be_bytes());
        let block = hmac_sha256(key, &message);
        out.extend(
            chunk
                .iter()
                .zip(block.iter())
                .map(|(byte, mask)| byte ^ mask),
        );
        counter = counter.wrapping_add(1);
    }
    out
}

fn compute_mac(mac_key: &[u8; 32], nonce: &[u8], ciphertext: &[u8]) -> [u8; 32] {
    let mut message = Vec::with_capacity(8 + nonce.len() + ciphertext.len());
    message.extend_from_slice(b"braid-v1");
    message.extend_from_slice(nonce);
    message.extend_from_slice(ciphertext);
    hmac_sha256(mac_key, &message)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_request(origin: &str, username: &str, password: &str) -> SaveBrowserPasswordRequest {
        SaveBrowserPasswordRequest {
            origin: origin.to_owned(),
            username: username.to_owned(),
            password: password.to_owned(),
            note: Some("work".to_owned()),
        }
    }

    #[test]
    fn save_list_reveal_upsert_and_delete_without_plaintext_on_disk() {
        let dir = tempfile::tempdir().expect("temp dir");
        let profile = dir.path().join("space-profile");
        let vault = PasswordVault::new(&profile);

        let saved = vault
            .save(&save_request(
                "https://example.com/login",
                "alice",
                "s3cret-pass",
            ))
            .expect("save password");
        assert_eq!(saved.origin, "https://example.com");
        assert_eq!(saved.username, "alice");

        let listed = vault.list().expect("list passwords");
        assert_eq!(listed.len(), 1);
        let summary_json = serde_json::to_string(&listed).expect("summary json");
        assert!(!summary_json.contains("s3cret-pass"));
        assert!(summary_json.contains("\"origin\":\"https://example.com\""));

        let vault_bytes = std::fs::read(vault.vault_path()).expect("vault bytes");
        let vault_text = String::from_utf8_lossy(&vault_bytes);
        assert!(!vault_text.contains("s3cret-pass"));
        assert!(!vault_text.contains("alice"));
        assert!(!vault_text.contains("example.com"));

        // Key lives outside the profile directory with 0600 permissions.
        let key_path = vault.key_path();
        assert!(!key_path.starts_with(&profile));
        assert!(key_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let vault_mode = std::fs::metadata(vault.vault_path())
                .expect("vault metadata")
                .permissions()
                .mode()
                & 0o777;
            let key_mode = std::fs::metadata(&key_path)
                .expect("key metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(vault_mode, 0o600);
            assert_eq!(key_mode, 0o600);
        }

        let revealed = vault.reveal(&saved.entry_id).expect("reveal");
        assert_eq!(revealed.password, "s3cret-pass");

        let updated = vault
            .save(&save_request("https://example.com", "alice", "new-pass"))
            .expect("upsert");
        assert_eq!(updated.entry_id, saved.entry_id);
        assert_eq!(vault.list().expect("list").len(), 1);
        assert_eq!(
            vault.reveal(&saved.entry_id).expect("reveal").password,
            "new-pass"
        );

        vault.delete(&saved.entry_id).expect("delete");
        assert!(vault.list().expect("list").is_empty());
        assert!(matches!(
            vault.reveal(&saved.entry_id),
            Err(BrowserError::NotFound(_))
        ));
    }

    #[test]
    fn tampered_ciphertext_or_mac_fails_closed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vault = PasswordVault::new(dir.path().join("profile"));
        let saved = vault
            .save(&save_request("https://example.com", "alice", "secret"))
            .expect("save");
        let original = std::fs::read_to_string(vault.vault_path()).expect("vault text");
        let mut envelope: VaultEnvelope = serde_json::from_str(&original).expect("envelope");

        let mut ciphertext = hex::decode(&envelope.ciphertext).expect("hex");
        ciphertext[0] ^= 0x01;
        envelope.ciphertext = hex::encode(ciphertext);
        std::fs::write(
            vault.vault_path(),
            serde_json::to_vec(&envelope).expect("json"),
        )
        .expect("write tampered vault");
        assert!(vault.list().is_err());
        assert!(vault.reveal(&saved.entry_id).is_err());

        let mut envelope: VaultEnvelope = serde_json::from_str(&original).expect("envelope");
        let mut mac = hex::decode(&envelope.mac).expect("hex");
        mac[0] ^= 0x01;
        envelope.mac = hex::encode(mac);
        std::fs::write(
            vault.vault_path(),
            serde_json::to_vec(&envelope).expect("json"),
        )
        .expect("write tampered vault");
        assert!(vault.list().is_err());
    }

    #[test]
    fn corrupted_key_fails_closed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vault = PasswordVault::new(dir.path().join("profile"));
        vault
            .save(&save_request("https://example.com", "alice", "secret"))
            .expect("save");
        std::fs::write(vault.key_path(), b"short-key").expect("corrupt key");
        let error = vault.list().expect_err("corrupted key must fail");
        assert!(error.to_string().contains("key is corrupted"));
    }

    #[test]
    fn rejects_invalid_origins_and_empty_credentials() {
        let dir = tempfile::tempdir().expect("temp dir");
        let vault = PasswordVault::new(dir.path().join("profile"));
        assert!(vault.save(&save_request("", "alice", "secret")).is_err());
        assert!(
            vault
                .save(&save_request("javascript:alert(1)", "alice", "secret"))
                .is_err()
        );
        assert!(
            vault
                .save(&save_request("https://example.com", "", "secret"))
                .is_err()
        );
        assert!(
            vault
                .save(&save_request("https://example.com", "alice", ""))
                .is_err()
        );
    }
}
