//! Upload staging and download isolation sandbox.

use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use braid_protocol::browser::{
    BrowserPolicy, BrowserUploadStageRequest, BrowserUploadStagedFile, PolicyDecision,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};
use crate::policy::{PolicyEngine, PolicyEvaluation};

const STAGING_INDEX_FILE: &str = ".staging.json";
const CLEARED_MARKER_FILE: &str = ".cleared-uploads.json";
const CROSS_DOMAIN_REASON: &str = "cross_domain_navigation";

/// Sandbox root and upload quotas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserSandboxConfig {
    pub root: PathBuf,
    pub max_upload_files: usize,
    pub max_upload_file_bytes: u64,
    pub max_upload_total_bytes: u64,
}

impl Default for BrowserSandboxConfig {
    fn default() -> Self {
        Self {
            root: braid_core::storage::default_data_dir().join("browser-sandbox"),
            max_upload_files: 20,
            max_upload_file_bytes: 50 * 1024 * 1024,
            max_upload_total_bytes: 100 * 1024 * 1024,
        }
    }
}

/// Result of the download gate before the browser is allowed to write into quarantine.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadPreflight {
    pub path: PathBuf,
    pub filename: String,
    pub decision: PolicyDecision,
    pub requires_approval: bool,
    pub evaluation: PolicyEvaluation,
}

/// Per-session upload staging and download quarantine directories.
#[derive(Debug, Clone)]
pub struct BrowserSandbox {
    config: BrowserSandboxConfig,
    mutation_lock: Arc<tokio::sync::Mutex<()>>,
}

impl BrowserSandbox {
    /// Create a sandbox rooted at `config.root`.
    pub fn new(config: BrowserSandboxConfig) -> Self {
        Self {
            config,
            mutation_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// Current sandbox configuration.
    pub fn config(&self) -> &BrowserSandboxConfig {
        &self.config
    }

    /// Per-session sandbox root.
    pub fn session_root(&self, session_id: &str) -> PathBuf {
        self.config.root.join(sanitize_component(session_id))
    }

    /// Upload staging directory of one session.
    pub fn uploads_dir(&self, session_id: &str) -> PathBuf {
        self.session_root(session_id).join("uploads")
    }

    /// Download quarantine directory of one session.
    pub fn downloads_dir(&self, session_id: &str) -> PathBuf {
        self.session_root(session_id).join("downloads")
    }

    /// Stage one explicitly authorized upload file into the session sandbox.
    ///
    /// Quotas: at most `max_upload_files`, `max_upload_file_bytes` per file and
    /// `max_upload_total_bytes` across the session. The destination path is canonicalized under
    /// `uploads/` so a crafted filename or id can never escape the sandbox root.
    pub async fn stage_upload(
        &self,
        session_id: &str,
        request: &BrowserUploadStageRequest,
    ) -> BrowserResult<BrowserUploadStagedFile> {
        let _guard = self.mutation_lock.lock().await;
        if session_id.trim().is_empty() {
            return Err(BrowserError::InvalidRequest(
                "session id must not be empty".to_owned(),
            ));
        }
        let source_path = PathBuf::from(request.source_path.trim());
        let canonical_source = tokio::fs::canonicalize(&source_path).await.map_err(|_| {
            BrowserError::InvalidRequest(format!(
                "upload source does not exist: {}",
                source_path.display()
            ))
        })?;
        let metadata = tokio::fs::metadata(&canonical_source).await?;
        if !metadata.is_file() {
            return Err(BrowserError::InvalidRequest(
                "upload source must be a regular file".to_owned(),
            ));
        }
        let size_bytes = metadata.len();
        if size_bytes > self.config.max_upload_file_bytes {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "upload file exceeds {} bytes",
                self.config.max_upload_file_bytes
            )));
        }

        let existing = self.list_staged_uploads(session_id)?;
        if existing.len() >= self.config.max_upload_files {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "at most {} staged upload files are allowed",
                self.config.max_upload_files
            )));
        }
        let existing_total: u64 = existing.iter().map(|file| file.size_bytes).sum();
        if existing_total.saturating_add(size_bytes) > self.config.max_upload_total_bytes {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "staged uploads exceed {} bytes",
                self.config.max_upload_total_bytes
            )));
        }

        let uploads_dir = self.uploads_dir(session_id);
        ensure_private_dir(&uploads_dir).await?;
        let canonical_uploads = tokio::fs::canonicalize(&uploads_dir).await?;

        let cleaned_name = if request.filename.trim().is_empty() {
            sanitize_filename(
                canonical_source
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("upload"),
            )
        } else {
            sanitize_filename(&request.filename)
        };
        let staged_file_id = Uuid::now_v7().to_string();
        let destination_name = format!("{staged_file_id}-{cleaned_name}");
        assert_safe_relative(Path::new(&destination_name))?;
        let destination = uploads_dir.join(&destination_name);

        let bytes = tokio::fs::read(&canonical_source).await?;
        if bytes.len() as u64 > self.config.max_upload_file_bytes {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "upload file exceeds {} bytes",
                self.config.max_upload_file_bytes
            )));
        }
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let sha256 = hex::encode(hasher.finalize());
        tokio::fs::write(&destination, &bytes).await?;

        let canonical_destination = tokio::fs::canonicalize(&destination).await?;
        if canonical_destination.parent() != Some(canonical_uploads.as_path()) {
            let _ = tokio::fs::remove_file(&destination).await;
            return Err(BrowserError::InvalidRequest(
                "upload destination escapes the session sandbox".to_owned(),
            ));
        }

        let staged = BrowserUploadStagedFile {
            staged_file_id: staged_file_id.clone(),
            session_id: session_id.to_owned(),
            filename: cleaned_name,
            mime: request.mime.trim().to_owned(),
            size_bytes: bytes.len() as u64,
            sandbox_path: canonical_destination.to_string_lossy().into_owned(),
            sha256,
            staged_at: braid_core::now_ms(),
        };

        let mut index = self.read_staging_index(session_id)?;
        index.push(staged.clone());
        self.write_staging_index(session_id, &index).await?;
        Ok(staged)
    }

    /// List staged upload files of a session.
    pub fn list_staged_uploads(
        &self,
        session_id: &str,
    ) -> BrowserResult<Vec<BrowserUploadStagedFile>> {
        let mut files = self.read_staging_index(session_id)?;
        files.retain(|file| Path::new(&file.sandbox_path).is_file());
        files.sort_by_key(|file| file.staged_at);
        Ok(files)
    }

    /// Check that every requested staged upload still exists, returning the cleared-on-cross-domain
    /// error when a cross-domain navigation removed it.
    pub fn resolve_staged_uploads(
        &self,
        session_id: &str,
        staged_file_ids: &[String],
    ) -> BrowserResult<Vec<BrowserUploadStagedFile>> {
        if staged_file_ids.is_empty() {
            return Err(BrowserError::InvalidRequest(
                "no staged upload files were requested".to_owned(),
            ));
        }
        let staged = self.list_staged_uploads(session_id)?;
        let marker = read_cleared_marker(&self.session_root(session_id));
        let mut resolved = Vec::with_capacity(staged_file_ids.len());
        for file_id in staged_file_ids {
            if let Some(found) = staged
                .iter()
                .find(|file| file.staged_file_id == *file_id)
                .filter(|file| Path::new(&file.sandbox_path).is_file())
            {
                resolved.push(found.clone());
                continue;
            }
            if marker.cross_domain_clear
                && (marker.cross_domain_ids.contains(file_id) || staged.is_empty())
            {
                return Err(BrowserError::UploadClearedOnCrossDomain);
            }
            return Err(BrowserError::InvalidRequest(format!(
                "staged upload `{file_id}` is not available"
            )));
        }
        Ok(resolved)
    }

    /// Remove every staged upload of a session; returns the number of removed files.
    pub async fn clear_uploads(&self, session_id: &str, reason: &str) -> BrowserResult<u32> {
        let _guard = self.mutation_lock.lock().await;
        let dir = self.uploads_dir(session_id);
        if !dir.exists() {
            return Ok(0);
        }
        let staged_ids: Vec<String> = self
            .read_staging_index(session_id)
            .unwrap_or_default()
            .into_iter()
            .map(|file| file.staged_file_id)
            .collect();
        let count = count_files(&dir)?;
        tokio::fs::remove_dir_all(&dir).await?;
        if !staged_ids.is_empty() || reason == CROSS_DOMAIN_REASON {
            let mut marker = read_cleared_marker(&self.session_root(session_id));
            if reason == CROSS_DOMAIN_REASON {
                marker.cross_domain_clear = true;
                for id in staged_ids {
                    if !marker.cross_domain_ids.contains(&id) {
                        marker.cross_domain_ids.push(id);
                    }
                }
            } else {
                for id in staged_ids {
                    if !marker.other_ids.contains(&id) {
                        marker.other_ids.push(id);
                    }
                }
            }
            write_cleared_marker(&self.session_root(session_id), &marker).await?;
        }
        Ok(count)
    }

    /// Clear staged uploads when the session navigates across top-level domains (eTLD+1).
    ///
    /// A same-registrable-domain navigation (including subdomain changes and port/scheme changes)
    /// keeps staged files; crossing to another eTLD+1 physically removes `uploads/` immediately.
    pub async fn on_navigation(
        &self,
        session_id: &str,
        old_origin: &str,
        new_origin: &str,
    ) -> BrowserResult<bool> {
        let old_domain = registrable_domain(old_origin);
        let new_domain = registrable_domain(new_origin);
        let same_site = match (old_domain, new_domain) {
            (Some(old), Some(new)) => old == new,
            _ => old_origin.trim() == new_origin.trim(),
        };
        if same_site {
            return Ok(false);
        }
        self.clear_uploads(session_id, CROSS_DOMAIN_REASON).await?;
        Ok(true)
    }

    /// Clear staged uploads when a session navigates across top-level domains.
    pub async fn clear_uploads_on_cross_domain(
        &self,
        session_id: &str,
        previous_url: &str,
        next_url: &str,
    ) -> BrowserResult<bool> {
        self.on_navigation(session_id, previous_url, next_url).await
    }

    /// Safe path for one download inside the session quarantine directory.
    pub fn download_path(
        &self,
        session_id: &str,
        download_id: &str,
        filename: &str,
    ) -> BrowserResult<PathBuf> {
        let safe_name = sanitize_filename(filename);
        let relative = Path::new(&sanitize_component(download_id)).join(&safe_name);
        assert_safe_relative(&relative)?;
        let dir = self
            .downloads_dir(session_id)
            .join(sanitize_component(download_id));
        ensure_private_dir_sync(&dir)?;
        Ok(self.downloads_dir(session_id).join(relative))
    }

    /// Run the download gate: executable/active files are hard-blocked, `data:`/`blob:` downloads
    /// require one explicit confirmation, and the destination filename is sanitized into the
    /// session quarantine directory.
    pub fn preflight_download(
        &self,
        policy: &BrowserPolicy,
        session_id: &str,
        download_id: &str,
        url: &str,
        filename: &str,
        mime: &str,
    ) -> BrowserResult<DownloadPreflight> {
        let evaluation = PolicyEngine::new().evaluate_download(policy, url, filename, mime);
        if evaluation.decision == PolicyDecision::Deny {
            return Err(BrowserError::PolicyDenied(
                evaluation
                    .reason
                    .clone()
                    .unwrap_or_else(|| "download denied by host policy".to_owned()),
            ));
        }
        let sanitized = sanitize_filename(filename);
        let path = self.download_path(session_id, download_id, &sanitized)?;
        Ok(DownloadPreflight {
            path,
            filename: sanitized,
            decision: evaluation.decision,
            requires_approval: evaluation.requires_approval,
            evaluation,
        })
    }

    /// Sanitize a user-supplied filename into a single safe path component.
    pub fn sanitize_filename(name: &str) -> String {
        sanitize_filename(name)
    }

    fn read_staging_index(&self, session_id: &str) -> BrowserResult<Vec<BrowserUploadStagedFile>> {
        let path = self.uploads_dir(session_id).join(STAGING_INDEX_FILE);
        let raw = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        Ok(serde_json::from_slice(&raw)?)
    }

    async fn write_staging_index(
        &self,
        session_id: &str,
        index: &[BrowserUploadStagedFile],
    ) -> BrowserResult<()> {
        let dir = self.uploads_dir(session_id);
        ensure_private_dir(&dir).await?;
        let path = dir.join(STAGING_INDEX_FILE);
        let tmp = dir.join(format!("{STAGING_INDEX_FILE}.tmp"));
        let bytes = serde_json::to_vec(index)?;
        tokio::fs::write(&tmp, &bytes).await?;
        tokio::fs::rename(&tmp, &path).await?;
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ClearedUploadMarker {
    #[serde(default)]
    cross_domain_ids: Vec<String>,
    #[serde(default)]
    other_ids: Vec<String>,
    #[serde(default)]
    cross_domain_clear: bool,
}

fn read_cleared_marker(session_root: &Path) -> ClearedUploadMarker {
    let path = session_root.join(CLEARED_MARKER_FILE);
    let Ok(bytes) = std::fs::read(path) else {
        return ClearedUploadMarker::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

async fn write_cleared_marker(
    session_root: &Path,
    marker: &ClearedUploadMarker,
) -> BrowserResult<()> {
    ensure_private_dir(session_root).await?;
    let path = session_root.join(CLEARED_MARKER_FILE);
    let tmp = session_root.join(format!("{CLEARED_MARKER_FILE}.tmp"));
    let bytes = serde_json::to_vec(marker)?;
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, &path).await?;
    Ok(())
}

async fn ensure_private_dir(dir: &Path) -> BrowserResult<()> {
    ensure_private_dir_sync(dir)
}

/// Create an owner-only directory; shared by sandbox, space and Chromium engine paths.
pub(crate) fn ensure_private_dir_sync(dir: &Path) -> BrowserResult<()> {
    std::fs::create_dir_all(dir)?;
    set_private_dir_permissions(dir)?;
    Ok(())
}

fn set_private_dir_permissions(dir: &Path) -> BrowserResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(dir)?.permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(dir, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

fn sanitize_component(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "_".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_filename(name: &str) -> String {
    let last_segment = name
        .split(['/', '\\'])
        .rfind(|segment| !segment.is_empty())
        .unwrap_or("download");
    let mut cleaned: String = last_segment
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    cleaned = cleaned.trim_matches('.').to_owned();
    while cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    if cleaned.len() > 180 {
        cleaned.truncate(180);
    }
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "download".to_owned()
    } else {
        cleaned
    }
}

fn count_files(dir: &Path) -> BrowserResult<u32> {
    let mut count = 0u32;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.file_name().and_then(|name| name.to_str()) == Some(STAGING_INDEX_FILE) {
            continue;
        }
        if path.is_dir() {
            count = count.saturating_add(count_files(&path)?);
        } else {
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}

const MULTI_PART_PUBLIC_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk", "com.cn", "net.cn", "org.cn", "gov.cn",
    "com.hk", "com.tw", "com.au", "net.au", "org.au", "co.jp", "ne.jp", "or.jp", "co.kr", "com.sg",
    "com.br", "com.mx", "co.in", "co.nz", "com.tr",
];

pub(crate) fn registrable_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = if trimmed.contains("://") {
        url::Url::parse(trimmed).ok()?
    } else {
        url::Url::parse(&format!("http://{trimmed}")).ok()?
    };
    let host = parsed
        .host_str()?
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.parse::<IpAddr>().is_ok() || host == "localhost" || host.ends_with(".localhost") {
        return Some(host);
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return Some(host);
    }
    let last_two = format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    if MULTI_PART_PUBLIC_SUFFIXES.contains(&last_two.as_str()) && labels.len() >= 3 {
        return Some(format!(
            "{}.{}.{}",
            labels[labels.len() - 3],
            labels[labels.len() - 2],
            labels[labels.len() - 1]
        ));
    }
    Some(last_two)
}

/// Reject any filename that would escape the sandbox root.
pub fn assert_safe_relative(path: &Path) -> BrowserResult<()> {
    if !path.is_relative() {
        return Err(BrowserError::InvalidRequest(
            "sandbox path must be relative".to_owned(),
        ));
    }
    if path.components().any(|part| {
        matches!(
            part,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(BrowserError::InvalidRequest(
            "sandbox path must not contain parent traversal".to_owned(),
        ));
    }
    Ok(())
}
