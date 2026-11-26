//! Content-addressed blob storage for attachments and spilled tool output.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::CoreError;

/// A directory of immutable files named by the lowercase SHA-256 hex digest of their content.
///
/// Storing content by digest makes writes idempotent: identical bytes always resolve to the same
/// path, so a repeated upload is deduplicated instead of creating a second copy. The directory is
/// created on first write with owner-only permissions and file names are validated before any
/// filesystem access, so a caller-supplied digest can never escape the directory.
#[derive(Clone, Debug)]
pub struct BlobStore {
    dir: PathBuf,
}

impl BlobStore {
    /// Create a store rooted at `dir`; the directory is created lazily on the first write.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Root directory holding every blob of this store.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Resolve the path of a blob, rejecting anything that is not a SHA-256 hex digest.
    ///
    /// Validation happens before touching the filesystem, so malformed input such as `../x` can
    /// never reach a directory lookup.
    pub fn path_for(&self, sha256: &str) -> Result<PathBuf, CoreError> {
        if !is_sha256_hex(sha256) {
            return Err(CoreError::InvalidHash);
        }
        Ok(self.dir.join(sha256))
    }

    /// Store `bytes` and return their digest, reusing an existing blob when already present.
    pub async fn put(&self, bytes: &[u8]) -> Result<String, CoreError> {
        let sha256 = hex::encode(Sha256::digest(bytes));
        let path = self.path_for(&sha256)?;
        if tokio::fs::try_exists(&path).await? {
            return Ok(sha256);
        }

        ensure_private_dir(&self.dir).await?;
        let temp = self.dir.join(format!(".{sha256}.tmp-{}", Uuid::now_v7()));
        if let Err(error) = tokio::fs::write(&temp, bytes).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(error.into());
        }
        if let Err(error) = tokio::fs::rename(&temp, &path).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(error.into());
        }
        Ok(sha256)
    }

    /// Read a blob by digest.
    pub async fn get(&self, sha256: &str) -> Result<Vec<u8>, CoreError> {
        let path = self.path_for(sha256)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => Ok(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(CoreError::NotFound),
            Err(error) => Err(error.into()),
        }
    }

    /// Delete one blob, reporting whether a file was actually removed.
    ///
    /// A digest that is already absent is not an error: reference counting runs concurrently with
    /// uploads, so "nothing to delete" is the expected steady state.
    pub async fn remove(&self, sha256: &str) -> Result<bool, CoreError> {
        let path = self.path_for(sha256)?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Digests of every blob currently stored, used by reference-counted cleanup.
    ///
    /// A missing directory means the store has never written anything, so the list is empty; the
    /// returned names are validated digests, which keeps a stray file out of any deletion decision.
    pub fn digests(&self) -> Result<Vec<String>, CoreError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut digests = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if is_sha256_hex(name) {
                digests.push(name.to_string());
            }
        }
        Ok(digests)
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

async fn ensure_private_dir(dir: &Path) -> Result<(), CoreError> {
    tokio::fs::create_dir_all(dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}
