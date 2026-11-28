//! Adapter registry exposed to the host runtime.
//!
//! The registry owns the adapters a host can dispatch to and caches the provider summaries derived
//! from their health, version, model and capability probes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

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
    /// explicitly, so a host always reports both providers even when one is not installed.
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
        summaries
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

    fn start_maintenance(&self) {
        self.start_reapers();
    }
}

fn display_name(provider_id: &str) -> String {
    match provider_id {
        "codex" => "Codex".to_owned(),
        "claude" => "Claude Code".to_owned(),
        "claude_sdk" => "Claude Code (SDK Bridge)".to_owned(),
        other => other.to_owned(),
    }
}
