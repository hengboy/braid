//! Adapter registry exposed to the host runtime.
//!
//! The registry owns the adapters a host can dispatch to and caches the provider summaries derived
//! from their health, version, model and capability probes.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use braid_core::ports::{ProviderAdapter, ProviderRegistry};
use braid_protocol::host::{ProviderHealthStatus, ProviderSummary};

use braid_core::proxy::ProxyRuntime;

use crate::bridge::ClaudeSdkBridgeAdapter;
use crate::claude_cli::ClaudeCliAdapter;
use crate::codex::CodexAdapter;
use crate::process::{DEFAULT_IDLE_REAP, WatchdogTimeouts};

/// Pause between two maintenance passes of an adapter.
///
/// A pass that finds no finished child returns immediately, while a finished one waits out its own
/// reap budget, so this pause only bounds how late a newly finished child is noticed.
const MAINTENANCE_PAUSE: Duration = Duration::from_secs(5);

/// How long a discovered provider catalog stays fresh.
///
/// A client-triggered refresh inside this window returns the cached catalog, so opening a model
/// picker repeatedly does not re-probe every provider each time.
const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Schema version of the persisted provider catalog.
///
/// A file written by another version is ignored rather than interpreted, because the envelope and
/// the summary shape can drift between releases. Version 2 added the catalog authority flag, so a
/// catalog written before it cannot tell a real provider list from a degraded one.
const CATALOG_CACHE_VERSION: u32 = 2;

/// Largest catalog file the registry reads or writes.
///
/// A provider list is small; anything above this is treated as corrupt state instead of parsed.
const CATALOG_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// On-disk envelope of the last discovered provider catalog.
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedCatalog {
    version: u32,
    server_version: String,
    providers: Vec<ProviderSummary>,
}

/// Configurable runtime budgets applied to the adapters the registry creates itself.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeLimits {
    pub watchdog: WatchdogTimeouts,
    pub idle_reap: Duration,
    pub background_wait: Duration,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            watchdog: WatchdogTimeouts::default(),
            idle_reap: DEFAULT_IDLE_REAP,
            background_wait: Duration::from_secs(3600),
        }
    }
}

/// Whether a discovery may ask adapters for an interactive, on-demand catalog read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoveryMode {
    /// Background or maintenance discovery: never starts a managed server.
    Passive,
    /// Explicit picker refresh: an installed provider with a degraded catalog may start its server.
    OnDemand,
}

/// Registration of the optional Claude Agent SDK bridge adapter.
#[derive(Debug, Clone, Default)]
struct SdkBridgeSetting {
    enabled: bool,
    executable: Option<PathBuf>,
}

/// The provider adapters of one host, with lazily refreshed summaries.
#[derive(Default)]
pub struct AdapterRegistry {
    providers: RwLock<Vec<Arc<dyn ProviderAdapter>>>,
    summaries: RwLock<Vec<ProviderSummary>>,
    limits: RuntimeLimits,
    sdk_bridge: SdkBridgeSetting,
    proxy: Option<Arc<ProxyRuntime>>,
    maintenance_started: AtomicBool,
    /// Serializes discovery so two overlapping refreshes never probe the adapters at once.
    refresh_lock: tokio::sync::Mutex<()>,
    /// Monotonic instant of the last successful discovery that produced summaries.
    last_refresh: std::sync::Mutex<Option<Instant>>,
    /// Optional path of the persisted catalog hydrated at construction and rewritten after discovery.
    catalog_cache: Option<PathBuf>,
    /// Whether the initial summaries came from the persisted catalog instead of a probe.
    hydrated: bool,
    /// Bumped after a discovery commits summaries that differ from the previous ones.
    catalog_tx: tokio::sync::watch::Sender<u64>,
}

impl AdapterRegistry {
    /// Creates a registry over explicitly registered adapters.
    pub fn with_providers(providers: Vec<Arc<dyn ProviderAdapter>>) -> Self {
        Self {
            providers: RwLock::new(providers),
            summaries: RwLock::new(Vec::new()),
            limits: RuntimeLimits::default(),
            sdk_bridge: SdkBridgeSetting::default(),
            proxy: None,
            maintenance_started: AtomicBool::new(false),
            refresh_lock: tokio::sync::Mutex::new(()),
            last_refresh: std::sync::Mutex::new(None),
            catalog_cache: None,
            hydrated: false,
            catalog_tx: tokio::sync::watch::channel(0).0,
        }
    }

    /// Subscribe to catalog changes.
    ///
    /// The value is a generation counter: it moves only when a discovery commits summaries that
    /// differ from the ones already cached, so a reader that awaits `changed()` learns exactly when
    /// a provider catalog was replaced instead of polling [`ProviderRegistry::summaries`].
    pub fn watch_catalog(&self) -> tokio::sync::watch::Receiver<u64> {
        self.catalog_tx.subscribe()
    }

    /// Registers the Claude Agent SDK bridge adapter when it is both enabled and installed.
    ///
    /// The bridge stays optional: a disabled setting or a missing executable keeps the adapter
    /// absent while the native `claude` provider remains registered either way.
    pub fn with_sdk_bridge(mut self, enabled: bool, executable: Option<PathBuf>) -> Self {
        self.sdk_bridge = SdkBridgeSetting {
            enabled,
            executable,
        };
        self
    }

    /// Routes adapters the registry builds itself through the host proxy relay.
    pub fn with_proxy(mut self, proxy: Option<Arc<ProxyRuntime>>) -> Self {
        self.proxy = proxy;
        self
    }

    /// Applies configurable watchdog and idle-reap budgets to the built-in adapters.
    ///
    /// Only adapters the registry instantiates for missing providers use these limits; explicitly
    /// registered adapters keep their own configuration.
    pub fn with_runtime_limits(mut self, limits: RuntimeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Loads the last discovered catalog from `path` so summaries are available before probing.
    ///
    /// The catalog is filtered to the ids [`Self::effective_adapters`] resolves, so a provider
    /// removed from the configuration disappears instead of lingering from the previous run.
    /// Hydration does not seed the refresh window: the first [`Self::refresh`] still probes the
    /// adapters, and a missing, corrupt, oversized or version-mismatched file leaves the registry
    /// empty exactly as an unhinted registry would be.
    ///
    /// Call this after [`Self::with_sdk_bridge`] and [`Self::with_runtime_limits`], because the
    /// filter reads the effective adapter set those two build.
    pub fn with_catalog_cache(mut self, path: PathBuf) -> Self {
        self.catalog_cache = Some(path.clone());
        if let Some(providers) = load_catalog(&path) {
            let ids: Vec<&str> = self
                .effective_adapters()
                .iter()
                .map(|adapter| adapter.provider_id())
                .collect();
            let filtered: Vec<ProviderSummary> = providers
                .into_iter()
                .filter(|summary| ids.contains(&summary.provider_id.as_str()))
                .collect();
            if !filtered.is_empty() {
                *self
                    .summaries
                    .write()
                    .unwrap_or_else(|poison| poison.into_inner()) = filtered;
                self.hydrated = true;
            }
        }
        self
    }

    /// Whether construction installed the persisted catalog before any adapter probe.
    ///
    /// A later [`Self::discover`] replaces those summaries, so the host reads this immediately
    /// after construction to choose between serving now and probing on the startup path.
    pub fn hydrated_from_cache(&self) -> bool {
        self.hydrated
    }

    /// Probes every known adapter and caches the resulting summaries.
    ///
    /// Built-in Codex and Claude adapters are instantiated when they were not registered
    /// explicitly, so a host always reports both providers even when one is not installed. A
    /// successful discovery seeds the refresh window, so a caller asking seconds later is served
    /// these summaries instead of probing every adapter again. Discovery is passive: it never
    /// asks an adapter to start a managed server for a catalog read.
    pub async fn discover(&self) -> Vec<ProviderSummary> {
        self.discover_mode(DiscoveryMode::Passive).await
    }

    /// Probes every adapter for an explicit operator refresh, allowing on-demand listing.
    async fn discover_mode(&self, mode: DiscoveryMode) -> Vec<ProviderSummary> {
        let adapters = self.effective_adapters();
        let previous = self.summaries();
        let mut summaries = Vec::with_capacity(adapters.len());
        for adapter in &adapters {
            let provider_id = adapter.provider_id();
            let prior = previous
                .iter()
                .find(|summary| summary.provider_id == provider_id);
            let health = adapter.probe_health().await;
            let version = (health.status == ProviderHealthStatus::Ready)
                .then(|| health.detail.clone())
                .flatten();
            // Only an installed provider whose current cached catalog is not authoritative may run
            // the interactive listing; passive discovery and every other provider stay on the
            // non-spawning path.
            let interactive = mode == DiscoveryMode::OnDemand
                && prior.is_some_and(|summary| {
                    summary.health.status != ProviderHealthStatus::NotInstalled
                        && (!summary.catalog_is_authoritative || summary.models.is_empty())
                });
            let listing = if interactive {
                adapter.list_models_on_demand().await
            } else {
                adapter.list_models().await
            };
            // A listing error publishes no models, and a catalog holding only the adapter's
            // neutral placeholder means the real one could not be read; both are non-authoritative.
            // Otherwise the adapter reported what the provider actually offers.
            let (models, catalog_is_authoritative) = match listing {
                Ok(models) => {
                    let placeholder_only = adapter
                        .placeholder_model_id()
                        .is_some_and(|id| models.len() == 1 && models[0].model_id == id);
                    (models, !placeholder_only)
                }
                Err(_) => (Vec::new(), false),
            };
            let summary = ProviderSummary {
                provider_id: provider_id.to_owned(),
                display_name: display_name(provider_id),
                version,
                health,
                capabilities: adapter.capabilities(),
                models,
                catalog_is_authoritative,
            };
            summaries.push(summary);
        }
        // Re-read the committed summaries at commit time: a slower passive probe that started
        // before an on-demand refresh may have observed the old placeholder, and its commit must
        // still preserve the authoritative catalog the other discovery already published.
        let committed = self.summaries();
        for summary in &mut summaries {
            let Some(prev) = committed
                .iter()
                .find(|candidate| candidate.provider_id == summary.provider_id)
            else {
                continue;
            };
            // A transient placeholder or failed listing must never erase the last authoritative
            // catalog of an installed provider (for example after the idle reaper stopped a
            // managed server). Only an explicit NotInstalled health clears the remembered models.
            if summary.health.status != ProviderHealthStatus::NotInstalled
                && (!summary.catalog_is_authoritative || summary.models.is_empty())
                && prev.catalog_is_authoritative
                && !prev.models.is_empty()
            {
                summary.models = prev.models.clone();
                summary.catalog_is_authoritative = true;
            }
        }
        *self
            .providers
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = adapters;
        *self
            .summaries
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = summaries.clone();
        *self
            .last_refresh
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(Instant::now());
        persist_catalog(self.catalog_cache.as_deref(), &summaries);
        if committed != summaries {
            self.catalog_tx
                .send_modify(|generation| *generation = generation.wrapping_add(1));
        }
        summaries
    }

    /// Return the current provider summaries, running discovery only once the cache aged out.
    ///
    /// `now` is the monotonic instant the caller treats as current, so staleness is evaluated from
    /// instants rather than from a wall-clock wait. Discovery runs under one lock that re-checks
    /// freshness after it is acquired, so an overlapping caller inside the window returns the
    /// catalog the first one just committed instead of probing the adapters again. A catalog with
    /// an installed but non-authoritative provider is never considered fresh: the 30 s window only
    /// covers authoritative summaries, so a degraded picker refresh probes at once.
    fn refresh_at(
        &self,
        now: Instant,
    ) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        self.refresh_with_mode(now, DiscoveryMode::Passive)
    }

    /// On-demand counterpart of [`Self::refresh_at`] used by an explicit picker refresh.
    fn refresh_on_demand_at(
        &self,
        now: Instant,
    ) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        self.refresh_with_mode(now, DiscoveryMode::OnDemand)
    }

    fn refresh_with_mode(
        &self,
        now: Instant,
        mode: DiscoveryMode,
    ) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async move {
            let _guard = self.refresh_lock.lock().await;
            let summaries = self.summaries();
            let cacheable = !summaries.is_empty()
                && summaries
                    .iter()
                    .filter(|summary| summary.health.status != ProviderHealthStatus::NotInstalled)
                    .all(|summary| summary.catalog_is_authoritative);
            let fresh = cacheable
                && self
                    .last_refresh
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .is_some_and(|last| now.saturating_duration_since(last) < REFRESH_INTERVAL);
            if fresh {
                return summaries;
            }
            self.discover_mode(mode).await
        })
    }

    /// Start one reap loop per adapter so a completed child does not outlive its idle budget.
    ///
    /// The loops start at most once. The resolved adapter set is stored before they spawn, so
    /// lookups, dispatches and maintenance share the same instances and a later probe reuses them.
    fn start_reapers(&self) {
        if self.maintenance_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let adapters = self.effective_adapters();
        *self
            .providers
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = adapters.clone();
        for adapter in adapters {
            tokio::spawn(async move {
                loop {
                    adapter.reap_idle_processes().await;
                    tokio::time::sleep(MAINTENANCE_PAUSE).await;
                }
            });
        }
    }

    fn effective_adapters(&self) -> Vec<Arc<dyn ProviderAdapter>> {
        let mut adapters = self
            .providers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone();
        let limits = self.limits;
        let proxy_env = self
            .proxy
            .as_ref()
            .map(|proxy| proxy.proxy_env())
            .unwrap_or_default();
        if !adapters
            .iter()
            .any(|adapter| adapter.provider_id() == "codex")
        {
            adapters.push(Arc::new(
                CodexAdapter::new()
                    .with_proxy_env(&proxy_env)
                    .with_watchdog_timeouts(
                        limits.watchdog.streaming,
                        limits.watchdog.reasoning,
                        limits.watchdog.tool_running,
                    )
                    .with_idle_reap_secs(limits.idle_reap),
            ));
        }
        if !adapters
            .iter()
            .any(|adapter| adapter.provider_id() == "claude")
        {
            adapters.push(Arc::new(
                ClaudeCliAdapter::new()
                    .with_proxy_env(&proxy_env)
                    .with_watchdog_timeouts(
                        limits.watchdog.streaming,
                        limits.watchdog.reasoning,
                        limits.watchdog.tool_running,
                    )
                    .with_idle_reap_secs(limits.idle_reap),
            ));
        }
        if self.sdk_bridge.enabled
            && !adapters
                .iter()
                .any(|adapter| adapter.provider_id() == "claude_sdk")
            && let Some(executable) = self.sdk_bridge.executable.as_ref()
            && executable.is_file()
        {
            adapters.push(Arc::new(
                ClaudeSdkBridgeAdapter::new(executable.clone())
                    .with_proxy_env(&proxy_env)
                    .with_watchdog_timeouts(
                        limits.watchdog.streaming,
                        limits.watchdog.reasoning,
                        limits.watchdog.tool_running,
                    )
                    .with_idle_reap_secs(limits.idle_reap),
            ));
        }
        adapters
    }
}

impl ProviderRegistry for AdapterRegistry {
    fn get(&self, provider_id: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.providers
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
            .find(|adapter| adapter.provider_id() == provider_id)
            .cloned()
    }

    fn summaries(&self) -> Vec<ProviderSummary> {
        self.summaries
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    fn refresh(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        self.refresh_at(Instant::now())
    }

    fn refresh_on_demand(&self) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        self.refresh_on_demand_at(Instant::now())
    }

    fn start_maintenance(&self) {
        self.start_reapers();
    }
}

fn load_catalog(path: &Path) -> Option<Vec<ProviderSummary>> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > CATALOG_CACHE_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let envelope: CachedCatalog = serde_json::from_slice(&bytes).ok()?;
    if envelope.version != CATALOG_CACHE_VERSION
        || envelope.server_version != env!("CARGO_PKG_VERSION")
    {
        return None;
    }
    Some(envelope.providers)
}

/// Writes `summaries` as the catalog envelope, replacing the previous file atomically.
///
/// A missing path, a serialization above the size cap, or an I/O failure only drops the cache: the
/// caller has already committed the in-memory summaries, so persistence never fails discovery.
fn persist_catalog(path: Option<&Path>, summaries: &[ProviderSummary]) {
    let Some(path) = path else {
        return;
    };
    let envelope = CachedCatalog {
        version: CATALOG_CACHE_VERSION,
        server_version: env!("CARGO_PKG_VERSION").to_owned(),
        providers: summaries.to_vec(),
    };
    let bytes = match serde_json::to_vec(&envelope) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "serializing the provider catalog failed; keeping the old file");
            return;
        }
    };
    if bytes.len() as u64 > CATALOG_CACHE_MAX_BYTES {
        tracing::warn!(
            bytes = bytes.len(),
            "provider catalog exceeds the cache size cap; keeping the old file"
        );
        return;
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        tracing::warn!(
            %error,
            path = %path.display(),
            "creating the provider catalog directory failed"
        );
        return;
    }
    let temp = temp_path(path);
    if let Err(error) = std::fs::write(&temp, &bytes) {
        let _ = std::fs::remove_file(&temp);
        tracing::warn!(%error, path = %path.display(), "writing the provider catalog failed");
        return;
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        tracing::warn!(%error, path = %path.display(), "replacing the provider catalog failed");
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "provider_catalog.json".to_owned());
    path.with_file_name(format!(".{name}.tmp-{}", uuid::Uuid::now_v7()))
}

fn display_name(provider_id: &str) -> String {
    match provider_id {
        "codex" => "Codex".to_owned(),
        "claude" => "Claude Code".to_owned(),
        "claude_sdk" => "Claude Code (SDK Bridge)".to_owned(),
        "antigravity" => "Antigravity".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    use async_trait::async_trait;
    use braid_core::ports::{
        AdapterError, NormalizedAgentEvent, SteerAck, SteerInput, TurnContext, TurnHandle,
        UserInputAnswers,
    };
    use braid_protocol::domain::ApprovalDecision;
    use braid_protocol::host::{ModelDescriptor, ProviderCapabilities, ProviderHealth};
    use tokio::sync::mpsc;

    /// Counting stand-in that never spawns a provider CLI. Probe and list calls are counted and the
    /// catalog is read from a replaceable slot, so a cached catalog is distinguishable from a
    /// freshly discovered one.
    struct CountingAdapter {
        id: &'static str,
        models: std::sync::Mutex<Vec<ModelDescriptor>>,
        status: std::sync::Mutex<ProviderHealthStatus>,
        detail: std::sync::Mutex<String>,
        probes: AtomicUsize,
        lists: AtomicUsize,
        placeholder: Option<&'static str>,
        fail_lists: AtomicBool,
        on_demand_model: std::sync::Mutex<Option<String>>,
        on_demand_lists: AtomicUsize,
    }

    impl CountingAdapter {
        fn new(id: &'static str, model_id: &str) -> Self {
            Self {
                id,
                models: std::sync::Mutex::new(Self::catalog(model_id)),
                status: std::sync::Mutex::new(ProviderHealthStatus::Ready),
                detail: std::sync::Mutex::new("test".to_owned()),
                probes: AtomicUsize::new(0),
                lists: AtomicUsize::new(0),
                placeholder: None,
                fail_lists: AtomicBool::new(false),
                on_demand_model: std::sync::Mutex::new(None),
                on_demand_lists: AtomicUsize::new(0),
            }
        }

        fn with_placeholder(mut self, placeholder: &'static str) -> Self {
            self.placeholder = Some(placeholder);
            self
        }

        fn failing(mut self) -> Self {
            self.fail_lists = AtomicBool::new(true);
            self
        }

        fn set_status(&self, status: ProviderHealthStatus, detail: &str) {
            *self
                .status
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = status;
            *self
                .detail
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = detail.to_owned();
        }

        fn set_on_demand_model(&self, model_id: &str) {
            *self
                .on_demand_model
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(model_id.to_owned());
        }

        fn on_demand_lists(&self) -> usize {
            self.on_demand_lists.load(Ordering::SeqCst)
        }

        fn catalog(model_id: &str) -> Vec<ModelDescriptor> {
            vec![ModelDescriptor {
                model_id: model_id.to_owned(),
                display_name: model_id.to_owned(),
                reasoning_efforts: Vec::new(),
                default_reasoning_effort: None,
            }]
        }

        fn set_model(&self, model_id: &str) {
            *self
                .models
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Self::catalog(model_id);
        }

        fn probes(&self) -> usize {
            self.probes.load(Ordering::SeqCst)
        }

        fn lists(&self) -> usize {
            self.lists.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ProviderAdapter for CountingAdapter {
        fn provider_id(&self) -> &'static str {
            self.id
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
        }

        async fn probe_health(&self) -> ProviderHealth {
            self.probes.fetch_add(1, Ordering::SeqCst);
            let status = *self
                .status
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let detail = self
                .detail
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone();
            ProviderHealth {
                status,
                detail: Some(detail),
            }
        }

        async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            if self.fail_lists.load(Ordering::SeqCst) {
                return Err(AdapterError::Io("catalog probe failed".to_owned()));
            }
            Ok(self
                .models
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone())
        }

        async fn list_models_on_demand(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
            self.on_demand_lists.fetch_add(1, Ordering::SeqCst);
            let on_demand = self
                .on_demand_model
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone();
            if let Some(model_id) = on_demand {
                return Ok(Self::catalog(&model_id));
            }
            self.list_models().await
        }

        fn placeholder_model_id(&self) -> Option<&'static str> {
            self.placeholder
        }

        async fn start_turn(
            &self,
            _ctx: TurnContext,
            _tx: mpsc::Sender<NormalizedAgentEvent>,
        ) -> Result<TurnHandle, AdapterError> {
            Err(AdapterError::Unsupported("test adapter".to_owned()))
        }

        async fn steer_turn(
            &self,
            _handle: &TurnHandle,
            _input: SteerInput,
        ) -> Result<SteerAck, AdapterError> {
            Err(AdapterError::Unsupported("test adapter".to_owned()))
        }

        async fn cancel(&self, _handle: &TurnHandle) -> Result<(), AdapterError> {
            Err(AdapterError::Unsupported("test adapter".to_owned()))
        }

        async fn respond_approval(
            &self,
            _handle: &TurnHandle,
            _request_id: &str,
            _decision: ApprovalDecision,
        ) -> Result<(), AdapterError> {
            Err(AdapterError::Unsupported("test adapter".to_owned()))
        }

        async fn respond_user_input(
            &self,
            _handle: &TurnHandle,
            _request_id: &str,
            _answers: UserInputAnswers,
        ) -> Result<(), AdapterError> {
            Err(AdapterError::Unsupported("test adapter".to_owned()))
        }
    }

    fn test_registry() -> (AdapterRegistry, Arc<CountingAdapter>, Arc<CountingAdapter>) {
        let codex = Arc::new(CountingAdapter::new("codex", "codex-old"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-old"));
        let registry = AdapterRegistry::with_providers(vec![codex.clone(), claude.clone()]);
        (registry, codex, claude)
    }

    fn model_ids(summaries: &[ProviderSummary]) -> Vec<String> {
        summaries
            .iter()
            .flat_map(|summary| summary.models.iter().map(|model| model.model_id.clone()))
            .collect()
    }

    fn summary(provider_id: &str, model_id: &str) -> ProviderSummary {
        ProviderSummary {
            provider_id: provider_id.to_owned(),
            display_name: display_name(provider_id),
            version: Some("test".to_owned()),
            health: ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some("test".to_owned()),
            },
            capabilities: ProviderCapabilities::default(),
            models: CountingAdapter::catalog(model_id),
            catalog_is_authoritative: true,
        }
    }

    fn write_cache(path: &std::path::Path, providers: Vec<ProviderSummary>) {
        let envelope = CachedCatalog {
            version: CATALOG_CACHE_VERSION,
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
            providers,
        };
        std::fs::write(
            path,
            serde_json::to_vec(&envelope).expect("serialize catalog"),
        )
        .expect("write catalog");
    }

    #[tokio::test]
    async fn registry_hydrates_the_persisted_catalog_without_probing() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");

        let (source, _, _) = test_registry();
        source.with_catalog_cache(cache.clone()).discover().await;

        let codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let registry = AdapterRegistry::with_providers(vec![codex.clone(), claude.clone()])
            .with_catalog_cache(cache);

        assert!(registry.hydrated_from_cache());
        assert_eq!(
            model_ids(&registry.summaries()),
            vec!["codex-old", "claude-old"]
        );
        assert_eq!((codex.probes(), codex.lists()), (0, 0));
        assert_eq!((claude.probes(), claude.lists()), (0, 0));
    }

    #[tokio::test]
    async fn registry_hydration_filters_providers_outside_the_effective_set() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");
        write_cache(
            &cache,
            vec![
                summary("codex", "codex-old"),
                summary("claude", "claude-old"),
                summary("opencode", "opencode-old"),
            ],
        );

        let codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let registry = AdapterRegistry::with_providers(vec![codex.clone(), claude.clone()])
            .with_catalog_cache(cache);

        assert!(registry.hydrated_from_cache());
        assert_eq!(
            model_ids(&registry.summaries()),
            vec!["codex-old", "claude-old"]
        );
        assert_eq!((codex.probes(), codex.lists()), (0, 0));
    }

    #[tokio::test]
    async fn registry_ignores_invalid_catalogs() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cases = [
            ("corrupt", b"{ this is not json".to_vec()),
            (
                "schema version",
                serde_json::to_vec(&CachedCatalog {
                    version: CATALOG_CACHE_VERSION + 1,
                    server_version: env!("CARGO_PKG_VERSION").to_owned(),
                    providers: vec![summary("codex", "codex-old")],
                })
                .expect("serialize catalog"),
            ),
            (
                "host version",
                serde_json::to_vec(&CachedCatalog {
                    version: CATALOG_CACHE_VERSION,
                    server_version: "0.0.0-foreign".to_owned(),
                    providers: vec![summary("codex", "codex-old")],
                })
                .expect("serialize catalog"),
            ),
        ];

        for (label, bytes) in cases {
            let path = dir.path().join(format!("{label}.json"));
            std::fs::write(&path, bytes).expect("write catalog");
            let codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
            let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
            let registry =
                AdapterRegistry::with_providers(vec![codex, claude]).with_catalog_cache(path);
            assert!(!registry.hydrated_from_cache(), "{label}");
            assert!(registry.summaries().is_empty(), "{label}");
        }
    }

    #[tokio::test]
    async fn registry_hydration_still_probes_on_the_first_refresh() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");
        write_cache(
            &cache,
            vec![
                summary("codex", "codex-old"),
                summary("claude", "claude-old"),
            ],
        );

        let codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let registry = AdapterRegistry::with_providers(vec![codex.clone(), claude.clone()])
            .with_catalog_cache(cache);
        assert_eq!(
            model_ids(&registry.summaries()),
            vec!["codex-old", "claude-old"]
        );

        let live = registry.refresh_at(Instant::now()).await;
        assert_eq!(model_ids(&live), vec!["codex-live", "claude-live"]);
        assert_eq!((codex.probes(), codex.lists()), (1, 1));
        assert_eq!((claude.probes(), claude.lists()), (1, 1));
    }

    #[tokio::test]
    async fn registry_persists_a_refreshed_catalog_for_the_next_start() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");

        let (registry, codex, claude) = test_registry();
        let registry = registry.with_catalog_cache(cache.clone());
        let base = Instant::now();
        registry.discover().await;

        codex.set_model("codex-new");
        claude.set_model("claude-new");
        let refreshed = registry.refresh_at(base + Duration::from_secs(31)).await;
        assert_eq!(model_ids(&refreshed), vec!["codex-new", "claude-new"]);

        let next_codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let next_claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let hydrated =
            AdapterRegistry::with_providers(vec![next_codex.clone(), next_claude.clone()])
                .with_catalog_cache(cache);
        assert!(hydrated.hydrated_from_cache());
        assert_eq!(
            model_ids(&hydrated.summaries()),
            vec!["codex-new", "claude-new"]
        );
        assert_eq!((next_codex.probes(), next_codex.lists()), (0, 0));
        assert_eq!((next_claude.probes(), next_claude.lists()), (0, 0));
    }

    #[tokio::test]
    async fn registry_refresh_caches_summaries_inside_the_interval() {
        let (registry, codex, claude) = test_registry();
        let base = Instant::now();

        let first = registry.refresh_at(base).await;
        assert_eq!(model_ids(&first), vec!["codex-old", "claude-old"]);
        assert_eq!((codex.probes(), codex.lists()), (1, 1));
        assert_eq!((claude.probes(), claude.lists()), (1, 1));

        let cached = registry.refresh_at(base + Duration::from_secs(1)).await;
        assert_eq!(model_ids(&cached), model_ids(&first));
        assert_eq!((codex.probes(), codex.lists()), (1, 1));
        assert_eq!((claude.probes(), claude.lists()), (1, 1));
    }

    #[tokio::test]
    async fn registry_refresh_rediscovers_after_the_interval() {
        let (registry, codex, claude) = test_registry();
        let base = Instant::now();

        let first = registry.refresh_at(base).await;
        assert_eq!(model_ids(&first), vec!["codex-old", "claude-old"]);
        assert_eq!((codex.probes(), codex.lists()), (1, 1));

        codex.set_model("codex-new");
        claude.set_model("claude-new");
        let cached = registry.refresh_at(base + Duration::from_secs(29)).await;
        assert_eq!(model_ids(&cached), vec!["codex-old", "claude-old"]);
        assert_eq!((codex.probes(), codex.lists()), (1, 1));
        assert_eq!((claude.probes(), claude.lists()), (1, 1));

        let refreshed = registry.refresh_at(base + Duration::from_secs(31)).await;
        assert_eq!(model_ids(&refreshed), vec!["codex-new", "claude-new"]);
        assert_eq!((codex.probes(), codex.lists()), (2, 2));
        assert_eq!((claude.probes(), claude.lists()), (2, 2));
    }

    #[tokio::test]
    async fn registry_refresh_ac006_startup_discovery_seeds_the_cache() {
        let (registry, codex, claude) = test_registry();
        let base = Instant::now();

        let discovered = registry.discover().await;
        assert_eq!(model_ids(&discovered), vec!["codex-old", "claude-old"]);
        assert_eq!((codex.probes(), codex.lists()), (1, 1));
        assert_eq!((claude.probes(), claude.lists()), (1, 1));

        codex.set_model("codex-new");
        claude.set_model("claude-new");

        let cached = registry.refresh_at(base + Duration::from_secs(1)).await;
        assert_eq!(
            (codex.probes(), codex.lists()),
            (1, 1),
            "startup discovery must seed the cache: the +1s refresh re-probed codex"
        );
        assert_eq!(
            (claude.probes(), claude.lists()),
            (1, 1),
            "startup discovery must seed the cache: the +1s refresh re-probed claude"
        );
        assert_eq!(model_ids(&cached), vec!["codex-old", "claude-old"]);

        let refreshed = registry.refresh_at(base + Duration::from_secs(31)).await;
        assert_eq!(model_ids(&refreshed), vec!["codex-new", "claude-new"]);
        assert_eq!((codex.probes(), codex.lists()), (2, 2));
        assert_eq!((claude.probes(), claude.lists()), (2, 2));
    }

    fn summary_of<'a>(summaries: &'a [ProviderSummary], provider_id: &str) -> &'a ProviderSummary {
        summaries
            .iter()
            .find(|summary| summary.provider_id == provider_id)
            .unwrap_or_else(|| panic!("{provider_id} missing from the catalog"))
    }

    #[tokio::test]
    async fn registry_marks_a_placeholder_catalog_non_authoritative() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode, codex, claude]);

        let summaries = registry.discover().await;
        let placeholder = summary_of(&summaries, "opencode");
        assert!(
            !placeholder.catalog_is_authoritative,
            "a catalog holding only the adapter's neutral model is not authoritative"
        );
        assert_eq!(
            model_ids(std::slice::from_ref(placeholder)),
            ["opencode/default"]
        );
        assert!(
            summary_of(&summaries, "codex").catalog_is_authoritative,
            "a real single-model catalog stays authoritative"
        );
    }

    #[tokio::test]
    async fn registry_marks_a_listing_error_non_authoritative_with_empty_models() {
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real").failing());
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![codex, claude]);

        let summaries = registry.discover().await;
        let failed = summary_of(&summaries, "codex");
        assert!(
            failed.models.is_empty(),
            "a failed listing publishes no models"
        );
        assert!(!failed.catalog_is_authoritative);
        assert!(summary_of(&summaries, "claude").catalog_is_authoritative);
    }

    #[tokio::test]
    async fn registry_bumps_the_catalog_generation_only_when_it_changes() {
        let (registry, codex, claude) = test_registry();
        let mut updates = registry.watch_catalog();
        let _ = *updates.borrow_and_update();

        registry.discover().await;
        assert!(
            updates.has_changed().expect("watch channel open"),
            "the first discovered catalog must notify subscribers"
        );
        let generation = *updates.borrow_and_update();

        registry.discover().await;
        assert!(
            !updates.has_changed().expect("watch channel open"),
            "an unchanged catalog must not notify"
        );

        codex.set_model("codex-new");
        claude.set_model("claude-new");
        registry.discover().await;
        assert!(
            updates.has_changed().expect("watch channel open"),
            "a changed catalog must notify"
        );
        assert_eq!(*updates.borrow_and_update(), generation.wrapping_add(1));
    }

    #[tokio::test]
    async fn registry_persists_and_hydrates_the_catalog_authority_flag() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");

        let codex = Arc::new(
            CountingAdapter::new("codex", "codex/default").with_placeholder("codex/default"),
        );
        let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let registry =
            AdapterRegistry::with_providers(vec![codex, claude]).with_catalog_cache(cache.clone());
        registry.discover().await;

        let persisted = load_catalog(&cache).expect("persisted catalog");
        assert!(
            !summary_of(&persisted, "codex").catalog_is_authoritative,
            "the degraded flag must be persisted, not dropped"
        );

        let next_codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let next_claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let hydrated = AdapterRegistry::with_providers(vec![next_codex, next_claude])
            .with_catalog_cache(cache);
        assert!(hydrated.hydrated_from_cache());
        assert!(
            !summary_of(&hydrated.summaries(), "codex").catalog_is_authoritative,
            "hydration must keep the persisted degraded flag"
        );
    }

    #[tokio::test]
    async fn registry_rejects_a_catalog_written_before_the_authority_flag() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");
        let envelope = CachedCatalog {
            version: CATALOG_CACHE_VERSION - 1,
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
            providers: vec![summary("codex", "codex-old")],
        };
        std::fs::write(&cache, serde_json::to_vec(&envelope).expect("serialize"))
            .expect("write catalog");

        let codex = Arc::new(CountingAdapter::new("codex", "codex-live"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-live"));
        let registry =
            AdapterRegistry::with_providers(vec![codex, claude]).with_catalog_cache(cache);

        assert!(
            !registry.hydrated_from_cache(),
            "a catalog from before the authority flag cannot be trusted"
        );
        assert!(registry.summaries().is_empty());
    }

    #[tokio::test]
    async fn registry_preserves_authoritative_models_against_a_placeholder_probe() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "gateway/model").with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);

        let first = registry.discover().await;
        let prepared = summary_of(&first, "opencode");
        assert!(prepared.catalog_is_authoritative);
        assert_eq!(model_ids(std::slice::from_ref(prepared)), ["gateway/model"]);

        opencode.set_model("opencode/default");
        opencode.set_status(ProviderHealthStatus::Unauthenticated, "login expired");
        let degraded = registry.discover().await;
        let preserved = summary_of(&degraded, "opencode");
        assert_eq!(
            model_ids(std::slice::from_ref(preserved)),
            ["gateway/model"],
            "a placeholder probe must not erase the remembered authoritative models"
        );
        assert!(
            preserved.catalog_is_authoritative,
            "preserved models keep their authoritative flag"
        );
        assert_eq!(
            preserved.health.status,
            ProviderHealthStatus::Unauthenticated,
            "the fresh health status still replaces the remembered one"
        );
        assert_eq!(preserved.health.detail.as_deref(), Some("login expired"));
        assert_eq!(
            preserved.version, None,
            "the fresh version fields follow the new health"
        );
    }

    #[tokio::test]
    async fn registry_preserves_authoritative_models_against_a_failed_listing() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "gateway/model").with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        registry.discover().await;

        opencode.fail_lists.store(true, Ordering::SeqCst);
        let degraded = registry.discover().await;
        let preserved = summary_of(&degraded, "opencode");
        assert_eq!(
            model_ids(std::slice::from_ref(preserved)),
            ["gateway/model"],
            "a failed listing must not erase the remembered authoritative models"
        );
        assert!(preserved.catalog_is_authoritative);
    }

    #[tokio::test]
    async fn registry_clears_models_when_the_provider_is_not_installed() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "gateway/model").with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        registry.discover().await;

        opencode.set_model("opencode/default");
        opencode.set_status(ProviderHealthStatus::NotInstalled, "removed");
        let discovered = registry.discover().await;
        let cleared = summary_of(&discovered, "opencode");
        assert_eq!(
            model_ids(std::slice::from_ref(cleared)),
            ["opencode/default"],
            "an uninstalled provider must drop its remembered real models"
        );
        assert!(!cleared.catalog_is_authoritative);
        assert_eq!(cleared.health.status, ProviderHealthStatus::NotInstalled);
    }

    #[tokio::test]
    async fn registry_persists_preserved_authoritative_models() {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = dir.path().join("provider_catalog.json");
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "gateway/model").with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude])
            .with_catalog_cache(cache.clone());
        registry.discover().await;

        opencode.set_model("opencode/default");
        registry.discover().await;
        let persisted = load_catalog(&cache).expect("persisted catalog");
        let opencode = summary_of(&persisted, "opencode");
        assert_eq!(model_ids(std::slice::from_ref(opencode)), ["gateway/model"]);
        assert!(
            opencode.catalog_is_authoritative,
            "the preserved authoritative catalog must be written back to disk"
        );
    }

    #[tokio::test]
    async fn registry_refresh_bypasses_the_interval_for_a_non_authoritative_installed_provider() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        let base = Instant::now();

        let first = registry.refresh_at(base).await;
        assert!(!summary_of(&first, "opencode").catalog_is_authoritative);
        assert_eq!((opencode.probes(), opencode.lists()), (1, 1));

        opencode.set_model("gateway/model");
        let refreshed = registry.refresh_at(base + Duration::from_secs(1)).await;
        let repaired = summary_of(&refreshed, "opencode");
        assert_eq!(model_ids(std::slice::from_ref(repaired)), ["gateway/model"]);
        assert!(repaired.catalog_is_authoritative);
        assert_eq!(
            (opencode.probes(), opencode.lists()),
            (2, 2),
            "a degraded installed catalog must bypass the 30 s cache window"
        );

        let cached = registry.refresh_at(base + Duration::from_secs(2)).await;
        assert_eq!(
            model_ids(std::slice::from_ref(summary_of(&cached, "opencode"))),
            ["gateway/model"]
        );
        assert_eq!(
            (opencode.probes(), opencode.lists()),
            (2, 2),
            "an authoritative catalog resumes the 30 s cache window"
        );
    }

    #[tokio::test]
    async fn registry_refresh_keeps_the_interval_for_a_not_installed_provider() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        opencode.set_status(ProviderHealthStatus::NotInstalled, "missing");
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        let base = Instant::now();

        let first = registry.refresh_at(base).await;
        assert_eq!(
            summary_of(&first, "opencode").health.status,
            ProviderHealthStatus::NotInstalled
        );
        assert_eq!((opencode.probes(), opencode.lists()), (1, 1));

        registry.refresh_at(base + Duration::from_secs(1)).await;
        assert_eq!(
            (opencode.probes(), opencode.lists()),
            (1, 1),
            "a not-installed provider must not defeat the 30 s cache window"
        );
    }

    #[tokio::test]
    async fn registry_passive_refresh_never_uses_the_interactive_listing() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        let base = Instant::now();
        registry.refresh_at(base).await;

        opencode.set_on_demand_model("gateway/model");
        let passive = registry.refresh_at(base + Duration::from_secs(1)).await;
        let opencode_summary = summary_of(&passive, "opencode");
        assert!(
            !opencode_summary.catalog_is_authoritative,
            "passive refresh must keep the passive placeholder"
        );
        assert_eq!(opencode_summary.models[0].model_id, "opencode/default");
        assert_eq!(
            opencode.on_demand_lists(),
            0,
            "background and maintenance refreshes must not run on-demand discovery"
        );
    }

    #[tokio::test]
    async fn registry_ondemand_refresh_uses_interactive_listing_for_degraded_installed_providers() {
        let opencode = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![opencode.clone(), codex, claude]);
        let base = Instant::now();
        registry.refresh_at(base).await;
        opencode.set_on_demand_model("gateway/model");

        let refreshed = registry
            .refresh_on_demand_at(base + Duration::from_secs(1))
            .await;
        let repaired = summary_of(&refreshed, "opencode");
        assert_eq!(model_ids(std::slice::from_ref(repaired)), ["gateway/model"]);
        assert!(repaired.catalog_is_authoritative);
        assert_eq!(
            opencode.on_demand_lists(),
            1,
            "an explicit refresh must use the interactive listing for a degraded installed provider"
        );

        let cached = registry
            .refresh_on_demand_at(base + Duration::from_secs(2))
            .await;
        assert_eq!(
            model_ids(std::slice::from_ref(summary_of(&cached, "opencode"))),
            ["gateway/model"]
        );
        assert_eq!(
            opencode.on_demand_lists(),
            1,
            "an authoritative catalog serves the cached summaries inside the interval"
        );
    }

    #[tokio::test]
    async fn registry_ondemand_refresh_keeps_the_passive_listing_for_authoritative_and_uninstalled_providers()
     {
        let authoritative = Arc::new(CountingAdapter::new("opencode", "opencode/live"));
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![authoritative.clone(), codex, claude]);
        let base = Instant::now();
        registry.discover().await;
        authoritative.set_on_demand_model("opencode/on-demand");
        let refreshed = registry
            .refresh_on_demand_at(base + Duration::from_secs(31))
            .await;
        assert_eq!(
            model_ids(std::slice::from_ref(summary_of(&refreshed, "opencode"))),
            ["opencode/live"]
        );
        assert_eq!(
            authoritative.on_demand_lists(),
            0,
            "an authoritative provider stays on the passive listing"
        );

        let missing = Arc::new(
            CountingAdapter::new("opencode", "opencode/default")
                .with_placeholder("opencode/default"),
        );
        missing.set_status(ProviderHealthStatus::NotInstalled, "missing");
        let codex = Arc::new(CountingAdapter::new("codex", "codex-real"));
        let claude = Arc::new(CountingAdapter::new("claude", "claude-real"));
        let registry = AdapterRegistry::with_providers(vec![missing.clone(), codex, claude]);
        registry.discover().await;
        missing.set_on_demand_model("opencode/never");
        let refreshed = registry
            .refresh_on_demand_at(base + Duration::from_secs(62))
            .await;
        let summary = summary_of(&refreshed, "opencode");
        assert!(!summary.catalog_is_authoritative);
        assert_eq!(summary.models[0].model_id, "opencode/default");
        assert_eq!(
            missing.on_demand_lists(),
            0,
            "a not-installed provider never runs interactive discovery"
        );
    }
}
