//! Adapter registry exposed to the host runtime.
//!
//! The registry owns the adapters a host can dispatch to and caches the provider summaries derived
//! from their health, version, model and capability probes.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use braid_core::ports::{ProviderAdapter, ProviderRegistry};
use braid_protocol::host::{ProviderHealthStatus, ProviderSummary};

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

/// Configurable runtime budgets applied to the adapters the registry creates itself.
#[derive(Debug, Clone, Copy)]
pub struct RuntimeLimits {
    pub watchdog: WatchdogTimeouts,
    pub idle_reap: Duration,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            watchdog: WatchdogTimeouts::default(),
            idle_reap: DEFAULT_IDLE_REAP,
        }
    }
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
    maintenance_started: AtomicBool,
    /// Serializes discovery so two overlapping refreshes never probe the adapters at once.
    refresh_lock: tokio::sync::Mutex<()>,
    /// Monotonic instant of the last successful discovery that produced summaries.
    last_refresh: std::sync::Mutex<Option<Instant>>,
}

impl AdapterRegistry {
    /// Creates a registry over explicitly registered adapters.
    pub fn with_providers(providers: Vec<Arc<dyn ProviderAdapter>>) -> Self {
        Self {
            providers: RwLock::new(providers),
            summaries: RwLock::new(Vec::new()),
            limits: RuntimeLimits::default(),
            sdk_bridge: SdkBridgeSetting::default(),
            maintenance_started: AtomicBool::new(false),
            refresh_lock: tokio::sync::Mutex::new(()),
            last_refresh: std::sync::Mutex::new(None),
        }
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

    /// Applies configurable watchdog and idle-reap budgets to the built-in adapters.
    ///
    /// Only adapters the registry instantiates for missing providers use these limits; explicitly
    /// registered adapters keep their own configuration.
    pub fn with_runtime_limits(mut self, limits: RuntimeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Probes every known adapter and caches the resulting summaries.
    ///
    /// Built-in Codex and Claude adapters are instantiated when they were not registered
    /// explicitly, so a host always reports both providers even when one is not installed. A
    /// successful discovery seeds the refresh window, so a caller asking seconds later is served
    /// these summaries instead of probing every adapter again.
    pub async fn discover(&self) -> Vec<ProviderSummary> {
        let adapters = self.effective_adapters();
        let mut summaries = Vec::with_capacity(adapters.len());
        for adapter in &adapters {
            let health = adapter.probe_health().await;
            let version = (health.status == ProviderHealthStatus::Ready)
                .then(|| health.detail.clone())
                .flatten();
            let models = adapter.list_models().await.unwrap_or_default();
            summaries.push(ProviderSummary {
                provider_id: adapter.provider_id().to_owned(),
                display_name: display_name(adapter.provider_id()),
                version,
                health,
                capabilities: adapter.capabilities(),
                models,
            });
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
        summaries
    }

    /// Return the current provider summaries, running discovery only once the cache aged out.
    ///
    /// `now` is the monotonic instant the caller treats as current, so staleness is evaluated from
    /// instants rather than from a wall-clock wait. Discovery runs under one lock that re-checks
    /// freshness after it is acquired, so an overlapping caller inside the window returns the
    /// catalog the first one just committed instead of probing the adapters again.
    fn refresh_at(
        &self,
        now: Instant,
    ) -> Pin<Box<dyn Future<Output = Vec<ProviderSummary>> + Send + '_>> {
        Box::pin(async move {
            let _guard = self.refresh_lock.lock().await;
            let fresh = self
                .last_refresh
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some_and(|last| now.saturating_duration_since(last) < REFRESH_INTERVAL);
            if fresh {
                return self.summaries();
            }
            let summaries = self.discover().await;
            *self
                .last_refresh
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(now);
            summaries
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
        if !adapters
            .iter()
            .any(|adapter| adapter.provider_id() == "codex")
        {
            adapters.push(Arc::new(
                CodexAdapter::new()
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
                ClaudeSdkBridgeAdapter::new(executable.clone()).with_watchdog_timeouts(
                    limits.watchdog.streaming,
                    limits.watchdog.reasoning,
                    limits.watchdog.tool_running,
                ),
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

    fn start_maintenance(&self) {
        self.start_reapers();
    }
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
        probes: AtomicUsize,
        lists: AtomicUsize,
    }

    impl CountingAdapter {
        fn new(id: &'static str, model_id: &str) -> Self {
            Self {
                id,
                models: std::sync::Mutex::new(Self::catalog(model_id)),
                probes: AtomicUsize::new(0),
                lists: AtomicUsize::new(0),
            }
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
            ProviderHealth {
                status: ProviderHealthStatus::Ready,
                detail: Some("test".to_owned()),
            }
        }

        async fn list_models(&self) -> Result<Vec<ModelDescriptor>, AdapterError> {
            self.lists.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .models
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .clone())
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
}
