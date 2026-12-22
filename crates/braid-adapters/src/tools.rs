//! Installation of ACP registry tools from a manifest or a local archive.
//!
//! An install is content addressed: the digest string must be sixty-four lowercase hexadecimal
//! characters and the SHA-256 of the downloaded bytes must equal it before a single archive entry
//! is touched. Extraction happens inside a hidden staging directory under the tools root, every
//! entry name and link target is confined to that root, and the staging directory is atomically
//! renamed to `<tools_root>/<id>` only after the whole archive verified and extracted. A failed
//! install therefore never leaves a partially written tool or a file outside its destination, and a
//! replacement keeps the previous install as a backup until the swap succeeds.

use std::ffi::OsStr;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// File holding the identifying metadata of one installed tool.
const METADATA_FILE: &str = ".braid-tool.json";

/// Prefix of the hidden directory an archive extracts into before it is renamed into place.
const STAGING_PREFIX: &str = ".braid-staging-";

/// Prefix of the hidden directory the previous install moves to during an atomic swap.
const BACKUP_PREFIX: &str = ".braid-backup-";

/// How many leading digest characters name a version for a locally installed archive.
const LOCAL_VERSION_DIGEST_CHARS: usize = 12;

/// Largest manifest document accepted from its location.
const MANIFEST_MAX_BYTES: usize = 1024 * 1024;

/// Largest archive accepted from its location.
const ARCHIVE_MAX_BYTES: usize = 512 * 1024 * 1024;

/// Ceiling on the total uncompressed bytes extracted from one archive.
const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;

/// Ceiling on the number of archive entries processed.
const MAX_ARCHIVE_ENTRIES: usize = 10_000;

/// Maximum allowed ratio of extracted bytes to compressed archive bytes.
const MAX_COMPRESSION_RATIO: u64 = 100;

/// Largest link target read out of an archive entry.
const MAX_LINK_TARGET_BYTES: u64 = 4096;

/// Wall-clock bound on one manifest or archive fetch.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// The registry manifest listing every installable tool.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ToolManifest {
    pub tools: Vec<ToolEntry>,
}

/// One installable tool as the registry declares it.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ToolEntry {
    pub id: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
}

/// A tool directory that currently exists under the tools root.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct InstalledTool {
    pub id: String,
    pub version: String,
    pub path: PathBuf,
}

/// Metadata persisted beside an installed tool so a later [`list`] can report it.
#[derive(Debug, Clone, Deserialize, Serialize)]
struct ToolMetadata {
    id: String,
    version: String,
}

/// Why an install, listing or removal did not complete.
#[derive(Debug, thiserror::Error)]
pub enum ToolsError {
    #[error("tool `{id}` is not present in the manifest or the tools directory")]
    NotFound { id: String },
    #[error("tool id `{id}` is not a single safe path component")]
    InvalidId { id: String },
    #[error("digest `{digest}` is not 64 lowercase hexadecimal characters")]
    InvalidDigest { digest: String },
    #[error("archive digest is {actual}, but the manifest declared {expected}")]
    DigestMismatch { expected: String, actual: String },
    #[error("archive is neither a gzip-compressed tar nor a zip file")]
    UnsupportedArchive,
    #[error("archive entry `{entry}` is absolute or leaves the destination directory")]
    UnsafeEntry { entry: String },
    #[error("archive entry `{entry}` links to `{target}`, which leaves the destination directory")]
    UnsafeLink { entry: String, target: String },
    #[error("archive entry `{entry}` has an unsupported type")]
    UnsupportedEntry { entry: String },
    #[error("fetching `{location}` returned HTTP status {status}")]
    HttpStatus { location: String, status: u16 },
    #[error("fetching `{location}` failed: {source}")]
    Fetch {
        location: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("fetching `{location}` exceeded the {timeout_secs}-second timeout")]
    FetchTimeout { location: String, timeout_secs: u64 },
    #[error("`{location}` is larger than the {limit}-byte limit")]
    ResponseTooLarge { location: String, limit: usize },
    #[error("archive extraction exceeds the {limit}-byte total size limit")]
    ExtractedTooLarge { limit: u64 },
    #[error("archive contains more than {limit} entries")]
    TooManyEntries { limit: usize },
    #[error("archive exceeds the {limit}:1 compression ratio limit")]
    CompressionRatioExceeded { limit: u64 },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
}

/// Runs one blocking install task off the async executor.
async fn run_blocking<T, F>(task: F) -> Result<T, ToolsError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ToolsError> + Send + 'static,
{
    tokio::task::spawn_blocking(task).await.map_err(|error| {
        ToolsError::Io(std::io::Error::other(format!("tool task failed: {error}")))
    })?
}

/// Installs the manifest entry with `id`, verifying the archive digest the entry declares.
///
/// `manifest_location` and the entry `url` are either an `http(s)://` URL, a `file://` URL or a
/// filesystem path.
pub async fn install_from_manifest(
    manifest_location: &str,
    id: &str,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    install_from_manifest_inner(manifest_location, id, tools_dir, None).await
}

/// Installs from a manifest while routing HTTP fetches through the host proxy relay.
pub async fn install_from_manifest_with_proxy(
    manifest_location: &str,
    id: &str,
    tools_dir: &Path,
    proxy: &braid_core::proxy::ProxyRuntime,
) -> Result<InstalledTool, ToolsError> {
    install_from_manifest_inner(manifest_location, id, tools_dir, Some(proxy)).await
}

async fn install_from_manifest_inner(
    manifest_location: &str,
    id: &str,
    tools_dir: &Path,
    proxy: Option<&braid_core::proxy::ProxyRuntime>,
) -> Result<InstalledTool, ToolsError> {
    let manifest_bytes = fetch(manifest_location, MANIFEST_MAX_BYTES, proxy).await?;
    let manifest: ToolManifest = serde_json::from_slice(&manifest_bytes)?;
    let entry = manifest
        .tools
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| ToolsError::NotFound { id: id.to_owned() })?;
    let archive = fetch(&entry.url, ARCHIVE_MAX_BYTES, proxy).await?;
    let sha256 = entry.sha256;
    let id = entry.id;
    let version = entry.version;
    let tools_dir = tools_dir.to_path_buf();
    run_blocking(move || install_archive_bytes(&archive, &sha256, &id, Some(&version), &tools_dir))
        .await
}

/// Installs a local archive whose SHA-256 digest the caller already knows.
///
/// The installed version is derived from the verified digest, so repeating the same archive
/// produces the same version. The file is hashed while streaming and extracted straight from the
/// file instead of being loaded into memory.
pub async fn install_from_file(
    archive: &Path,
    sha256: &str,
    id: &str,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    validate_digest(sha256)?;
    validate_id(id)?;
    let archive = archive.to_path_buf();
    let sha256 = sha256.to_owned();
    let id = id.to_owned();
    let tools_dir = tools_dir.to_path_buf();
    run_blocking(move || install_file_blocking(&archive, &sha256, &id, &tools_dir)).await
}

/// Lists every installed tool in stable id order.
pub fn list(tools_dir: &Path) -> Result<Vec<InstalledTool>, ToolsError> {
    let entries = match std::fs::read_dir(tools_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut tools = Vec::new();
    for entry in entries {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            continue;
        };
        // Hidden directories are staging leftovers or host bookkeeping, never installs.
        if name.starts_with('.') || !path.is_dir() {
            continue;
        }
        let Ok(bytes) = std::fs::read(path.join(METADATA_FILE)) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<ToolMetadata>(&bytes) else {
            continue;
        };
        tools.push(InstalledTool {
            id: metadata.id,
            version: metadata.version,
            path,
        });
    }
    tools.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(tools)
}

/// Removes the installed tool with `id`.
pub fn remove(tools_dir: &Path, id: &str) -> Result<(), ToolsError> {
    validate_id(id)?;
    let path = tools_dir.join(id);
    if !path.join(METADATA_FILE).is_file() {
        return Err(ToolsError::NotFound { id: id.to_owned() });
    }
    remove_path(&path)
}

/// Verifies an in-memory archive and moves it into `<tools_dir>/<id>`.
fn install_archive_bytes(
    bytes: &[u8],
    sha256: &str,
    id: &str,
    version: Option<&str>,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    validate_digest(sha256)?;
    validate_id(id)?;
    let actual = sha256_hex_reader(&mut Cursor::new(bytes))?;
    if actual != sha256 {
        return Err(ToolsError::DigestMismatch {
            expected: sha256.to_owned(),
            actual,
        });
    }
    let version = match version {
        Some(version) => version.to_owned(),
        None => format!("local-{}", &actual[..LOCAL_VERSION_DIGEST_CHARS]),
    };
    let format = ArchiveFormat::detect(bytes)?;
    install_format(
        format,
        Cursor::new(bytes),
        bytes.len() as u64,
        id,
        &version,
        tools_dir,
    )
}

/// Verifies a local archive file streaming and extracts straight from the file handle.
fn install_file_blocking(
    archive: &Path,
    sha256: &str,
    id: &str,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    let metadata = std::fs::metadata(archive)?;
    if metadata.len() > ARCHIVE_MAX_BYTES as u64 {
        return Err(ToolsError::ResponseTooLarge {
            location: archive.display().to_string(),
            limit: ARCHIVE_MAX_BYTES,
        });
    }
    let file = std::fs::File::open(archive)?;
    let mut reader = std::io::BufReader::new(file);
    let actual = sha256_hex_reader(&mut reader)?;
    if actual != sha256 {
        return Err(ToolsError::DigestMismatch {
            expected: sha256.to_owned(),
            actual,
        });
    }
    let version = format!("local-{}", &actual[..LOCAL_VERSION_DIGEST_CHARS]);
    reader.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; 2];
    let read = read_header(&mut reader, &mut header)?;
    reader.seek(SeekFrom::Start(0))?;
    let format = ArchiveFormat::detect(&header[..read])?;
    install_format(format, reader, metadata.len(), id, &version, tools_dir)
}

fn read_header<R: Read>(reader: &mut R, header: &mut [u8; 2]) -> Result<usize, ToolsError> {
    let mut filled = 0;
    while filled < header.len() {
        let read = reader.read(&mut header[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}

/// Extracts one archive into a staging directory and swaps it into `<tools_dir>/<id>`.
fn install_format<R: Read + Seek>(
    format: ArchiveFormat,
    reader: R,
    compressed_len: u64,
    id: &str,
    version: &str,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    std::fs::create_dir_all(tools_dir)?;
    let mut staging = StagingDir::create(tools_dir)?;
    format.extract_from(reader, compressed_len, &staging.path)?;
    let metadata = serde_json::to_vec(&ToolMetadata {
        id: id.to_owned(),
        version: version.to_owned(),
    })?;
    std::fs::write(staging.path.join(METADATA_FILE), metadata)?;

    let destination = tools_dir.join(id);
    replace_directory(&staging.path, &destination, tools_dir)?;
    staging.keep = true;
    Ok(InstalledTool {
        id: id.to_owned(),
        version: version.to_owned(),
        path: destination,
    })
}

/// Atomically replaces `destination` with `staging`, keeping the previous install as a backup
/// until the new directory is in place.
fn replace_directory(
    staging: &Path,
    destination: &Path,
    tools_dir: &Path,
) -> Result<(), ToolsError> {
    let backup = if destination.exists() {
        let name = destination
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("tool");
        let backup = tools_dir.join(format!("{BACKUP_PREFIX}{name}-{}", uuid::Uuid::now_v7()));
        std::fs::rename(destination, &backup)?;
        Some(backup)
    } else {
        None
    };
    if let Err(error) = std::fs::rename(staging, destination) {
        if let Some(backup) = backup.as_ref()
            && let Err(restore_error) = std::fs::rename(backup, destination)
        {
            tracing::warn!(
                %restore_error,
                backup = %backup.display(),
                "restoring the previous tool install failed"
            );
        }
        return Err(error.into());
    }
    if let Some(backup) = backup {
        let _ = remove_path(&backup);
    }
    Ok(())
}

/// A hidden extraction root that removes itself unless it was renamed into place.
struct StagingDir {
    path: PathBuf,
    keep: bool,
}

impl StagingDir {
    fn create(tools_dir: &Path) -> Result<Self, ToolsError> {
        let path = tools_dir.join(format!("{STAGING_PREFIX}{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&path)?;
        Ok(Self { path, keep: false })
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Which container the archive bytes use.
enum ArchiveFormat {
    TarGz,
    Zip,
}

impl ArchiveFormat {
    fn detect(bytes: &[u8]) -> Result<Self, ToolsError> {
        match bytes {
            [0x1f, 0x8b, ..] => Ok(Self::TarGz),
            [b'P', b'K', ..] => Ok(Self::Zip),
            _ => Err(ToolsError::UnsupportedArchive),
        }
    }

    fn extract_from<R: Read + Seek>(
        &self,
        reader: R,
        compressed_len: u64,
        root: &Path,
    ) -> Result<(), ToolsError> {
        match self {
            Self::TarGz => extract_tar_gz(reader, compressed_len, root),
            Self::Zip => extract_zip(reader, compressed_len, root),
        }
    }
}

/// Tracks the extracted byte and entry budgets of one archive.
struct ExtractionBudget {
    extracted: u64,
    entries: usize,
    compressed_len: u64,
}

impl ExtractionBudget {
    fn new(compressed_len: u64) -> Self {
        Self {
            extracted: 0,
            entries: 0,
            compressed_len,
        }
    }

    fn count_entry(&mut self) -> Result<(), ToolsError> {
        self.entries += 1;
        if self.entries > MAX_ARCHIVE_ENTRIES {
            return Err(ToolsError::TooManyEntries {
                limit: MAX_ARCHIVE_ENTRIES,
            });
        }
        Ok(())
    }

    fn add_bytes(&mut self, bytes: u64) -> Result<(), ToolsError> {
        self.extracted = self.extracted.saturating_add(bytes);
        if self.extracted > MAX_EXTRACTED_BYTES {
            return Err(ToolsError::ExtractedTooLarge {
                limit: MAX_EXTRACTED_BYTES,
            });
        }
        if exceeds_compression_ratio(self.extracted, self.compressed_len) {
            return Err(ToolsError::CompressionRatioExceeded {
                limit: MAX_COMPRESSION_RATIO,
            });
        }
        Ok(())
    }
}

fn exceeds_compression_ratio(uncompressed: u64, compressed: u64) -> bool {
    uncompressed > 0 && uncompressed > compressed.saturating_mul(MAX_COMPRESSION_RATIO)
}

fn extract_tar_gz<R: Read>(reader: R, compressed_len: u64, root: &Path) -> Result<(), ToolsError> {
    let decoder = flate2::read::GzDecoder::new(reader);
    let mut archive = tar::Archive::new(decoder);
    let mut budget = ExtractionBudget::new(compressed_len);
    for entry in archive.entries()? {
        let mut entry = entry?;
        budget.count_entry()?;
        let entry_path = entry.path()?.into_owned();
        let relative = safe_relative(&entry_path)?;
        let entry_type = entry.header().entry_type();
        let destination = root.join(&relative);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&destination)?;
        } else if entry_type.is_file() {
            create_parent(&destination)?;
            copy_with_budget(&mut entry, &destination, &mut budget)?;
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                set_mode(&destination, mode);
            }
        } else if entry_type.is_symlink() {
            let target = entry.link_name()?.ok_or_else(|| ToolsError::UnsafeEntry {
                entry: entry_path.display().to_string(),
            })?;
            create_symlink(root, &relative, &entry_path, &target)?;
        } else if entry_type.is_hard_link() {
            let target = entry.link_name()?.ok_or_else(|| ToolsError::UnsafeEntry {
                entry: entry_path.display().to_string(),
            })?;
            let resolved = link_target_within_root(&relative, &entry_path, &target)?;
            create_parent(&destination)?;
            std::fs::hard_link(root.join(resolved), &destination)?;
        } else {
            return Err(ToolsError::UnsupportedEntry {
                entry: entry_path.display().to_string(),
            });
        }
    }
    Ok(())
}

fn extract_zip<R: Read + Seek>(
    reader: R,
    compressed_len: u64,
    root: &Path,
) -> Result<(), ToolsError> {
    let mut archive = zip::ZipArchive::new(reader)?;
    let mut budget = ExtractionBudget::new(compressed_len);
    for index in 0..archive.len() {
        budget.count_entry()?;
        let mut file = archive.by_index(index)?;
        let name = file.name().map_err(|error| ToolsError::UnsupportedEntry {
            entry: error.to_string(),
        })?;
        let entry_path = PathBuf::from(name.as_ref());
        let relative = safe_relative(&entry_path)?;
        let destination = root.join(&relative);
        if file.is_dir() {
            std::fs::create_dir_all(&destination)?;
            continue;
        }
        if file.is_symlink() {
            if file.size() > MAX_LINK_TARGET_BYTES {
                return Err(ToolsError::UnsafeEntry {
                    entry: entry_path.display().to_string(),
                });
            }
            let mut target = String::new();
            (&mut file)
                .take(MAX_LINK_TARGET_BYTES)
                .read_to_string(&mut target)?;
            create_symlink(root, &relative, &entry_path, Path::new(&target))?;
            continue;
        }
        if exceeds_compression_ratio(file.size(), file.compressed_size()) {
            return Err(ToolsError::CompressionRatioExceeded {
                limit: MAX_COMPRESSION_RATIO,
            });
        }
        create_parent(&destination)?;
        copy_with_budget(&mut file, &destination, &mut budget)?;
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            set_mode(&destination, mode);
        }
    }
    Ok(())
}

fn copy_with_budget<R: Read>(
    reader: &mut R,
    destination: &Path,
    budget: &mut ExtractionBudget,
) -> Result<(), ToolsError> {
    let mut output = std::fs::File::create(destination)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        budget.add_bytes(read as u64)?;
        output.write_all(&buffer[..read])?;
    }
    output.flush()?;
    Ok(())
}

/// Rejects absolute names, `..`, and any other component that is not a plain file name.
fn safe_relative(path: &Path) -> Result<PathBuf, ToolsError> {
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => relative.push(part),
            _ => {
                return Err(ToolsError::UnsafeEntry {
                    entry: path.display().to_string(),
                });
            }
        }
    }
    if relative.as_os_str().is_empty() {
        return Err(ToolsError::UnsafeEntry {
            entry: path.display().to_string(),
        });
    }
    Ok(relative)
}

/// Resolves a link target relative to the entry's own directory and keeps it inside the root.
///
/// This is a lexical check on the archive names, so it never touches the filesystem and cannot be
/// fooled by a link that points at another link.
fn link_target_within_root(
    relative: &Path,
    entry_path: &Path,
    target: &Path,
) -> Result<PathBuf, ToolsError> {
    let unsafe_link = || ToolsError::UnsafeLink {
        entry: entry_path.display().to_string(),
        target: target.display().to_string(),
    };
    if target.as_os_str().is_empty() || target.is_absolute() {
        return Err(unsafe_link());
    }
    let mut resolved = PathBuf::new();
    for component in relative
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .components()
    {
        if let Component::Normal(part) = component {
            resolved.push(part);
        }
    }
    for component in target.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !resolved.pop() {
                    return Err(unsafe_link());
                }
            }
            _ => return Err(unsafe_link()),
        }
    }
    if resolved.as_os_str().is_empty() {
        return Err(unsafe_link());
    }
    Ok(resolved)
}

#[cfg(unix)]
fn create_symlink(
    root: &Path,
    relative: &Path,
    entry_path: &Path,
    target: &Path,
) -> Result<(), ToolsError> {
    link_target_within_root(relative, entry_path, target)?;
    let destination = root.join(relative);
    create_parent(&destination)?;
    std::os::unix::fs::symlink(target, &destination)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_symlink(
    _root: &Path,
    _relative: &Path,
    entry_path: &Path,
    _target: &Path,
) -> Result<(), ToolsError> {
    Err(ToolsError::UnsupportedEntry {
        entry: entry_path.display().to_string(),
    })
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    // Special bits and group/other write permission never travel through an archive.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o755));
}

fn create_parent(path: &Path) -> Result<(), ToolsError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<(), ToolsError> {
    if path.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn sha256_hex_reader<R: Read>(reader: &mut R) -> Result<String, ToolsError> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// A digest is accepted only as exactly sixty-four lowercase hexadecimal characters.
fn validate_digest(digest: &str) -> Result<(), ToolsError> {
    let valid = digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(())
    } else {
        Err(ToolsError::InvalidDigest {
            digest: digest.to_owned(),
        })
    }
}

/// A tool id is one plain directory name, so it can never select a parent or a sibling path.
fn validate_id(id: &str) -> Result<(), ToolsError> {
    let invalid =
        id.is_empty() || id.starts_with('.') || id.contains(['/', '\\', '\0']) || id == "..";
    if invalid {
        Err(ToolsError::InvalidId { id: id.to_owned() })
    } else {
        Ok(())
    }
}

/// Reads a manifest or archive from an HTTP(S) URL, a `file://` URL or a filesystem path.
async fn fetch(
    location: &str,
    max_bytes: usize,
    proxy: Option<&braid_core::proxy::ProxyRuntime>,
) -> Result<Vec<u8>, ToolsError> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let builder = reqwest::Client::builder().timeout(FETCH_TIMEOUT);
        let builder = match proxy {
            Some(proxy) => proxy.configure_reqwest(builder),
            None => builder,
        };
        let client = builder.build().map_err(|source| ToolsError::Fetch {
            location: location.to_owned(),
            source,
        })?;
        let target = location.to_owned();
        let fetch = async move {
            let mut response =
                client
                    .get(&target)
                    .send()
                    .await
                    .map_err(|source| ToolsError::Fetch {
                        location: target.clone(),
                        source,
                    })?;
            let status = response.status();
            if !status.is_success() {
                return Err(ToolsError::HttpStatus {
                    location: target.clone(),
                    status: status.as_u16(),
                });
            }
            if response
                .content_length()
                .is_some_and(|length| length > max_bytes as u64)
            {
                return Err(ToolsError::ResponseTooLarge {
                    location: target.clone(),
                    limit: max_bytes,
                });
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|source| ToolsError::Fetch {
                location: target.clone(),
                source,
            })? {
                if bytes.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(ToolsError::ResponseTooLarge {
                        location: target.clone(),
                        limit: max_bytes,
                    });
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(bytes)
        };
        tokio::time::timeout(FETCH_TIMEOUT, fetch)
            .await
            .map_err(|_| ToolsError::FetchTimeout {
                location: location.to_owned(),
                timeout_secs: FETCH_TIMEOUT.as_secs(),
            })?
    } else {
        let path = PathBuf::from(location.strip_prefix("file://").unwrap_or(location));
        let target = location.to_owned();
        run_blocking(move || {
            let metadata = std::fs::metadata(&path)?;
            if metadata.len() > max_bytes as u64 {
                return Err(ToolsError::ResponseTooLarge {
                    location: target,
                    limit: max_bytes,
                });
            }
            Ok(std::fs::read(&path)?)
        })
        .await
    }
}
