//! Local browser discovery and Chrome for Testing (CfT) on-demand download contract.
//!
//! Discovery order: user custom path > system Chrome > Chromium / Edge > cached CfT under
//! `~/.braid/tools/cft/`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use braid_protocol::browser::{
    BrowserCapabilities, BrowserDownloadProgress, BrowserPrepareRuntimeRequest,
    BrowserRuntimeInstallStatus, BrowserRuntimeStatus,
};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::error::{BrowserError, BrowserResult};

/// Callback receiving CfT download/install progress updates.
pub type DownloadProgressSink = Arc<dyn Fn(BrowserDownloadProgress) + Send + Sync>;

/// Official endpoint listing the current stable Chrome for Testing version and downloads.
const CFT_LAST_KNOWN_GOOD_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
/// Official Chrome for Testing download storage root.
const CFT_STORAGE_BASE: &str = "https://storage.googleapis.com/chrome-for-testing-public";
/// Minimum progress delta before invoking the sink again during streaming.
const PROGRESS_BYTE_STEP: u64 = 256 * 1024;
/// Minimum progress interval before invoking the sink again during streaming.
const PROGRESS_TIME_STEP: Duration = Duration::from_millis(100);

/// Where a discovered browser executable came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserInstallSource {
    Custom,
    SystemChrome,
    SystemChromium,
    SystemEdge,
    CftCache,
}

impl BrowserInstallSource {
    /// Wire-style source identifier stored in [`BrowserRuntimeStatus::source`].
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::SystemChrome => "system_chrome",
            Self::SystemChromium => "system_chromium",
            Self::SystemEdge => "system_edge",
            Self::CftCache => "cft_cache",
        }
    }
}

/// One discovered browser executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserInstallation {
    pub engine: String,
    pub source: BrowserInstallSource,
    pub executable_path: PathBuf,
    pub version: Option<String>,
}

/// Configuration for browser discovery and CfT download/install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserDiscoveryConfig {
    pub custom_path: Option<PathBuf>,
    pub cft_root: PathBuf,
}

impl Default for BrowserDiscoveryConfig {
    fn default() -> Self {
        Self {
            custom_path: None,
            cft_root: default_cft_root(),
        }
    }
}

/// Default CfT cache directory: `~/.braid/tools/cft/`.
pub fn default_cft_root() -> PathBuf {
    braid_core::storage::default_data_dir()
        .join("tools")
        .join("cft")
}

/// CfT platform identifier for the current host (`mac-arm64`, `mac-x64`, `linux64`, `win64`).
pub fn cft_platform_identifier() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("linux", _) => Some("linux64"),
        ("windows", _) => Some("win64"),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct DiscoveryState {
    downloading: bool,
    last_progress: Option<BrowserDownloadProgress>,
}

/// Browser discovery and on-demand CfT installer.
#[derive(Debug, Clone)]
pub struct BrowserDiscovery {
    config: BrowserDiscoveryConfig,
    client: reqwest::Client,
    state: Arc<Mutex<DiscoveryState>>,
}

impl Default for BrowserDiscovery {
    fn default() -> Self {
        Self::new(BrowserDiscoveryConfig::default())
    }
}

impl BrowserDiscovery {
    /// Create a discovery service with the supplied configuration.
    pub fn new(config: BrowserDiscoveryConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::new(),
            state: Arc::new(Mutex::new(DiscoveryState::default())),
        }
    }

    /// Create a discovery service whose HTTP client routes through the host relay.
    pub fn with_proxy(
        config: BrowserDiscoveryConfig,
        proxy: &braid_core::proxy::ProxyRuntime,
    ) -> Self {
        let client = proxy
            .configure_reqwest(reqwest::Client::builder())
            .build()
            .expect("build browser discovery HTTP client");
        Self {
            config,
            client,
            state: Arc::new(Mutex::new(DiscoveryState::default())),
        }
    }

    /// Current discovery configuration.
    pub fn config(&self) -> &BrowserDiscoveryConfig {
        &self.config
    }

    /// Shared HTTP client used for CfT downloads.
    pub fn http_client(&self) -> &reqwest::Client {
        &self.client
    }

    /// Discover the preferred local browser executable, if one is installed.
    pub async fn discover(&self) -> BrowserResult<Option<BrowserInstallation>> {
        if let Some(custom) = &self.config.custom_path
            && custom.is_file()
        {
            return Ok(Some(BrowserInstallation {
                engine: "chromium".to_owned(),
                source: BrowserInstallSource::Custom,
                executable_path: custom.clone(),
                version: detect_version(custom).await,
            }));
        }
        for (source, path) in system_browser_candidates() {
            if path.is_file() {
                return Ok(Some(BrowserInstallation {
                    engine: "chromium".to_owned(),
                    source,
                    version: detect_version(&path).await,
                    executable_path: path,
                }));
            }
        }
        Ok(self.discover_cft_cache())
    }

    /// Discover an installed Chrome for Testing build under the configured cache root.
    pub fn discover_cft_cache(&self) -> Option<BrowserInstallation> {
        let platform = cft_platform_identifier()?;
        let root = &self.config.cft_root;
        let entries = std::fs::read_dir(root).ok()?;
        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let platform_dir = entry.path().join(platform);
            if !platform_dir.is_dir() {
                continue;
            }
            if let Some(executable) = cft_executable_path(&platform_dir, platform) {
                candidates.push((name, executable));
            }
        }
        candidates.sort_by(|left, right| compare_versions(&right.0, &left.0));
        let (version, executable_path) = candidates.into_iter().next()?;
        Some(BrowserInstallation {
            engine: "chromium".to_owned(),
            source: BrowserInstallSource::CftCache,
            executable_path,
            version: Some(version),
        })
    }

    /// Build the runtime status snapshot advertised to clients.
    pub async fn runtime_status(&self, capabilities: &BrowserCapabilities) -> BrowserRuntimeStatus {
        let discovered = self.discover().await.ok().flatten();
        let cft_cached = self.discover_cft_cache();
        let (downloading, last_progress) = {
            let state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (state.downloading, state.last_progress.clone())
        };
        let engine = if capabilities.browser_engine.is_empty() {
            "chromium".to_owned()
        } else {
            capabilities.browser_engine.clone()
        };
        let detail = if discovered.is_none() {
            Some(
                "No local Chrome or Chromium installation found; Chrome for Testing can be installed on demand"
                    .to_owned(),
            )
        } else if cft_cached.is_none() {
            Some("Chrome for Testing is available for on-demand installation".to_owned())
        } else {
            None
        };
        BrowserRuntimeStatus {
            browser_found: discovered.is_some(),
            engine,
            executable_path: discovered
                .as_ref()
                .map(|item| item.executable_path.display().to_string()),
            installed_version: discovered.as_ref().and_then(|item| item.version.clone()),
            source: discovered
                .as_ref()
                .map(|item| item.source.as_str().to_owned())
                .unwrap_or_else(|| "none".to_owned()),
            cft_available: cft_platform_identifier().is_some(),
            cft_installed: cft_cached.is_some(),
            cft_version: cft_cached.as_ref().and_then(|item| item.version.clone()),
            cft_path: cft_cached
                .as_ref()
                .map(|item| item.executable_path.display().to_string()),
            download_in_progress: downloading,
            download_progress: last_progress,
            platform: std::env::consts::OS.to_owned(),
            detail,
            capabilities: capabilities.clone(),
        }
    }

    /// Download, verify and install Chrome for Testing after explicit user confirmation.
    pub async fn install_cft(
        &self,
        request: &BrowserPrepareRuntimeRequest,
        progress: Option<DownloadProgressSink>,
    ) -> BrowserResult<BrowserInstallation> {
        if request.version.as_deref().is_some_and(str::is_empty) {
            return Err(BrowserError::InvalidRequest(
                "CfT version must not be empty".to_owned(),
            ));
        }
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.downloading {
                return Err(BrowserError::InvalidRequest(
                    "a Chrome for Testing download is already in progress".to_owned(),
                ));
            }
            state.downloading = true;
        }
        let mut state_progress = BrowserDownloadProgress {
            runtime: BrowserRuntimeInstallStatus::Downloading,
            source: "cft".to_owned(),
            message: Some("Resolving Chrome for Testing stable version".to_owned()),
            updated_at: braid_core::now_ms(),
            ..Default::default()
        };
        self.publish_progress(&mut state_progress, progress.as_ref());
        let result = self
            .install_cft_inner(request, progress.as_ref(), &mut state_progress)
            .await;
        if let Err(error) = &result {
            let mut failed = state_progress.clone();
            failed.runtime = BrowserRuntimeInstallStatus::Failed;
            failed.error = Some(error.to_string());
            failed.message = Some("Chrome for Testing installation failed".to_owned());
            self.publish_progress(&mut failed, progress.as_ref());
        }
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.downloading = false;
        }
        result
    }

    async fn install_cft_inner(
        &self,
        request: &BrowserPrepareRuntimeRequest,
        progress: Option<&DownloadProgressSink>,
        state_progress: &mut BrowserDownloadProgress,
    ) -> BrowserResult<BrowserInstallation> {
        let platform = cft_platform_identifier().ok_or_else(|| {
            BrowserError::Unsupported(format!(
                "Chrome for Testing is unavailable for {}-{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
        })?;
        let requested_version =
            request.version.as_deref().map(str::trim).filter(|version| {
                !version.is_empty() && *version != "stable" && *version != "latest"
            });
        let (version, download_url) = match requested_version {
            Some(version) => (
                version.to_owned(),
                format!("{CFT_STORAGE_BASE}/{version}/{platform}/chrome-{platform}.zip"),
            ),
            None => self.resolve_stable_release(platform).await?,
        };
        state_progress.version = Some(version.clone());
        state_progress.message = Some(format!(
            "Downloading Chrome for Testing {version} ({platform})"
        ));
        self.publish_progress(state_progress, progress);

        let root = &self.config.cft_root;
        tokio::fs::create_dir_all(root).await?;
        ensure_private_dir(root)?;
        let download_id = Uuid::now_v7();
        let zip_path = root.join(format!(".download-{download_id}.zip"));
        let staging_dir = root.join(format!(".staging-{download_id}"));

        let download_result = self
            .download_archive(&download_url, &zip_path, state_progress, progress)
            .await;
        if let Err(error) = download_result {
            let _ = tokio::fs::remove_file(&zip_path).await;
            return Err(error);
        }

        let extract_result = self
            .extract_install(
                &zip_path,
                &staging_dir,
                &version,
                platform,
                state_progress,
                progress,
            )
            .await;
        let _ = tokio::fs::remove_file(&zip_path).await;
        if extract_result.is_err() {
            let _ = tokio::fs::remove_dir_all(&staging_dir).await;
        }
        let executable_path = extract_result?;
        state_progress.runtime = BrowserRuntimeInstallStatus::Ready;
        state_progress.percent = Some(100.0);
        state_progress.message = Some(format!("Chrome for Testing {version} installed"));
        state_progress.error = None;
        state_progress.install_path = Some(executable_path.display().to_string());
        self.publish_progress(state_progress, progress);
        Ok(BrowserInstallation {
            engine: "chromium".to_owned(),
            source: BrowserInstallSource::CftCache,
            executable_path,
            version: Some(version),
        })
    }

    async fn resolve_stable_release(&self, platform: &str) -> BrowserResult<(String, String)> {
        let response = self
            .client
            .get(CFT_LAST_KNOWN_GOOD_URL)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|error| BrowserError::Internal(format!("CfT release lookup failed: {error}")))?
            .error_for_status()
            .map_err(|error| {
                BrowserError::Internal(format!("CfT release lookup failed: {error}"))
            })?;
        let payload: serde_json::Value = response.json().await.map_err(|error| {
            BrowserError::Internal(format!("CfT release lookup returned invalid JSON: {error}"))
        })?;
        let stable = payload
            .get("channels")
            .and_then(|channels| channels.get("Stable"))
            .ok_or_else(|| BrowserError::Internal("CfT lookup has no Stable channel".to_owned()))?;
        let version = stable
            .get("version")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| BrowserError::Internal("CfT lookup has no Stable version".to_owned()))?
            .to_owned();
        let downloads = stable
            .get("downloads")
            .and_then(|value| value.get("chrome"))
            .or_else(|| {
                payload
                    .get("downloads")
                    .and_then(|value| value.get("chrome"))
            });
        let url = downloads
            .and_then(serde_json::Value::as_array)
            .and_then(|items| {
                items.iter().find_map(|item| {
                    (item.get("platform").and_then(serde_json::Value::as_str) == Some(platform))
                        .then(|| {
                            item.get("url")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .flatten()
                })
            })
            .unwrap_or_else(|| {
                format!("{CFT_STORAGE_BASE}/{version}/{platform}/chrome-{platform}.zip")
            });
        Ok((version, url))
    }

    async fn download_archive(
        &self,
        url: &str,
        zip_path: &Path,
        state_progress: &mut BrowserDownloadProgress,
        progress: Option<&DownloadProgressSink>,
    ) -> BrowserResult<()> {
        let mut response = self
            .client
            .get(url)
            .timeout(Duration::from_secs(600))
            .send()
            .await
            .map_err(|error| BrowserError::Internal(format!("CfT download failed: {error}")))?
            .error_for_status()
            .map_err(|error| BrowserError::Internal(format!("CfT download failed: {error}")))?;
        let total_bytes = response.content_length().filter(|size| *size > 0);
        state_progress.total_bytes = total_bytes;
        state_progress.bytes_downloaded = 0;
        state_progress.percent = total_bytes.map(|_| 0.0);
        self.publish_progress(state_progress, progress);

        let mut file = tokio::fs::File::create(zip_path).await?;
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now();
        let mut last_bytes: u64 = 0;
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            BrowserError::Internal(format!("CfT download stream failed: {error}"))
        })? {
            if chunk.is_empty() {
                continue;
            }
            file.write_all(&chunk).await?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            state_progress.bytes_downloaded = downloaded;
            state_progress.total_bytes = total_bytes;
            state_progress.percent =
                total_bytes.map(|total| (downloaded as f64 / total as f64 * 100.0).min(100.0));
            let should_emit = downloaded.saturating_sub(last_bytes) >= PROGRESS_BYTE_STEP
                || last_emit.elapsed() >= PROGRESS_TIME_STEP;
            if should_emit {
                self.publish_progress(state_progress, progress);
                last_emit = Instant::now();
                last_bytes = downloaded;
            }
        }
        file.flush().await?;
        state_progress.bytes_downloaded = downloaded;
        state_progress.percent = total_bytes
            .map(|total| (downloaded as f64 / total as f64 * 100.0).min(100.0))
            .or(Some(100.0));
        self.publish_progress(state_progress, progress);
        Ok(())
    }

    async fn extract_install(
        &self,
        zip_path: &Path,
        staging_dir: &Path,
        version: &str,
        platform: &str,
        state_progress: &mut BrowserDownloadProgress,
        progress: Option<&DownloadProgressSink>,
    ) -> BrowserResult<PathBuf> {
        state_progress.runtime = BrowserRuntimeInstallStatus::Verifying;
        state_progress.message = Some("Verifying and extracting Chrome for Testing".to_owned());
        self.publish_progress(state_progress, progress);
        tokio::fs::create_dir_all(staging_dir).await?;
        extract_zip(zip_path, staging_dir).await?;
        let staging_executable = cft_executable_path(staging_dir, platform).ok_or_else(|| {
            BrowserError::Internal(format!(
                "Chrome for Testing archive did not contain the {platform} executable"
            ))
        })?;
        ensure_executable_permissions(staging_dir, &staging_executable)?;

        state_progress.runtime = BrowserRuntimeInstallStatus::Installing;
        state_progress.message = Some(format!("Installing Chrome for Testing {version}"));
        self.publish_progress(state_progress, progress);
        let install_root = self.config.cft_root.join(version).join(platform);
        if let Some(parent) = install_root.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let backup_dir = self
            .config
            .cft_root
            .join(format!(".old-{}", Uuid::now_v7()));
        let had_existing = install_root.exists();
        if had_existing {
            tokio::fs::rename(&install_root, &backup_dir).await?;
        }
        if let Err(error) = tokio::fs::rename(staging_dir, &install_root).await {
            if had_existing {
                let _ = tokio::fs::rename(&backup_dir, &install_root).await;
            }
            return Err(BrowserError::Io(error));
        }
        if had_existing {
            let _ = tokio::fs::remove_dir_all(&backup_dir).await;
        }
        let executable_path = cft_executable_path(&install_root, platform).ok_or_else(|| {
            BrowserError::Internal(
                "installed Chrome for Testing executable could not be located".to_owned(),
            )
        })?;
        ensure_executable_permissions(&install_root, &executable_path)?;
        remove_quarantine(&install_root).await;
        Ok(executable_path)
    }

    fn publish_progress(
        &self,
        progress: &mut BrowserDownloadProgress,
        sink: Option<&DownloadProgressSink>,
    ) {
        progress.updated_at = braid_core::now_ms();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.last_progress = Some(progress.clone());
        }
        if let Some(sink) = sink {
            sink(progress.clone());
        }
    }
}

fn system_browser_candidates() -> Vec<(BrowserInstallSource, PathBuf)> {
    let mut candidates = Vec::new();
    let mut push = |source: BrowserInstallSource, path: PathBuf| {
        if !candidates.iter().any(|(_, existing)| existing == &path) {
            candidates.push((source, path));
        }
    };
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = braid_core::storage::default_home_directory() {
            roots.push(home.join("Applications"));
        }
        for root in roots {
            push(
                BrowserInstallSource::SystemChrome,
                root.join("Google Chrome.app/Contents/MacOS/Google Chrome"),
            );
            push(
                BrowserInstallSource::SystemChromium,
                root.join("Chromium.app/Contents/MacOS/Chromium"),
            );
            push(
                BrowserInstallSource::SystemEdge,
                root.join("Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        for (source, path) in [
            (BrowserInstallSource::SystemChrome, "/usr/bin/google-chrome"),
            (
                BrowserInstallSource::SystemChrome,
                "/usr/bin/google-chrome-stable",
            ),
            (BrowserInstallSource::SystemChromium, "/usr/bin/chromium"),
            (
                BrowserInstallSource::SystemChromium,
                "/usr/bin/chromium-browser",
            ),
            (BrowserInstallSource::SystemChromium, "/snap/bin/chromium"),
            (BrowserInstallSource::SystemEdge, "/usr/bin/microsoft-edge"),
            (
                BrowserInstallSource::SystemEdge,
                "/usr/bin/microsoft-edge-stable",
            ),
        ] {
            push(source, PathBuf::from(path));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let prefixes: Vec<PathBuf> = [
            std::env::var_os("PROGRAMFILES").map(PathBuf::from),
            std::env::var_os("PROGRAMFILES(X86)").map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        ]
        .into_iter()
        .flatten()
        .collect();
        for prefix in prefixes {
            push(
                BrowserInstallSource::SystemChrome,
                prefix.join("Google/Chrome/Application/chrome.exe"),
            );
            push(
                BrowserInstallSource::SystemChromium,
                prefix.join("Chromium/Application/chrome.exe"),
            );
            push(
                BrowserInstallSource::SystemEdge,
                prefix.join("Microsoft/Edge/Application/msedge.exe"),
            );
        }
    }
    candidates
}

async fn detect_version(executable: &Path) -> Option<String> {
    let mut command = tokio::process::Command::new(executable);
    command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(3), command.output())
        .await
        .ok()?
        .ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() {
        text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    }
    extract_version(&text)
}

fn extract_version(text: &str) -> Option<String> {
    text.split(|character: char| character.is_whitespace() || character == '/')
        .map(|token| {
            token.trim_matches(|character: char| {
                !character.is_ascii_alphanumeric() && character != '.'
            })
        })
        .find(|token| {
            token.contains('.')
                && token.chars().any(|character| character.is_ascii_digit())
                && token
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
        })
        .map(str::to_owned)
}

fn cft_executable_path(install_dir: &Path, platform: &str) -> Option<PathBuf> {
    let (folder, relative) = match platform {
        "mac-arm64" => (
            "chrome-mac-arm64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
        "mac-x64" => (
            "chrome-mac-x64",
            "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        ),
        "linux64" => ("chrome-linux64", "chrome"),
        "win64" => ("chrome-win64", "chrome.exe"),
        _ => return None,
    };
    let direct = install_dir.join(folder).join(relative);
    if direct.is_file() {
        return Some(direct);
    }
    let executable_name = Path::new(relative).file_name()?.to_str()?;
    find_file_recursive(install_dir, executable_name, 8)
}

fn find_file_recursive(root: &Path, file_name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(root).ok()?;
    let mut dirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = entry.file_type().ok()?;
        if file_type.is_file() && entry.file_name().to_string_lossy() == file_name {
            return Some(path);
        }
        if file_type.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    for dir in dirs {
        if let Some(found) = find_file_recursive(&dir, file_name, depth - 1) {
            return Some(found);
        }
    }
    None
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let left_parts: Vec<u64> = left
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    let right_parts: Vec<u64> = right
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect();
    if !left_parts.is_empty() && !right_parts.is_empty() {
        left_parts.cmp(&right_parts)
    } else {
        left.cmp(right)
    }
}

fn ensure_private_dir(path: &Path) -> BrowserResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn ensure_executable_permissions(root: &Path, executable: &Path) -> BrowserResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fn mark_executable(path: &Path) -> std::io::Result<()> {
            let mut permissions = std::fs::metadata(path)?.permissions();
            let mode = permissions.mode();
            permissions.set_mode(mode | 0o755);
            std::fs::set_permissions(path, permissions)
        }
        mark_executable(executable)?;
        let mut stack = vec![(root.to_path_buf(), 0usize)];
        while let Some((directory, depth)) = stack.pop() {
            if depth > 8 {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_dir() {
                    stack.push((path, depth + 1));
                } else if file_type.is_file() {
                    let is_binary_dir = path
                        .components()
                        .any(|component| component.as_os_str() == "MacOS");
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if is_binary_dir
                        || name == "chrome"
                        || name == "chrome_crashpad_handler"
                        || name == "chrome.exe"
                    {
                        let _ = mark_executable(&path);
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (root, executable);
    }
    Ok(())
}

async fn extract_zip(zip_path: &Path, destination: &Path) -> BrowserResult<()> {
    let unzip_status = tokio::process::Command::new("unzip")
        .arg("-q")
        .arg("-o")
        .arg(zip_path)
        .arg("-d")
        .arg(destination)
        .status()
        .await;
    match unzip_status {
        Ok(status) if status.success() => return Ok(()),
        Ok(status) if cfg!(target_os = "macos") => {
            tracing::debug!(%status, "unzip failed for CfT archive, trying ditto");
        }
        Ok(status) => {
            return Err(BrowserError::Internal(format!(
                "unzip failed for Chrome for Testing archive with status {status}"
            )));
        }
        Err(error) if cfg!(target_os = "macos") => {
            tracing::debug!(%error, "unzip unavailable for CfT archive, trying ditto");
        }
        Err(error) => {
            return Err(BrowserError::Internal(format!(
                "failed to run unzip for Chrome for Testing archive: {error}"
            )));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let status = tokio::process::Command::new("ditto")
            .arg("-x")
            .arg("-k")
            .arg(zip_path)
            .arg(destination)
            .status()
            .await
            .map_err(|error| {
                BrowserError::Internal(format!("failed to run ditto for CfT archive: {error}"))
            })?;
        if !status.success() {
            return Err(BrowserError::Internal(format!(
                "ditto failed for Chrome for Testing archive with status {status}"
            )));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(BrowserError::Internal(
            "failed to extract Chrome for Testing archive".to_owned(),
        ))
    }
}

async fn remove_quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = tokio::process::Command::new("xattr")
            .arg("-dr")
            .arg("com.apple.quarantine")
            .arg(path)
            .status()
            .await;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
    }
}
