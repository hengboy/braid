//! Shared server state assembled by a host entry point.

use braid_core::sync::MutexRecovery;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use braid_adapters::quota::ProviderQuotaService;
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::host_registry::HostRegistry;
use braid_core::ports::{ProviderMaintenance, ProviderRegistry};
use braid_core::proxy::ProxyRuntime;
use braid_core::runtime::{RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, default_data_dir};
use braid_git::GitDiffService;
use braid_plugins::{HostNotificationSink, PluginCatalogSourceConfig, PluginService};
use braid_protocol::browser::BrowserCapabilities;
use braid_pty::{PtyManager, PtyManagerConfig};

use crate::api_preview::PreviewService;
use crate::config::{DEFAULT_MAX_ATTACHMENT_BYTES, DEFAULT_MAX_PTY_SESSIONS, ServerConfig};
use crate::mcp::BrowserGateway;

/// Static web assets compiled into the host binary.
///
/// A host that embeds its built workbench supplies this so the listener can serve the SPA with no
/// `dist/` directory on disk; an entry point that only hosts an external bundle leaves
/// [`ServerCollaborators::embedded_web`] at its `None` default.
pub trait StaticAssets: Send + Sync {
    /// Look up one asset by its web-root-relative path without a leading slash.
    ///
    /// Returns the exact file bytes and the MIME type to announce for them.
    fn get(&self, path: &str) -> Option<(&'static [u8], &'static str)>;
}

/// Redeemed code digests remembered for fast replay rejection.
const REDEEMED_CODE_CAPACITY: usize = 64;

/// Budget one short text generation gets before the deterministic local text is used.
pub(crate) const DEFAULT_LIGHTWEIGHT_GENERATION_TIMEOUT: Duration = Duration::from_secs(15);

/// Capabilities a host injects beside the durable server state.
///
/// Every collaborator has a safe default so a test or embedded fixture can keep calling
/// [`ServerState::new`]; a real entry point constructs the same instances it handed to the
/// runtime, which keeps the HTTP and RPC surfaces observing one terminal engine and one watcher.
pub struct ServerCollaborators {
    /// Workspace terminal sessions shared with the runtime's Quick Action port.
    pub pty: Arc<PtyManager>,
    /// Paginated diff engine over the shared project repositories.
    pub diff: GitDiffService,
    /// Workspace, watcher and terminal ports the runtime already owns.
    pub ports: RuntimePorts,
    /// File holding the operator's trusted Quick Action digests.
    pub trust_store_path: PathBuf,
    /// Ceiling on one uploaded attachment's exact file bytes.
    pub max_attachment_bytes: u64,
    /// Peer-host registry, present only on a host that may administer the federation.
    pub host_registry: Option<Arc<HostRegistry>>,
    /// Peer host names or IP literals exempt from pairing redemption SSRF blocking.
    pub pairing_allowed_hosts: Vec<String>,
    /// Budget one peer pairing redemption may spend before it fails generically.
    pub pairing_redemption_timeout: Duration,
    /// Directory newly initialized local projects are created under, when one is resolvable.
    pub default_projects_dir: Option<PathBuf>,
    /// Directory holding the database, blobs, logs and optional configuration.
    pub data_dir: PathBuf,
    /// Whether an enabled and installed SDK bridge provider is registered.
    pub supports_sdk_bridge: bool,
    /// Host start time used to report diagnostics uptime.
    pub started_at_ms: i64,
    /// Budget one short text generation may spend before local text is used.
    pub lightweight_generation_timeout: Duration,
    /// Web client assets compiled into the binary, served when no `web_dist` is configured.
    pub embedded_web: Option<Arc<dyn StaticAssets>>,
    /// Provider update checks and jobs, absent on a host that does not maintain its CLIs.
    pub provider_maintenance: Option<Arc<dyn ProviderMaintenance>>,
    /// Home directory whose local agent histories are scanned for import, defaulting to the
    /// current user's home.
    pub home_dir: Option<PathBuf>,
    /// Official-plan provider quota service, defaulting to local CLI probes.
    pub provider_quotas: Option<Arc<ProviderQuotaService>>,
    /// Host-wide outbound proxy runtime, absent on fixtures that never configure one.
    pub proxy: Option<Arc<ProxyRuntime>>,
    /// Shared plugin service, or `None` to build the default bootstrapped service.
    pub plugin_service: Option<Arc<PluginService>>,
    /// Explicit Git catalog source, or `None` to use the environment override or official default.
    pub plugin_catalog_source: Option<PluginCatalogSourceConfig>,
    /// Host notification sink exposed to plugins, absent on a host without a notification surface.
    pub host_notifications: Option<Arc<dyn HostNotificationSink>>,
}

impl Default for ServerCollaborators {
    fn default() -> Self {
        Self {
            pty: Arc::new(PtyManager::new(PtyManagerConfig {
                max_sessions: DEFAULT_MAX_PTY_SESSIONS,
                ..PtyManagerConfig::default()
            })),
            diff: GitDiffService::new(),
            ports: RuntimePorts::default(),
            trust_store_path: default_data_dir().join("trusted_actions.json"),
            max_attachment_bytes: DEFAULT_MAX_ATTACHMENT_BYTES,
            host_registry: None,
            pairing_allowed_hosts: Vec::new(),
            pairing_redemption_timeout: crate::api_hosts::REDEMPTION_TIMEOUT,
            default_projects_dir: None,
            data_dir: default_data_dir(),
            supports_sdk_bridge: false,
            started_at_ms: braid_core::now_ms(),
            lightweight_generation_timeout: DEFAULT_LIGHTWEIGHT_GENERATION_TIMEOUT,
            embedded_web: None,
            provider_maintenance: None,
            home_dir: None,
            provider_quotas: None,
            proxy: None,
            plugin_service: None,
            plugin_catalog_source: None,
            host_notifications: None,
        }
    }
}

/// Every dependency a request handler may reach, owned once per listener.
pub struct ServerState {
    /// Durable host database.
    pub storage: Storage,
    /// Credential verification and device-token administration.
    pub tokens: TokenService,
    /// Shared one-time pairing codes.
    pub pairing: PairingStore,
    /// Content-addressed binary storage.
    pub blobs: BlobStore,
    /// Host turn runtime and event fan-out.
    pub runtime: RuntimeHandle,
    /// Agent adapters the host can dispatch to.
    pub providers: Arc<dyn ProviderRegistry>,
    /// Persisted host identity advertised in `session.hello`.
    pub identity: HostIdentity,
    /// Listener configuration.
    pub config: ServerConfig,
    /// Workspace terminal sessions, shared with Quick Action runs.
    pub pty: Arc<PtyManager>,
    /// Paginated diff engine.
    pub diff: GitDiffService,
    /// Workspace, watcher and terminal ports the runtime already owns.
    pub ports: RuntimePorts,
    /// File holding the operator's trusted Quick Action digests.
    pub trust_store_path: PathBuf,
    /// Attachment ceiling this listener advertises and enforces.
    pub max_attachment_bytes: u64,
    /// Peer-host registry, absent when this host does not administer the federation.
    pub host_registry: Option<Arc<HostRegistry>>,
    /// Peer host names or IP literals exempt from pairing redemption SSRF blocking.
    pub pairing_allowed_hosts: Vec<String>,
    /// Budget one peer pairing redemption may spend before it fails generically.
    pub pairing_redemption_timeout: Duration,
    /// Directory newly initialized local projects are created under, when one is resolvable.
    pub default_projects_dir: Option<PathBuf>,
    /// Directory holding the database, blobs, logs and optional configuration.
    pub data_dir: PathBuf,
    /// Whether an enabled and installed SDK bridge provider is registered.
    pub supports_sdk_bridge: bool,
    /// Host start time used to report diagnostics uptime.
    pub started_at_ms: i64,
    /// Budget one short text generation may spend before local text is used.
    pub lightweight_generation_timeout: Duration,
    /// Web client assets compiled into the binary, served when no `web_dist` is configured.
    pub embedded_web: Option<Arc<dyn StaticAssets>>,
    /// Provider update checks and jobs, absent when this host does not maintain its CLIs.
    pub provider_maintenance: Option<Arc<dyn ProviderMaintenance>>,
    /// Home directory whose local agent histories are scanned for import.
    pub home_dir: PathBuf,
    /// Official-plan provider quota service shared by the local quota routes.
    pub provider_quotas: Arc<ProviderQuotaService>,
    /// Host-wide outbound proxy runtime, absent on minimal fixtures.
    pub proxy: Option<Arc<ProxyRuntime>>,
    /// Single authoritative plugin service shared with the runtime gate and MCP gateway.
    pub plugin_service: Arc<PluginService>,
    /// Monotonic counter used to label WebSocket sessions.
    sessions: AtomicU64,
    /// Digests of pairing codes this listener already burned, newest last.
    recently_redeemed: Mutex<VecDeque<[u8; 32]>>,
    /// Per-source throttle for failed terminal session attaches and deletes.
    pub(crate) pty_attach_throttle: crate::ws_pty::AttachThrottle,
    /// Shared browser gateway built once for this listener.
    browser_gateway: OnceLock<Arc<BrowserGateway>>,
    /// Browser capabilities reported by the shared gateway's runtime service.
    browser_capabilities: OnceLock<BrowserCapabilities>,
    /// Lazily started token-scoped loopback preview listener.
    pub(crate) preview: tokio::sync::OnceCell<Arc<PreviewService>>,
    /// Serializes archived-session cleanup so manual and scheduled passes never delete one thread
    /// twice.
    pub(crate) archived_session_cleanup_lock: tokio::sync::Mutex<()>,
}

impl ServerState {
    /// Assemble the state shared by the HTTP and WebSocket transports.
    ///
    /// Collaborators default to local instances with the documented limits; a host that owns
    /// real Git and terminal engines uses [`ServerState::with_collaborators`] so both surfaces
    /// observe the same sessions and watches.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        storage: Storage,
        tokens: TokenService,
        pairing: PairingStore,
        blobs: BlobStore,
        runtime: RuntimeHandle,
        providers: Arc<dyn ProviderRegistry>,
        identity: HostIdentity,
        config: ServerConfig,
    ) -> Arc<Self> {
        Self::with_collaborators(
            storage,
            tokens,
            pairing,
            blobs,
            runtime,
            providers,
            identity,
            config,
            ServerCollaborators::default(),
        )
    }

    /// Assemble the state around caller-supplied terminals, diffs and runtime ports.
    #[allow(clippy::too_many_arguments)]
    pub fn with_collaborators(
        storage: Storage,
        tokens: TokenService,
        pairing: PairingStore,
        blobs: BlobStore,
        runtime: RuntimeHandle,
        providers: Arc<dyn ProviderRegistry>,
        identity: HostIdentity,
        config: ServerConfig,
        collaborators: ServerCollaborators,
    ) -> Arc<Self> {
        let provider_quotas = collaborators
            .provider_quotas
            .unwrap_or_else(|| match collaborators.proxy.as_ref() {
                Some(proxy) => ProviderQuotaService::local_with_proxy(proxy),
                None => ProviderQuotaService::local(),
            });
        let plugin_dir = if collaborators.data_dir != default_data_dir() {
            collaborators.data_dir.clone()
        } else {
            storage.data_dir().to_path_buf()
        };
        let plugin_service = match collaborators.plugin_service {
            Some(service) => service,
            None => crate::assembly::build_plugin_service_for_state(
                &plugin_dir,
                collaborators.plugin_catalog_source.clone(),
                storage.clone(),
                Arc::clone(&providers),
                runtime.clone(),
                collaborators.host_notifications.clone(),
            ),
        };
        let listener_runtime = runtime.clone();
        plugin_service.set_change_listener(move |revision, reason| {
            listener_runtime.publish_plugins_changed(revision, reason);
        });
        Arc::new(Self {
            storage,
            tokens,
            pairing,
            blobs,
            runtime,
            providers,
            identity,
            config,
            pty: collaborators.pty,
            diff: collaborators.diff,
            ports: collaborators.ports,
            trust_store_path: collaborators.trust_store_path,
            max_attachment_bytes: collaborators.max_attachment_bytes,
            host_registry: collaborators.host_registry,
            pairing_allowed_hosts: collaborators.pairing_allowed_hosts,
            pairing_redemption_timeout: collaborators.pairing_redemption_timeout,
            default_projects_dir: collaborators.default_projects_dir,
            data_dir: collaborators.data_dir,
            supports_sdk_bridge: collaborators.supports_sdk_bridge,
            started_at_ms: collaborators.started_at_ms,
            lightweight_generation_timeout: collaborators.lightweight_generation_timeout,
            embedded_web: collaborators.embedded_web,
            provider_maintenance: collaborators.provider_maintenance,
            home_dir: collaborators.home_dir.unwrap_or_else(|| {
                braid_core::storage::default_home_directory().unwrap_or_else(|| PathBuf::from("."))
            }),
            provider_quotas,
            proxy: collaborators.proxy,
            plugin_service,
            sessions: AtomicU64::new(0),
            recently_redeemed: Mutex::new(VecDeque::new()),
            pty_attach_throttle: crate::ws_pty::AttachThrottle::default(),
            browser_gateway: OnceLock::new(),
            browser_capabilities: OnceLock::new(),
            preview: tokio::sync::OnceCell::new(),
            archived_session_cleanup_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Whether the Agent Team plugin is installed and active on this host.
    pub fn agent_team_plugin_active(&self) -> bool {
        self.plugin_service
            .is_plugin_active(braid_core::ports::AGENT_TEAM_PLUGIN_KEY)
    }

    /// Return the lazily started loopback preview listener, binding it on first use.
    pub(crate) async fn preview_service(&self) -> std::io::Result<Arc<PreviewService>> {
        self.preview
            .get_or_try_init(|| async {
                PreviewService::start(&self.data_dir, self.runtime.clone()).await
            })
            .await
            .cloned()
    }

    /// Stop the loopback preview listener when it was started.
    pub(crate) async fn shutdown_preview(&self) {
        if let Some(service) = self.preview.get() {
            service.shutdown().await;
        }
    }

    /// Return the shared browser gateway, or `None` before the router built it.
    pub(crate) fn installed_browser_gateway(&self) -> Option<Arc<BrowserGateway>> {
        self.browser_gateway.get().cloned()
    }

    /// Store the single browser gateway created for this listener.
    pub(crate) fn set_browser_gateway(&self, gateway: Arc<BrowserGateway>) {
        let _ = self.browser_gateway.set(gateway);
    }

    /// Install a prebuilt browser gateway for this listener, used by embedders and tests.
    pub fn install_browser_gateway(&self, gateway: Arc<BrowserGateway>) {
        self.set_browser_capabilities(gateway.service().capabilities());
        let _ = self.browser_gateway.set(gateway);
    }

    /// Record the capabilities reported by the browser runtime service.
    pub(crate) fn set_browser_capabilities(&self, capabilities: BrowserCapabilities) {
        let _ = self.browser_capabilities.set(capabilities);
    }

    /// Browser capabilities reported by the shared `BrowserService::capabilities`.
    pub fn browser_capabilities(&self) -> BrowserCapabilities {
        self.browser_capabilities.get().cloned().unwrap_or_default()
    }

    /// Whether this listener already burned the pairing code with `digest`.
    ///
    /// Replaying a code we just redeemed is not a guess at the code, so it is rejected without
    /// consuming the caller's brute-force budget. The store remains authoritative for every code
    /// this listener has not seen.
    pub(crate) fn was_redeemed(&self, digest: &[u8; 32]) -> bool {
        let remembered = self.recently_redeemed.lock_or_recover();
        remembered.contains(digest)
    }

    /// Remember one successfully redeemed code digest, forgetting the oldest past the bound.
    pub(crate) fn remember_redeemed(&self, digest: [u8; 32]) {
        let mut remembered = self.recently_redeemed.lock_or_recover();
        if remembered.contains(&digest) {
            return;
        }
        if remembered.len() == REDEEMED_CODE_CAPACITY {
            remembered.pop_front();
        }
        remembered.push_back(digest);
    }

    /// Identifier announced for one accepted WebSocket connection.
    pub(crate) fn next_session_id(&self) -> String {
        let ordinal = self.sessions.fetch_add(1, Ordering::Relaxed) + 1;
        format!("{}-{ordinal}", self.identity.host_id)
    }
}
