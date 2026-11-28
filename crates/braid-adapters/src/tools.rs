//! Installation of ACP registry tools from a manifest or a local archive.
//!
//! An install is content addressed: the digest string must be sixty-four lowercase hexadecimal
//! characters and the SHA-256 of the downloaded bytes must equal it before a single archive entry
//! is touched. Extraction happens inside a hidden staging directory under the tools root, every
//! entry name and link target is confined to that root, and the staging directory is atomically
//! renamed to `<tools_root>/<id>` only after the whole archive verified and extracted. A failed
//! install therefore never leaves a partially written tool or a file outside its destination.

use std::ffi::OsStr;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// File holding the identifying metadata of one installed tool.
const METADATA_FILE: &str = ".braid-tool.json";

/// Prefix of the hidden directory an archive extracts into before it is renamed into place.
const STAGING_PREFIX: &str = ".braid-staging-";

/// How many leading digest characters name a version for a locally installed archive.
const LOCAL_VERSION_DIGEST_CHARS: usize = 12;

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
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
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
    let manifest_bytes = fetch(manifest_location).await?;
    let manifest: ToolManifest = serde_json::from_slice(&manifest_bytes)?;
    let entry = manifest
        .tools
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| ToolsError::NotFound { id: id.to_owned() })?;
    let archive = fetch(&entry.url).await?;
    install_archive(
        &archive,
        &entry.sha256,
        &entry.id,
        Some(&entry.version),
        tools_dir,
    )
}

/// Installs a local archive whose SHA-256 digest the caller already knows.
///
/// The installed version is derived from the verified digest, so repeating the same archive
/// produces the same version.
pub async fn install_from_file(
    archive: &Path,
    sha256: &str,
    id: &str,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    let bytes = std::fs::read(archive)?;
    install_archive(&bytes, sha256, id, None, tools_dir)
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

/// Verifies an archive and moves it into `<tools_dir>/<id>`.
fn install_archive(
    bytes: &[u8],
    sha256: &str,
    id: &str,
    version: Option<&str>,
    tools_dir: &Path,
) -> Result<InstalledTool, ToolsError> {
    validate_digest(sha256)?;
    validate_id(id)?;
    let actual = sha256_hex(bytes);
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

    std::fs::create_dir_all(tools_dir)?;
    let mut staging = StagingDir::create(tools_dir)?;
    format.extract(bytes, &staging.path)?;
    let metadata = serde_json::to_vec(&ToolMetadata {
        id: id.to_owned(),
        version: version.clone(),
    })?;
    std::fs::write(staging.path.join(METADATA_FILE), metadata)?;

    let destination = tools_dir.join(id);
    // The previous install is only discarded once the replacement verified and extracted.
    if destination.exists() {
        remove_path(&destination)?;
    }
    std::fs::rename(&staging.path, &destination)?;
    staging.keep = true;
    Ok(InstalledTool {
        id: id.to_owned(),
        version,
        path: destination,
    })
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

    fn extract(&self, bytes: &[u8], root: &Path) -> Result<(), ToolsError> {
        match self {
            Self::TarGz => extract_tar_gz(bytes, root),
            Self::Zip => extract_zip(bytes, root),
        }
    }
}

fn extract_tar_gz(bytes: &[u8], root: &Path) -> Result<(), ToolsError> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let entry_path = entry.path()?.into_owned();
        let relative = safe_relative(&entry_path)?;
        let entry_type = entry.header().entry_type();
        let destination = root.join(&relative);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&destination)?;
        } else if entry_type.is_file() {
            create_parent(&destination)?;
            let mut file = std::fs::File::create(&destination)?;
            std::io::copy(&mut entry, &mut file)?;
            file.flush()?;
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

fn extract_zip(bytes: &[u8], root: &Path) -> Result<(), ToolsError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    for index in 0..archive.len() {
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
        create_parent(&destination)?;
        if file.is_symlink() {
            let mut target = String::new();
            file.read_to_string(&mut target)?;
            create_symlink(root, &relative, &entry_path, Path::new(&target))?;
            continue;
        }
        let mut output = std::fs::File::create(&destination)?;
        std::io::copy(&mut file, &mut output)?;
        output.flush()?;
        #[cfg(unix)]
        if let Some(mode) = file.unix_mode() {
            set_mode(&destination, mode);
        }
    }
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
    // Set-user-id, set-group-id and sticky bits never travel through an archive.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777));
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

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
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
async fn fetch(location: &str) -> Result<Vec<u8>, ToolsError> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let response = reqwest::get(location)
            .await
            .map_err(|source| ToolsError::Fetch {
                location: location.to_owned(),
                source,
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(ToolsError::HttpStatus {
                location: location.to_owned(),
                status: status.as_u16(),
            });
        }
        let bytes = response.bytes().await.map_err(|source| ToolsError::Fetch {
            location: location.to_owned(),
            source,
        })?;
        Ok(bytes.to_vec())
    } else {
        let path = location.strip_prefix("file://").unwrap_or(location);
        Ok(std::fs::read(path)?)
    }
}
