//! Provider CLI update maintenance.
//!
//! The service checks the installed built-in Codex, Claude Code, OpenCode and Antigravity CLIs
//! against their published versions, then runs the one compiled update command a client confirms
//! by digest. Only these compiled descriptors can execute; ACP agents and the Claude SDK bridge
//! report an unsupported state and never reach a process. Per-provider slots allow updates for
//! different providers to run in parallel while rejecting a duplicate for the same provider, output
//! is bounded to a trailing window, and success is reported only after a bounded
//! installed-version probe shows the fetched latest version. OpenCode's latest version is the v2
//! GitHub Releases channel (`anomalyco/opencode`), not the legacy npm package, and Antigravity's
//! comes from the official CLI auto-updater's stable-version banner.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use braid_core::ports::{ProviderMaintenance, ProviderRegistry};
use braid_core::proxy::{ProxyEnv, ProxyRuntime};
use braid_core::redaction::redact;
use braid_protocol::host::ProviderHealthStatus;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub use braid_protocol::rpc::{
    ProviderUpdateCheck, ProviderUpdateStart, UpdateAvailability, UpdateJob, UpdateJobStatus,
};

/// Budget one latest-version lookup gets before the provider reports an unknown state.
const LOOKUP_BUDGET: Duration = Duration::from_secs(4);
/// How long a fetched latest version is reused for the same provider.
const LATEST_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
/// Ceiling on one update command's wall clock.
const JOB_BOUND: Duration = Duration::from_secs(15 * 60);
/// Trailing output window reported for one job.
const OUTPUT_TAIL: usize = 16 * 1024;
/// Per-stream capture window kept while the command runs; larger than the reported tail.
const STREAM_CAPTURE: usize = 64 * 1024;
/// Update jobs retained for status reads, newest last.
const JOB_HISTORY: usize = 64;
/// Advisory shown after OpenCode's CLI changes under a running server.
const OPENCODE_RESTART_ADVISORY: &str =
    "Restart OpenCode so the running server uses the updated CLI.";
/// Largest version-metadata response accepted from a provider's distribution endpoint. GitHub's
/// per-release documents carry assets and notes (Codex and OpenCode exceed 64 KiB today), so the
/// cap is large enough to accept them while still bounding memory.
const LOOKUP_RESPONSE_CAP: usize = 512 * 1024;

/// Why a latest version could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupError {
    /// The request or the answer failed at the transport or status level.
    Failed,
    /// The answer did not carry a usable version.
    Invalid,
    /// The lookup exceeded its four-second budget.
    Timeout,
}

/// Result of running one update command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutcome {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why an update start was refused before anything ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// The provider has no compiled update descriptor.
    Unsupported,
    /// The provider is not installed, healthy and ready.
    NotReady,
    /// The confirmed digest is not this provider's compiled command digest.
    DigestMismatch,
    /// An update for this provider is already running on this host.
    Busy,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unsupported => "unsupported",
            Self::NotReady => "not_ready",
            Self::DigestMismatch => "digest_mismatch",
            Self::Busy => "busy",
        })
    }
}

/// Reads the latest published version of one provider.
#[async_trait]
pub trait LatestVersionLookup: Send + Sync {
    async fn latest_version(&self, provider_id: &str) -> Result<String, LookupError>;
}

/// Runs one compiled update command and returns its bounded outcome.
#[async_trait]
pub trait UpdateCommandRunner: Send + Sync {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String>;
}

/// Monotonic time source for the latest-version cache.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// Clock backed by the system's monotonic timer.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// One provider's compiled update command.
struct Descriptor {
    provider_id: &'static str,
    program: &'static str,
    args: &'static [&'static str],
}

impl Descriptor {
    /// The exact command text a client confirms.
    fn command(&self) -> String {
        let mut command = self.program.to_owned();
        for arg in self.args {
            command.push(' ');
            command.push_str(arg);
        }
        command
    }
}

/// The complete set of providers this build can update.
const DESCRIPTORS: &[Descriptor] = &[
    Descriptor {
        provider_id: "codex",
        program: "codex",
        args: &["update"],
    },
    Descriptor {
        provider_id: "claude",
        program: "claude",
        args: &["update"],
    },
    Descriptor {
        provider_id: "opencode",
        program: "opencode",
        args: &["upgrade"],
    },
    Descriptor {
        provider_id: "antigravity",
        program: "agy",
        args: &["update"],
    },
];

fn descriptor_for(provider_id: &str) -> Option<&'static Descriptor> {
    DESCRIPTORS
        .iter()
        .find(|descriptor| descriptor.provider_id == provider_id)
}

/// Lowercase hexadecimal SHA-256 of the exact command text.
fn command_digest(command: &str) -> String {
    hex::encode(Sha256::digest(command.as_bytes()))
}

/// Splits a version-bearing string into comparable numeric segments.
///
/// CLI probes prefix or suffix their version (`codex-cli 0.52.0`, `2.1.45 (Claude Code)`), so the
/// first dotted numeric run is used and a string without one is unparseable.
fn parse_version(value: &str) -> Option<Vec<u64>> {
    let bytes = value.as_bytes();
    let start = bytes.iter().position(u8::is_ascii_digit)?;
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut dots = 0usize;
    for byte in &bytes[start..] {
        match byte {
            b'0'..=b'9' => current.push(char::from(*byte)),
            b'.' if !current.is_empty() => {
                segments.push(current.parse().ok()?);
                current.clear();
                dots += 1;
            }
            _ => break,
        }
    }
    if current.is_empty() {
        return None;
    }
    segments.push(current.parse().ok()?);
    (dots > 0 || segments.len() > 1).then_some(segments)
}

/// Ordering of two parsed versions with missing segments treated as zero.
fn is_newer(candidate: &[u64], baseline: &[u64]) -> bool {
    let length = candidate.len().max(baseline.len());
    for index in 0..length {
        let candidate = candidate.get(index).copied().unwrap_or_default();
        let baseline = baseline.get(index).copied().unwrap_or_default();
        if candidate != baseline {
            return candidate > baseline;
        }
    }
    false
}

/// Parses an OpenCode release tag from the v2 GitHub Releases channel.
///
/// Only plain `v<major>.<minor>...` version tags are accepted, and only from the v2 line, so
/// component or preview release tags (`process-daemon-v0.6.1`, `cli-rs-v0.1.0-preview.6`) and
/// legacy v1 tags never surface as the latest version.
fn parse_opencode_release_tag(tag: &str) -> Option<String> {
    let version = tag.strip_prefix('v')?;
    if !version
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    let parsed = parse_version(version)?;
    (parsed.first().copied() == Some(2)).then(|| version.to_owned())
}

/// Extracts the latest OpenCode v2 version from a GitHub release document.
fn parse_opencode_latest(body: &str) -> Result<String, LookupError> {
    let body: serde_json::Value = serde_json::from_str(body).map_err(|_| LookupError::Invalid)?;
    let tag = body
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .ok_or(LookupError::Invalid)?;
    parse_opencode_release_tag(tag).ok_or(LookupError::Invalid)
}

/// Extracts the stable Antigravity CLI version from the auto-updater's plain-text banner
/// (`Antigravity CLI auto updater is running! Stable Version: 1.6.1. Rolled out to 100%`).
fn parse_antigravity_latest(body: &str) -> Result<String, LookupError> {
    let (_, rest) = body
        .split_once("Stable Version:")
        .ok_or(LookupError::Invalid)?;
    let token = rest
        .split_whitespace()
        .next()
        .ok_or(LookupError::Invalid)?
        .trim_end_matches('.');
    if token.is_empty()
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return Err(LookupError::Invalid);
    }
    parse_version(token)
        .map(|_| token.to_owned())
        .ok_or(LookupError::Invalid)
}

/// Read the provider adapter's reported version after an update.
async fn adapter_version(registry: &dyn ProviderRegistry, provider: &str) -> Option<Vec<u64>> {
    let adapter = registry.get(provider)?;
    let health = tokio::time::timeout(LOOKUP_BUDGET, adapter.probe_health())
        .await
        .ok()?;
    if health.status != ProviderHealthStatus::Ready {
        return None;
    }
    health.detail.as_deref().and_then(parse_version)
}

/// Ask a compiled CLI for its installed version through the injected runner.
///
/// The probe is the read-only `--version` invocation; it never runs an update command. It shares
/// the latest-version budget so a wedged CLI cannot hang the check or hold the update slot open.
async fn probe_cli_version(runner: &dyn UpdateCommandRunner, program: &str) -> Option<String> {
    let args = ["--version".to_owned()];
    let outcome = tokio::time::timeout(LOOKUP_BUDGET, runner.run(program, &args))
        .await
        .ok()?
        .ok()?;
    if outcome.exit_code != 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&outcome.stdout);
    let version = text.trim();
    parse_version(version).map(|_| version.to_owned())
}

struct CachedLatest {
    fetched_at: Instant,
    raw: String,
}

/// A bounded trailing window over one byte stream.
struct TailBuffer {
    bytes: Vec<u8>,
    capacity: usize,
}

impl TailBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            bytes: Vec::new(),
            capacity,
        }
    }

    fn extend(&mut self, chunk: &[u8]) {
        if chunk.len() >= self.capacity {
            self.bytes.clear();
            self.bytes
                .extend_from_slice(&chunk[chunk.len() - self.capacity..]);
            return;
        }
        let excess = (self.bytes.len() + chunk.len()).saturating_sub(self.capacity);
        if excess > 0 {
            self.bytes.drain(..excess);
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn into_string(self) -> String {
        // `Vec<u8>` holds raw command output; a lossy decode keeps the newest bytes readable, and
        // the trailing window is trimmed again so the decoded text stays inside the same bound.
        let mut text = String::from_utf8_lossy(&self.bytes).into_owned();
        let excess = text.len().saturating_sub(OUTPUT_TAIL);
        if excess > 0 {
            let cut = text
                .char_indices()
                .find(|(index, _)| *index >= excess)
                .map(|(index, _)| index)
                .unwrap_or(text.len());
            text.drain(..cut);
        }
        text
    }
}

/// Jobs retained for status reads, bounded to the newest [`JOB_HISTORY`] entries.
#[derive(Default)]
struct JobStore {
    jobs: HashMap<String, UpdateJob>,
    order: VecDeque<String>,
}

impl JobStore {
    fn insert(&mut self, job_id: String, job: UpdateJob) {
        if self.jobs.insert(job_id.clone(), job).is_none() {
            self.order.push_back(job_id);
        }
        while self.order.len() > JOB_HISTORY {
            if let Some(expired) = self.order.pop_front() {
                self.jobs.remove(&expired);
            }
        }
    }

    fn update(&mut self, job_id: &str, job: UpdateJob) {
        if self.jobs.contains_key(job_id) {
            self.jobs.insert(job_id.to_owned(), job);
        }
    }
}

/// Clears the provider's update slot when the job task ends, including an unwound path.
struct RunningGuard {
    running: Arc<Mutex<HashSet<String>>>,
    provider_id: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.provider_id);
    }
}

/// Provider update checks, the compiled commands and the jobs they started.
pub struct ProviderMaintenanceService {
    registry: Arc<dyn ProviderRegistry>,
    lookup: Arc<dyn LatestVersionLookup>,
    runner: Arc<dyn UpdateCommandRunner>,
    clock: Arc<dyn Clock>,
    cache: Mutex<HashMap<String, CachedLatest>>,
    jobs: Arc<Mutex<JobStore>>,
    running: Arc<Mutex<HashSet<String>>>,
}

impl ProviderMaintenanceService {
    /// Wire a service over explicit probe, execution and time boundaries.
    pub fn new(
        registry: Arc<dyn ProviderRegistry>,
        lookup: Arc<dyn LatestVersionLookup>,
        runner: Arc<dyn UpdateCommandRunner>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            registry,
            lookup,
            runner,
            clock,
            cache: Mutex::new(HashMap::new()),
            jobs: Arc::new(Mutex::new(JobStore::default())),
            running: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Wire the service for a running host: real HTTP lookups, real processes and system time.
    pub fn production(registry: Arc<dyn ProviderRegistry>) -> Self {
        Self::new(
            registry,
            Arc::new(HttpLatestVersionLookup::new()),
            Arc::new(ProcessUpdateRunner),
            Arc::new(SystemClock),
        )
    }

    /// Wire the production service routed through the host proxy relay.
    pub fn production_with_proxy(
        registry: Arc<dyn ProviderRegistry>,
        proxy: &Arc<ProxyRuntime>,
    ) -> Self {
        Self::new(
            registry,
            Arc::new(HttpLatestVersionLookup::with_proxy(proxy)),
            Arc::new(ProxiedUpdateRunner {
                proxy_env: proxy.proxy_env(),
            }),
            Arc::new(SystemClock),
        )
    }

    /// Report every registry provider's installed and published versions.
    pub async fn check(&self) -> Vec<ProviderUpdateCheck> {
        let summaries = self.registry.refresh().await;
        let mut checks = Vec::with_capacity(summaries.len());
        for summary in summaries {
            let descriptor = descriptor_for(&summary.provider_id);
            if descriptor.is_none() || summary.health.status != ProviderHealthStatus::Ready {
                checks.push(ProviderUpdateCheck {
                    provider_id: summary.provider_id,
                    installed_version: summary.version,
                    latest_version: None,
                    availability: UpdateAvailability::Unsupported,
                    command: None,
                    command_digest: None,
                });
                continue;
            }
            let descriptor = descriptor.expect("checked above");
            // OpenCode's summary version is often the server URL, an IP address or the CLI path,
            // not a version, so its CLI is always asked and the summary is never parsed.
            let (installed_text, installed_version) = if descriptor.provider_id == "opencode" {
                let probed = probe_cli_version(self.runner.as_ref(), descriptor.program).await;
                let parsed = probed.as_deref().and_then(parse_version);
                (probed, parsed)
            } else {
                let parsed = summary.version.as_deref().and_then(parse_version);
                (summary.version.clone(), parsed)
            };
            let Some(installed_version) = installed_version else {
                checks.push(ProviderUpdateCheck {
                    provider_id: summary.provider_id,
                    installed_version: installed_text,
                    latest_version: None,
                    availability: UpdateAvailability::Unknown,
                    command: None,
                    command_digest: None,
                });
                continue;
            };
            let latest = self.fetched_latest(&summary.provider_id).await;
            let Some(latest_raw) = latest else {
                checks.push(ProviderUpdateCheck {
                    provider_id: summary.provider_id,
                    installed_version: installed_text,
                    latest_version: None,
                    availability: UpdateAvailability::Unknown,
                    command: None,
                    command_digest: None,
                });
                continue;
            };
            let latest_version = parse_version(&latest_raw);
            let available = latest_version
                .as_deref()
                .is_some_and(|latest| is_newer(latest, &installed_version));
            let command = descriptor.command();
            checks.push(ProviderUpdateCheck {
                provider_id: summary.provider_id,
                installed_version: installed_text,
                latest_version: Some(latest_raw),
                availability: if available {
                    UpdateAvailability::Available
                } else if latest_version.is_some() {
                    UpdateAvailability::UpToDate
                } else {
                    UpdateAvailability::Unknown
                },
                command: available.then(|| command.clone()),
                command_digest: available.then(|| command_digest(&command)),
            });
        }
        checks
    }

    /// Start the confirmed compiled update, or report why nothing ran.
    pub async fn start(
        &self,
        provider_id: &str,
        confirmed_digest: &str,
    ) -> Result<String, StartError> {
        let descriptor = descriptor_for(provider_id).ok_or(StartError::Unsupported)?;
        let summaries = self.registry.refresh().await;
        let ready = summaries.iter().any(|summary| {
            summary.provider_id == provider_id
                && summary.health.status == ProviderHealthStatus::Ready
        });
        if !ready {
            return Err(StartError::NotReady);
        }
        let command = descriptor.command();
        if command_digest(&command) != confirmed_digest {
            return Err(StartError::DigestMismatch);
        }
        // Success is reported only against the version the client was shown, so a confirmed start
        // without a recent check fetches that baseline before the job begins.
        let Some(expected_latest) = self.fetched_latest(provider_id).await else {
            return Err(StartError::NotReady);
        };
        {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if !running.insert(provider_id.to_owned()) {
                return Err(StartError::Busy);
            }
        }

        let job_id = uuid::Uuid::now_v7().to_string();
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(
            job_id.clone(),
            UpdateJob {
                job_id: job_id.clone(),
                provider_id: provider_id.to_owned(),
                status: UpdateJobStatus::Running,
                output_tail: String::new(),
                restart_advisory: None,
            },
        );

        let registry = Arc::clone(&self.registry);
        let runner = Arc::clone(&self.runner);
        let jobs = Arc::clone(&self.jobs);
        let running = Arc::clone(&self.running);
        let provider = provider_id.to_owned();
        let program = descriptor.program.to_owned();
        let task_job_id = job_id.clone();
        let args: Vec<String> = descriptor
            .args
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect();
        tokio::spawn(async move {
            let _running = RunningGuard {
                running,
                provider_id: provider.clone(),
            };
            let outcome = tokio::time::timeout(JOB_BOUND, runner.run(&program, &args)).await;
            let (exit_code, output_tail) = match outcome {
                Ok(Ok(outcome)) => {
                    let mut combined = outcome.stdout;
                    combined.extend_from_slice(&outcome.stderr);
                    let mut tail = TailBuffer::new(OUTPUT_TAIL);
                    tail.extend(&combined);
                    (Some(outcome.exit_code), tail.into_string())
                }
                Ok(Err(error)) => (None, redact(&error)),
                Err(_) => (
                    None,
                    "the update command exceeded its time bound".to_owned(),
                ),
            };

            let status = if exit_code == Some(0) {
                // A registry refresh may still serve its throttled catalog, so verification reads
                // the installed version fresh. OpenCode's adapter detail is an attached URL or
                // executable path rather than a version, and Antigravity's full health probe runs
                // the slow `agy models` catalog fetch, so both providers' own bounded `--version`
                // probe is authoritative; a timed-out or failed probe verifies nothing.
                let probe = if matches!(provider.as_str(), "opencode" | "antigravity") {
                    probe_cli_version(runner.as_ref(), &program)
                        .await
                        .and_then(|raw| parse_version(&raw))
                } else {
                    adapter_version(registry.as_ref(), &provider).await
                };
                match parse_version(&expected_latest) {
                    None => UpdateJobStatus::Failed,
                    Some(latest) => match probe {
                        Some(probe) if !is_newer(&latest, &probe) => UpdateJobStatus::Succeeded,
                        _ => UpdateJobStatus::Failed,
                    },
                }
            } else {
                UpdateJobStatus::Failed
            };
            let restart_advisory = (status == UpdateJobStatus::Succeeded && provider == "opencode")
                .then(|| OPENCODE_RESTART_ADVISORY.to_owned());
            jobs.lock().unwrap_or_else(|e| e.into_inner()).update(
                &task_job_id,
                UpdateJob {
                    job_id: task_job_id.clone(),
                    provider_id: provider,
                    status,
                    output_tail,
                    restart_advisory,
                },
            );
        });
        Ok(job_id)
    }

    /// Read one update job.
    pub async fn status(&self, job_id: &str) -> Option<UpdateJob> {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .jobs
            .get(job_id)
            .cloned()
    }

    /// Reuse a fresh cached latest version, otherwise perform one bounded lookup.
    async fn fetched_latest(&self, provider_id: &str) -> Option<String> {
        if let Some(cached) = self.cached_latest(provider_id) {
            return Some(cached);
        }
        let fetched = tokio::time::timeout(LOOKUP_BUDGET, self.lookup.latest_version(provider_id))
            .await
            .ok()?
            .ok()?;
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).insert(
            provider_id.to_owned(),
            CachedLatest {
                fetched_at: self.clock.now(),
                raw: fetched.clone(),
            },
        );
        Some(fetched)
    }

    /// A cached latest version still inside the reuse window, without performing a lookup.
    fn cached_latest(&self, provider_id: &str) -> Option<String> {
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let cached = cache.get(provider_id)?;
        (self
            .clock
            .now()
            .saturating_duration_since(cached.fetched_at)
            < LATEST_CACHE_TTL)
            .then(|| cached.raw.clone())
    }
}

impl ProviderMaintenance for ProviderMaintenanceService {
    fn check<'a>(&'a self) -> Pin<Box<dyn Future<Output = Vec<ProviderUpdateCheck>> + Send + 'a>> {
        Box::pin(async move { ProviderMaintenanceService::check(self).await })
    }

    fn start<'a>(
        &'a self,
        provider_id: &'a str,
        command_digest: &'a str,
    ) -> Pin<Box<dyn Future<Output = ProviderUpdateStart> + Send + 'a>> {
        Box::pin(async move {
            match ProviderMaintenanceService::start(self, provider_id, command_digest).await {
                Ok(job_id) => ProviderUpdateStart::Accepted { job_id },
                Err(error) => ProviderUpdateStart::Rejected {
                    reason: error.to_string(),
                },
            }
        })
    }

    fn status<'a>(
        &'a self,
        job_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<UpdateJob>> + Send + 'a>> {
        Box::pin(async move { ProviderMaintenanceService::status(self, job_id).await })
    }
}

/// Latest published versions from each provider's own distribution endpoint.
pub struct HttpLatestVersionLookup {
    client: reqwest::Client,
}

impl Default for HttpLatestVersionLookup {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpLatestVersionLookup {
    /// Build a lookup client configured for the host proxy relay.
    pub fn with_proxy(proxy: &ProxyRuntime) -> Self {
        let client = proxy
            .configure_reqwest(
                reqwest::Client::builder()
                    .timeout(LOOKUP_BUDGET)
                    .redirect(reqwest::redirect::Policy::none()),
            )
            .build()
            .expect("build provider update lookup client");
        Self { client }
    }

    pub fn new() -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(LOOKUP_BUDGET)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
        }
    }

    async fn text(&self, url: &str) -> Result<String, LookupError> {
        let mut response = self
            .client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/json, text/plain")
            .header(
                reqwest::header::USER_AGENT,
                concat!("braid/", env!("CARGO_PKG_VERSION")),
            )
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    LookupError::Timeout
                } else {
                    LookupError::Failed
                }
            })?;
        if !response.status().is_success() {
            return Err(LookupError::Failed);
        }
        if response
            .content_length()
            .is_some_and(|length| length > LOOKUP_RESPONSE_CAP as u64)
        {
            return Err(LookupError::Failed);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            if error.is_timeout() {
                LookupError::Timeout
            } else {
                LookupError::Failed
            }
        })? {
            if body.len().saturating_add(chunk.len()) > LOOKUP_RESPONSE_CAP {
                return Err(LookupError::Failed);
            }
            body.extend_from_slice(&chunk);
        }
        String::from_utf8(body).map_err(|_| LookupError::Failed)
    }

    /// Codex publishes its release on GitHub, whose latest-release document carries `tag_name`.
    async fn codex(&self) -> Result<String, LookupError> {
        const URL: &str = "https://api.github.com/repos/openai/codex/releases/latest";
        let body: serde_json::Value =
            serde_json::from_str(&self.text(URL).await?).map_err(|_| LookupError::Invalid)?;
        let tag = body
            .get("tag_name")
            .and_then(serde_json::Value::as_str)
            .ok_or(LookupError::Invalid)?;
        let version = tag
            .strip_prefix("rust-v")
            .or_else(|| tag.strip_prefix('v'))
            .unwrap_or(tag);
        parse_version(version)
            .map(|_| version.to_owned())
            .ok_or(LookupError::Invalid)
    }

    /// Claude Code publishes a plain-text `latest` pointer beside its release manifests.
    async fn claude(&self) -> Result<String, LookupError> {
        const URL: &str = "https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/claude-code-releases/latest";
        let version = self.text(URL).await?;
        let version = version.trim();
        parse_version(version)
            .map(|_| version.to_owned())
            .ok_or(LookupError::Invalid)
    }

    /// OpenCode's current line is v2, published as GitHub Releases on `anomalyco/opencode`.
    async fn opencode(&self) -> Result<String, LookupError> {
        const URL: &str = "https://api.github.com/repos/anomalyco/opencode/releases/latest";
        parse_opencode_latest(&self.text(URL).await?)
    }

    /// Antigravity's official CLI auto-updater banner names the stable version it serves.
    async fn antigravity(&self) -> Result<String, LookupError> {
        const URL: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app";
        parse_antigravity_latest(&self.text(URL).await?)
    }
}

#[async_trait]
impl LatestVersionLookup for HttpLatestVersionLookup {
    async fn latest_version(&self, provider_id: &str) -> Result<String, LookupError> {
        match provider_id {
            "codex" => self.codex().await,
            "claude" => self.claude().await,
            "opencode" => self.opencode().await,
            "antigravity" => self.antigravity().await,
            _ => Err(LookupError::Invalid),
        }
    }
}

/// Runs the compiled update command as a child process.
///
/// The child is started as its own process group (`setsid`) and the whole group is killed when
/// this future is dropped, which is how the bounded job stops a command that outlives its budget;
/// stdin stays closed so an updater never waits for a terminal. Captured output is redacted and
/// returned encoded as UTF-8.
pub struct ProcessUpdateRunner;

/// Runs a provider update command with the host proxy environment injected.
pub struct ProxiedUpdateRunner {
    proxy_env: ProxyEnv,
}

/// Kills the child's process group when the future is dropped before the command exits.
#[cfg(unix)]
struct ProcessGroupGuard {
    pgid: i32,
    armed: bool,
}

#[cfg(unix)]
impl ProcessGroupGuard {
    fn new(pid: u32) -> Self {
        Self {
            pgid: pid as i32,
            armed: pid > 1,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.armed && self.pgid > 1 {
            // SAFETY: `setsid` made the child leader of its own process group, so signalling
            // `-pgid` reaches only the update command and the children it spawned.
            unsafe {
                libc::kill(-self.pgid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(not(unix))]
struct ProcessGroupGuard;

#[cfg(not(unix))]
impl ProcessGroupGuard {
    fn new(_pid: u32) -> Self {
        Self
    }

    fn disarm(&mut self) {}
}

fn redact_bytes(bytes: Vec<u8>) -> Vec<u8> {
    if bytes.is_empty() {
        return bytes;
    }
    redact(&String::from_utf8_lossy(&bytes)).into_bytes()
}

#[async_trait]
impl UpdateCommandRunner for ProcessUpdateRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String> {
        run_update_command(program, args, &ProxyEnv::default()).await
    }
}

#[async_trait]
impl UpdateCommandRunner for ProxiedUpdateRunner {
    async fn run(&self, program: &str, args: &[String]) -> Result<CommandOutcome, String> {
        run_update_command(program, args, &self.proxy_env).await
    }
}

async fn run_update_command(
    program: &str,
    args: &[String],
    proxy_env: &ProxyEnv,
) -> Result<CommandOutcome, String> {
    {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        proxy_env.apply_tokio(&mut command);
        #[cfg(unix)]
        unsafe {
            // SAFETY: `pre_exec` runs between `fork` and `exec`, so the closure may only call
            // async-signal-safe functions; `setsid` is async-signal-safe and creates the process
            // group the guard later signals.
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command
            .spawn()
            .map_err(|error| redact(&format!("failed to start {program}: {error}")))?;
        let mut group = ProcessGroupGuard::new(child.id().unwrap_or(0));
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "the update command has no stdout pipe".to_owned())?;
        let mut stderr = child
            .stderr
            .take()
            .ok_or_else(|| "the update command has no stderr pipe".to_owned())?;

        let mut out = TailBuffer::new(STREAM_CAPTURE);
        let mut err = TailBuffer::new(STREAM_CAPTURE);
        let mut out_chunk = [0u8; 8192];
        let mut err_chunk = [0u8; 8192];
        let mut out_open = true;
        let mut err_open = true;
        while out_open || err_open {
            tokio::select! {
                read = stdout.read(&mut out_chunk), if out_open => {
                    let read = read.map_err(|error| redact(&format!("reading stdout: {error}")))?;
                    if read == 0 {
                        out_open = false;
                    } else {
                        out.extend(&out_chunk[..read]);
                    }
                }
                read = stderr.read(&mut err_chunk), if err_open => {
                    let read = read.map_err(|error| redact(&format!("reading stderr: {error}")))?;
                    if read == 0 {
                        err_open = false;
                    } else {
                        err.extend(&err_chunk[..read]);
                    }
                }
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|error| redact(&format!("waiting for {program}: {error}")))?;
        group.disarm();
        Ok(CommandOutcome {
            exit_code: status.code().unwrap_or(-1),
            stdout: redact_bytes(out.bytes),
            stderr: redact_bytes(err.bytes),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    async fn serve(routes: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        format!("http://{address}")
    }

    #[tokio::test]
    async fn latest_version_lookup_rejects_redirects_and_oversized_responses() {
        let app = axum::Router::new()
            .route(
                "/redirect",
                axum::routing::get(|| async { axum::response::Redirect::to("/version") }),
            )
            .route("/version", axum::routing::get(|| async { "1.2.3" }))
            .route(
                "/big",
                axum::routing::get(|| async { "v".repeat(LOOKUP_RESPONSE_CAP + 1) }),
            );
        let base = serve(app).await;
        let lookup = HttpLatestVersionLookup::new();

        assert_eq!(
            lookup.text(&format!("{base}/redirect")).await,
            Err(LookupError::Failed),
            "a redirect must not be followed"
        );
        assert_eq!(
            lookup.text(&format!("{base}/big")).await,
            Err(LookupError::Failed),
            "a response above the size cap must be rejected"
        );
        assert_eq!(
            lookup.text(&format!("{base}/version")).await,
            Ok("1.2.3".to_owned())
        );
    }

    #[test]
    fn opencode_release_tags_accept_only_plain_v2_versions() {
        assert_eq!(
            parse_opencode_release_tag("v2.6.3"),
            Some("2.6.3".to_owned())
        );
        for rejected in [
            "process-daemon-v0.6.1",
            "cli-rs-v0.1.0-preview.6",
            "v1.19.6",
            "2.6.3",
            "v2.6.3-preview.1",
            "v2",
        ] {
            assert_eq!(
                parse_opencode_release_tag(rejected),
                None,
                "{rejected} must not be accepted as the latest v2 release"
            );
        }
    }

    #[test]
    fn opencode_release_document_extracts_only_v2_versions() {
        assert_eq!(
            parse_opencode_latest(r#"{"tag_name":"v2.6.3","assets":[{}]}"#),
            Ok("2.6.3".to_owned())
        );
        assert_eq!(
            parse_opencode_latest(r#"{"tag_name":"process-daemon-v0.6.1"}"#),
            Err(LookupError::Invalid)
        );
        assert_eq!(parse_opencode_latest("{}"), Err(LookupError::Invalid));
        assert_eq!(parse_opencode_latest("not json"), Err(LookupError::Invalid));
    }

    #[test]
    fn antigravity_banner_extracts_stable_version() {
        assert_eq!(
            parse_antigravity_latest(
                "Antigravity CLI auto updater is running! Stable Version: 1.6.1. Rolled out to 100%"
            ),
            Ok("1.6.1".to_owned())
        );
        for rejected in [
            "",
            "Antigravity CLI auto updater is running!",
            "Stable Version: . Rolled out to 100%",
            "Stable Version: 1.6.1-preview. Rolled out to 100%",
            "Stable Version: one. Rolled out to 100%",
            "Stable Version: 1. Rolled out to 100%",
        ] {
            assert_eq!(
                parse_antigravity_latest(rejected),
                Err(LookupError::Invalid),
                "{rejected:?} must not be accepted as the latest version"
            );
        }
    }

    #[test]
    fn version_ordering_covers_v2_and_v1_installs_against_v2_latest() {
        let latest = parse_version("2.6.3").expect("latest version");
        assert!(is_newer(
            &latest,
            &parse_version("2.5.1").expect("v2 installed")
        ));
        assert!(is_newer(
            &latest,
            &parse_version("1.19.6").expect("v1 installed")
        ));
        assert!(!is_newer(
            &latest,
            &parse_version("2.6.3").expect("up to date")
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_update_runner_redacts_credentials_from_output() {
        let token = "sk-live-0123456789abcdef0123456789abcdef";
        let outcome = ProcessUpdateRunner
            .run(
                "sh",
                &[
                    "-c".to_owned(),
                    format!("echo 'Authorization: Bearer {token}'"),
                ],
            )
            .await
            .expect("runner should execute");
        assert_eq!(outcome.exit_code, 0);
        let stdout = String::from_utf8_lossy(&outcome.stdout);
        assert!(
            !stdout.contains(token),
            "credential leaked through update output: {stdout}"
        );
        assert!(
            stdout.contains("[redacted]"),
            "expected the shared redaction marker: {stdout}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_update_runner_kills_the_process_group_when_the_future_is_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("child.pid");
        let script = format!("sleep 30 & echo $! > \"{}\"; wait", pid_file.display());
        let args = vec!["-c".to_owned(), script];
        let bounded = tokio::time::timeout(
            Duration::from_millis(500),
            ProcessUpdateRunner.run("sh", &args),
        )
        .await;
        assert!(
            bounded.is_err(),
            "the runner should be dropped by the bound"
        );

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("background child pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            // SAFETY: `kill(pid, 0)` only probes whether the recorded child exists.
            let running = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
            if !running || Instant::now() >= deadline {
                assert!(
                    !running,
                    "background child {pid} in the update process group must be killed"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
