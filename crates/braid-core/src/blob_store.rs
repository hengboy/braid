//! Content-addressed blob storage for attachments and spilled tool output.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncWriteExt, BufWriter};
use uuid::Uuid;

use crate::error::CoreError;

/// Staging files of appenders that are still writing their blob.
///
/// Cleanup runs from any `BlobStore` handle over the same directory, so the registry is shared by
/// staging path rather than by store instance; an active turn's staging file is never collected
/// no matter how long the turn stays silent.
static ACTIVE_STAGING: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn active_staging() -> &'static Mutex<HashSet<PathBuf>> {
    ACTIVE_STAGING.get_or_init(|| Mutex::new(HashSet::new()))
}

fn staging_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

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
        self.put_with_logical(bytes, bytes.len()).await
    }

    /// Store `bytes` while attributing `logical_bytes` of new content to the write.
    ///
    /// Rewriting a growing chain or recomposing a spilled answer writes the whole blob again while
    /// only a small part is new, so the amplification ratio compares the bytes written with the
    /// logical payload counted here.
    pub async fn put_with_logical(
        &self,
        bytes: &[u8],
        logical_bytes: usize,
    ) -> Result<String, CoreError> {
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
        crate::metrics::global().record_blob_write(
            u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            u64::try_from(logical_bytes).unwrap_or(u64::MAX),
        );
        if let Err(error) = tokio::fs::rename(&temp, &path).await {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(error.into());
        }
        Ok(sha256)
    }

    /// Start an incremental append into a private `.staging/` file.
    ///
    /// The digest is computed while bytes arrive and becomes the final blob name only when
    /// [`BlobAppender::seal`] syncs and atomically renames the staging file, so streaming never
    /// reads back or rewrites earlier output.
    pub async fn begin_append(&self) -> Result<BlobAppender, CoreError> {
        ensure_private_dir(&self.dir).await?;
        let staging_dir = self.dir.join(".staging");
        ensure_private_dir(&staging_dir).await?;
        let staging_path = staging_dir.join(format!("{}.part", Uuid::now_v7()));
        let file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&staging_path)
            .await?;
        let registry_key = staging_key(&staging_path);
        active_staging()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(registry_key.clone());
        Ok(BlobAppender {
            store: self.clone(),
            staging_path,
            registry_key,
            writer: Some(BufWriter::with_capacity(64 * 1024, file)),
            hasher: Sha256::new(),
            len: 0,
            bytes_written: 0,
            completed: false,
        })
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

    /// Remove `.tmp-*` and abandoned `.staging/` files once older than `max_age_ms`.
    pub fn purge_stale_temp_files(&self, max_age_ms: i64) -> Result<u64, CoreError> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut removed = 0u64;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with('.') || !name.contains(".tmp-") {
                continue;
            }
            if remove_stale(entry.path(), max_age_ms)? {
                removed += 1;
            }
        }
        removed += self.purge_staging(max_age_ms)?;
        Ok(removed)
    }

    /// Remove `.staging/` files older than `max_age_ms`, skipping active append sessions.
    ///
    /// An appender registers its staging path for its whole lifetime, so a long-running turn that
    /// stays silent past the grace window keeps its file while an abandoned one becomes collectable.
    pub fn purge_staging(&self, max_age_ms: i64) -> Result<u64, CoreError> {
        let staging_dir = self.dir.join(".staging");
        let entries = match std::fs::read_dir(&staging_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let active = active_staging()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let mut removed = 0u64;
        for entry in entries {
            let entry = entry?;
            if !entry
                .file_type()
                .map(|kind| kind.is_file())
                .unwrap_or(false)
            {
                continue;
            }
            let path = entry.path();
            if active.contains(&staging_key(&path)) {
                continue;
            }
            if remove_stale(path, max_age_ms)? {
                removed += 1;
            }
        }
        Ok(removed)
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

/// Incremental writer of one content-addressed blob.
///
/// Bytes are appended to a private staging file while a running SHA-256 hasher tracks the digest.
/// [`Self::seal`] flushes and syncs that file, then atomically publishes it under the digest name.
pub struct BlobAppender {
    store: BlobStore,
    staging_path: PathBuf,
    registry_key: PathBuf,
    writer: Option<BufWriter<tokio::fs::File>>,
    hasher: Sha256,
    len: u64,
    bytes_written: u64,
    completed: bool,
}

impl BlobAppender {
    /// Append bytes to the staging file and fold them into the running digest.
    pub async fn append(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if bytes.is_empty() {
            return Ok(());
        }
        let Some(writer) = self.writer.as_mut() else {
            return Err(CoreError::InvalidState(
                "blob appender is already sealed".to_owned(),
            ));
        };
        writer.write_all(bytes).await?;
        self.hasher.update(bytes);
        self.len = self.len.saturating_add(bytes.len() as u64);
        self.bytes_written = self.bytes_written.saturating_add(bytes.len() as u64);
        let bytes = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        crate::metrics::global().record_blob_write(bytes, bytes);
        Ok(())
    }

    /// Flush, sync and atomically rename the staging file to its digest name.
    pub async fn seal(mut self) -> Result<String, CoreError> {
        let mut writer = self
            .writer
            .take()
            .ok_or_else(|| CoreError::InvalidState("blob appender is already sealed".to_owned()))?;
        writer.flush().await?;
        writer.get_ref().sync_data().await?;
        drop(writer);

        let digest = hex::encode(self.hasher.clone().finalize());
        let destination = self.store.path_for(&digest)?;
        if tokio::fs::try_exists(&destination).await? {
            remove_if_present(&self.staging_path).await?;
        } else if let Err(error) = tokio::fs::rename(&self.staging_path, &destination).await {
            if tokio::fs::try_exists(&destination).await.unwrap_or(false) {
                remove_if_present(&self.staging_path).await?;
            } else {
                return Err(error.into());
            }
        }
        self.completed = true;
        active_staging()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.registry_key);
        Ok(digest)
    }

    /// Bytes appended so far.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether nothing has been appended yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Total bytes handed to [`Self::append`], used to measure write amplification.
    pub fn bytes_written(&self) -> u64 {
        self.bytes_written
    }

    /// Path of the private staging file.
    pub fn staging_path(&self) -> &Path {
        &self.staging_path
    }
}

impl Drop for BlobAppender {
    fn drop(&mut self) {
        active_staging()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.registry_key);
        if !self.completed {
            let _ = std::fs::remove_file(&self.staging_path);
        }
    }
}

fn remove_stale(path: PathBuf, max_age_ms: i64) -> Result<bool, CoreError> {
    let Ok(metadata) = std::fs::metadata(&path) else {
        return Ok(false);
    };
    let Ok(modified) = metadata.modified() else {
        return Ok(false);
    };
    let Ok(age) = modified.elapsed() else {
        return Ok(false);
    };
    if (age.as_millis() as i64) < max_age_ms {
        return Ok(false);
    }
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

async fn remove_if_present(path: &Path) -> Result<(), CoreError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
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
