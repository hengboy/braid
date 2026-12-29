//! Unified browser service facade shared by REST, WebSocket, MCP and stdio callers.

use braid_core::sync::MutexRecovery;
use braid_core::sync::RwLockRecovery;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use braid_core::runtime::EventBus;
use braid_core::runtime::hooks::ObserverEventPublisher;
use braid_core::storage::Storage;
use braid_protocol::browser::{
    AllowLocalServerRequest, BrowserActRequest, BrowserActResponse, BrowserAction,
    BrowserActionEffects, BrowserActionKind, BrowserActionPermission, BrowserActionResult,
    BrowserAppearanceMode, BrowserApproval, BrowserApprovalActionKind,
    BrowserApprovalRespondRequest, BrowserApprovalResponse, BrowserApprovalStatus,
    BrowserApprovalsResponse, BrowserAuditResponse, BrowserCapabilities,
    BrowserCapabilitiesResponse, BrowserClearCookiesRequest, BrowserConsoleLevel,
    BrowserCookieImportRequest, BrowserCookieImportResponse, BrowserDisplayMode, BrowserDownload,
    BrowserDownloadProgress, BrowserDownloadResponse, BrowserDownloadStatus,
    BrowserDownloadsResponse, BrowserExtensionEntry, BrowserExtensionsResponse, BrowserFindRequest,
    BrowserFindResponse, BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabRequest,
    BrowserGrabResponse, BrowserHandoff, BrowserHandoffCancelRequest,
    BrowserHandoffCompleteRequest, BrowserHandoffExtendRequest, BrowserHandoffResponse,
    BrowserHandoffStatus, BrowserHistoryResponse, BrowserHostFacts, BrowserIdentityRequest,
    BrowserInputEvent, BrowserLeaseResponse, BrowserLocalServerEntry, BrowserLocalServersResponse,
    BrowserMemorySaverConfig, BrowserNavigateResponse, BrowserNetworkResponse, BrowserPagePrompt,
    BrowserPasswordSummary, BrowserPasswordsResponse, BrowserPrepareRuntimeRequest,
    BrowserPromptRespondRequest, BrowserPromptsResponse, BrowserReleaseControlRequest,
    BrowserRuntimeInstallStatus, BrowserRuntimeStatusResponse, BrowserScreenshotRequest,
    BrowserScreenshotResponse, BrowserSession, BrowserSessionStatus, BrowserSnapshot,
    BrowserSnapshotResponse, BrowserSpace, BrowserSpaceResponse, BrowserSpaceStatus,
    BrowserSpacesResponse, BrowserSubagentDetailResponse, BrowserSubagentMessageRequest,
    BrowserSubagentRun, BrowserSubagentRunsResponse, BrowserTakeoverRequest,
    BrowserUploadStageRequest, BrowserUploadSubmitRequest, BrowserUploadSubmitResponse,
    BrowserUploadsResponse, BrowserUserAgentMode, BrowserViewportRequest, BrowserVisitEntry,
    BrowserVisitsResponse, BrowserWaitRequest, BrowserWaitResponse, BrowserZoomRequest,
    BrowserZoomResponse, CreateBrowserSpaceRequest, HostToClient, LeaseOwnerKind, LeaseStatus,
    LoadBrowserExtensionRequest, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    RevealBrowserPasswordResponse, SaveBrowserPasswordRequest, StartBrowserSubagentRequest,
    ToggleBrowserExtensionRequest, UpdateBrowserPolicyRequest,
};
use braid_protocol::domain::ServerEvent;
use braid_protocol::rpc::EventEnvelope;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

use crate::audit::BrowserAudit;
use crate::cookies::{sanitize_clear_domain, sanitize_cookies};
use crate::engine::{
    BrowserDiscovery, BrowserEngine, DownloadEvent, DownloadProgressSink, EngineEvent,
    LocalCertificateTrustController, NativeWindowBounds, ScreencastConfig, site_permission_key,
};
use crate::error::{BrowserError, BrowserResult};
use crate::extensions::{
    list_extensions as list_profile_extensions, load_unpacked_extension, remove_extension,
    toggle_extension,
};
use crate::identity::{DEFAULT_CHROME_USER_AGENT, build_user_agent};
use crate::lease::{BrowserLeaseManager, LeaseConfig};
use crate::local_servers::{
    LOCAL_SERVERS_CACHE_TTL, ProbedLocalServer, candidate_ports, detect_host_listen_ports,
    probe_local_servers, validate_allow_local_server,
};
use crate::memory_saver::{MemorySaverCandidate, MemorySaverDecision, MemorySaverPolicy};
use crate::passwords::PasswordVault;
use crate::policy::PolicyEngine;
use crate::sandbox::{BrowserSandbox, BrowserSandboxConfig};
use crate::session::{BrowserSessionConfig, BrowserSessionManager};
pub use crate::snapshot::detect_auth_notice;
use crate::snapshot::{SnapshotConfig, SnapshotEngine, SnapshotRequest};
use crate::space::{BrowserSpaceConfig, BrowserSpaceManager};

/// Browser events are host-wide summary events rather than thread-scoped stream frames.
const BROWSER_EVENT_STREAM: &str = "browser";
/// Longest a browser action approval waits for a decision before expiring.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
/// Poll interval while waiting for a page condition or a handoff state change.
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Maximum timeout accepted by one `browser_wait` call.
const MAX_WAIT_TIMEOUT_MS: u64 = 30_000;
/// Default timeout of a human handoff, long enough for real login, 2FA or payment work.
pub const DEFAULT_HANDOFF_TIMEOUT_MS: u64 = 15 * 60 * 1000;
/// Maximum deadline extension accepted for one human handoff.
pub const MAX_HANDOFF_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;
/// Default and bounded timeout configuration of one human handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserHandoffConfig {
    pub default_timeout_ms: u64,
    pub max_timeout_ms: u64,
}

impl Default for BrowserHandoffConfig {
    fn default() -> Self {
        Self {
            default_timeout_ms: DEFAULT_HANDOFF_TIMEOUT_MS,
            max_timeout_ms: MAX_HANDOFF_TIMEOUT_MS,
        }
    }
}

/// Configuration of all browser control-plane components.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BrowserServiceConfig {
    pub spaces: BrowserSpaceConfig,
    pub sessions: BrowserSessionConfig,
    pub lease: LeaseConfig,
    pub snapshot: SnapshotConfig,
    pub sandbox: BrowserSandboxConfig,
    pub memory_saver: BrowserMemorySaverConfig,
    pub handoff: BrowserHandoffConfig,
}

/// In-memory wake-up routing between a persisted browser approval and the action waiting on it.
#[derive(Default)]
struct BrowserApprovalRouter {
    pending: std::sync::Mutex<HashMap<String, oneshot::Sender<BrowserApprovalStatus>>>,
}

impl BrowserApprovalRouter {
    /// Register interest in one approval decision, replacing any earlier waiter.
    fn register(&self, approval_id: &str) -> oneshot::Receiver<BrowserApprovalStatus> {
        let (sender, receiver) = oneshot::channel();
        self.pending().insert(approval_id.to_owned(), sender);
        receiver
    }

    /// Deliver one decision, returning whether a waiter was present.
    fn resolve(&self, approval_id: &str, status: BrowserApprovalStatus) -> bool {
        let Some(sender) = self.pending().remove(approval_id) else {
            return false;
        };
        let _ = sender.send(status);
        true
    }

    /// Abandon a waiter whose approval will never receive a decision.
    fn cancel(&self, approval_id: &str) -> bool {
        self.pending().remove(approval_id).is_some()
    }

    fn pending(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<BrowserApprovalStatus>>> {
        self.pending.lock_or_recover()
    }
}

/// In-memory wake-up routing between a persisted browser handoff and the waiter blocked on it.
#[derive(Default)]
struct BrowserHandoffRouter {
    pending: std::sync::Mutex<HashMap<String, oneshot::Sender<BrowserHandoffStatus>>>,
}

impl BrowserHandoffRouter {
    /// Register interest in one handoff decision, replacing any earlier waiter.
    fn register(&self, handoff_id: &str) -> oneshot::Receiver<BrowserHandoffStatus> {
        let (sender, receiver) = oneshot::channel();
        self.pending().insert(handoff_id.to_owned(), sender);
        receiver
    }

    /// Deliver one terminal handoff status, returning whether a waiter was present.
    fn resolve(&self, handoff_id: &str, status: BrowserHandoffStatus) -> bool {
        let Some(sender) = self.pending().remove(handoff_id) else {
            return false;
        };
        let _ = sender.send(status);
        true
    }

    /// Abandon a waiter whose handoff will never resolve through it.
    fn cancel(&self, handoff_id: &str) -> bool {
        self.pending().remove(handoff_id).is_some()
    }

    fn pending(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<BrowserHandoffStatus>>> {
        self.pending.lock_or_recover()
    }
}

struct LocalServersCacheEntry {
    scanned_at: tokio::time::Instant,
    scanned_ports: Vec<u16>,
    servers: Vec<ProbedLocalServer>,
}

#[derive(Debug, Clone, Default)]
struct DownloadRuntimeMeta {
    session_id: String,
    total_bytes: Option<u64>,
    received_bytes: Option<u64>,
    guid: Option<String>,
}

/// Maximum number of subagent step console-error records kept in memory.
const MAX_SUBAGENT_STEP_CONSOLE_ERRORS: usize = 512;

struct SubagentStepConsoleErrorEntry {
    session_id: String,
    errors: Vec<String>,
}

#[derive(Default)]
struct SubagentStepConsoleErrorCache {
    entries: HashMap<String, SubagentStepConsoleErrorEntry>,
    order: VecDeque<String>,
}

impl SubagentStepConsoleErrorCache {
    fn insert(&mut self, session_id: &str, step_id: &str, errors: Vec<String>) {
        if self.entries.contains_key(step_id) {
            self.order.retain(|existing| existing != step_id);
        }
        self.entries.insert(
            step_id.to_owned(),
            SubagentStepConsoleErrorEntry {
                session_id: session_id.to_owned(),
                errors,
            },
        );
        self.order.push_back(step_id.to_owned());
        while self.entries.len() > MAX_SUBAGENT_STEP_CONSOLE_ERRORS {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn get(&self, session_id: &str, step_id: &str) -> Option<Vec<String>> {
        self.entries
            .get(step_id)
            .filter(|entry| entry.session_id == session_id)
            .map(|entry| entry.errors.clone())
    }

    fn prune_session(&mut self, session_id: &str) {
        self.entries
            .retain(|_, entry| entry.session_id != session_id);
        let entries = &self.entries;
        self.order.retain(|step_id| entries.contains_key(step_id));
    }
}

fn apply_download_meta(
    mut download: BrowserDownload,
    meta: &std::sync::Mutex<HashMap<String, DownloadRuntimeMeta>>,
) -> BrowserDownload {
    let entry = meta.lock_or_recover().get(&download.download_id).cloned();
    if let Some(entry) = entry {
        if download.total_bytes.is_none() {
            download.total_bytes = entry.total_bytes;
        }
        if download.received_bytes.is_none() {
            download.received_bytes = entry.received_bytes;
        }
        if download.guid.is_none() {
            download.guid = entry.guid;
        }
    }
    download
}

fn publish_event_slot(slot: &std::sync::RwLock<Option<EventBus>>, event: ServerEvent) {
    let bus = slot.read_or_recover().clone();
    if let Some(bus) = bus {
        publish_envelope(&bus, event);
    }
}

async fn update_and_publish_download(
    storage: &Storage,
    download_meta: &std::sync::Mutex<HashMap<String, DownloadRuntimeMeta>>,
    event_bus: &std::sync::RwLock<Option<EventBus>>,
    download: BrowserDownload,
) {
    if let Ok(saved) = storage.update_browser_download(&download).await {
        let enriched = apply_download_meta(saved, download_meta);
        publish_event_slot(
            event_bus,
            ServerEvent::BrowserDownloadUpdated { download: enriched },
        );
    }
}

/// Facade coordinating spaces, sessions, leases, snapshots, policy, sandbox and audit.
pub struct BrowserService {
    storage: Storage,
    engine: Arc<dyn BrowserEngine>,
    discovery: BrowserDiscovery,
    policy: PolicyEngine,
    snapshots: Mutex<SnapshotEngine>,
    sandbox: BrowserSandbox,
    audit: Arc<BrowserAudit>,
    spaces: BrowserSpaceManager,
    sessions: BrowserSessionManager,
    leases: BrowserLeaseManager,
    config: BrowserServiceConfig,
    proxy: Option<Arc<braid_core::proxy::ProxyRuntime>>,
    approvals: BrowserApprovalRouter,
    handoffs: BrowserHandoffRouter,
    handoff_lock: tokio::sync::Mutex<()>,
    session_allowlist: Arc<std::sync::Mutex<HashSet<(String, String, BrowserApprovalActionKind)>>>,
    cert_trust: Arc<LocalCertificateTrustController>,
    local_servers_cache: Arc<Mutex<Option<LocalServersCacheEntry>>>,
    excluded_local_ports: HashSet<u16>,
    last_snapshots: std::sync::Mutex<HashMap<String, BrowserSnapshot>>,
    download_meta: Arc<std::sync::Mutex<HashMap<String, DownloadRuntimeMeta>>>,
    event_bus: Arc<std::sync::RwLock<Option<EventBus>>>,
    observer_publisher: Option<Arc<dyn ObserverEventPublisher>>,
    memory_saver: MemorySaverPolicy,
    discarded_sessions: std::sync::Mutex<HashMap<String, (String, String)>>,
    pending_prompts: Arc<std::sync::Mutex<HashMap<String, Vec<BrowserPagePrompt>>>>,
    site_permissions: Arc<std::sync::Mutex<HashMap<String, bool>>>,
    prompt_events: tokio::sync::broadcast::Sender<HostToClient>,
    audio_playing_sessions: std::sync::Mutex<HashSet<String>>,
    unsaved_edit_sessions: std::sync::Mutex<HashSet<String>>,
    devtools_sessions: std::sync::Mutex<HashSet<String>>,
    subagent_step_console_errors: std::sync::Mutex<SubagentStepConsoleErrorCache>,
}

impl BrowserService {
    /// Assemble the browser control plane from its storage, engine and discovery dependencies.
    pub fn new(
        storage: Storage,
        engine: Arc<dyn BrowserEngine>,
        discovery: BrowserDiscovery,
        config: BrowserServiceConfig,
    ) -> Self {
        let spaces =
            BrowserSpaceManager::new(storage.clone(), engine.clone(), config.spaces.clone());
        let sessions = BrowserSessionManager::new(storage.clone(), engine.clone(), config.sessions);
        let leases = BrowserLeaseManager::new(storage.clone(), config.lease);
        let snapshots = Mutex::new(SnapshotEngine::new(config.snapshot));
        let sandbox = BrowserSandbox::new(config.sandbox.clone());
        let audit = Arc::new(BrowserAudit::new(storage.clone()));
        let session_allowlist: Arc<
            std::sync::Mutex<HashSet<(String, String, BrowserApprovalActionKind)>>,
        > = Arc::new(std::sync::Mutex::new(HashSet::new()));
        let cert_trust = Arc::new(LocalCertificateTrustController::new());
        let download_meta: Arc<std::sync::Mutex<HashMap<String, DownloadRuntimeMeta>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let event_bus: Arc<std::sync::RwLock<Option<EventBus>>> =
            Arc::new(std::sync::RwLock::new(None));
        let pending_prompts: Arc<std::sync::Mutex<HashMap<String, Vec<BrowserPagePrompt>>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let site_permissions: Arc<std::sync::Mutex<HashMap<String, bool>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let (prompt_events, _) = tokio::sync::broadcast::channel(128);
        if let Some(mut events) = engine.subscribe_events()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let audit_events = Arc::clone(&audit);
            let download_storage = storage.clone();
            let download_sandbox = sandbox.clone();
            let download_meta_events = Arc::clone(&download_meta);
            let event_bus_events = Arc::clone(&event_bus);
            let allowlist_events = Arc::clone(&session_allowlist);
            let cert_trust_events = Arc::clone(&cert_trust);
            let engine_events = Arc::clone(&engine);
            let pending_prompts_events = Arc::clone(&pending_prompts);
            let site_permissions_events = Arc::clone(&site_permissions);
            let prompt_events_events = prompt_events.clone();
            handle.spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(EngineEvent::NetworkEntry { entry }) => {
                            audit_events.record_network_entry(*entry);
                        }
                        Ok(EngineEvent::ConsoleEntry(entry)) => {
                            audit_events.record_console_entry(entry);
                        }
                        Ok(EngineEvent::DownloadDenied { download }) => {
                            let download = *download;
                            if download.guid.is_some()
                                || download.total_bytes.is_some()
                                || download.received_bytes.is_some()
                            {
                                download_meta_events.lock_or_recover().insert(
                                    download.download_id.clone(),
                                    DownloadRuntimeMeta {
                                        session_id: download.session_id.clone(),
                                        total_bytes: download.total_bytes,
                                        received_bytes: download.received_bytes,
                                        guid: download.guid.clone(),
                                    },
                                );
                            }
                            let _ = download_storage.insert_browser_download(&download).await;
                            publish_event_slot(
                                &event_bus_events,
                                ServerEvent::BrowserDownloadUpdated { download },
                            );
                        }
                        Ok(EngineEvent::DownloadEvent(download_event)) => {
                            handle_download_event(
                                &download_storage,
                                &download_sandbox,
                                &download_meta_events,
                                &event_bus_events,
                                download_event,
                            )
                            .await;
                        }
                        Ok(EngineEvent::PagePrompt { prompt }) => {
                            let remembered = if prompt.kind
                                == braid_protocol::browser::BrowserPromptKind::Permission
                            {
                                let key = site_permission_key(
                                    prompt.origin.as_deref().unwrap_or_default(),
                                    prompt.permission.as_deref(),
                                    prompt.kind,
                                );
                                site_permissions_events.lock_or_recover().get(&key).copied()
                            } else {
                                None
                            };
                            if let Some(accept) = remembered {
                                let request = BrowserPromptRespondRequest {
                                    accept,
                                    ..Default::default()
                                };
                                let _ = engine_events
                                    .respond_prompt(&prompt.session_id, &prompt.prompt_id, &request)
                                    .await;
                                let _ =
                                    prompt_events_events.send(HostToClient::PagePromptResolved {
                                        session_id: prompt.session_id.clone(),
                                        prompt_id: prompt.prompt_id.clone(),
                                    });
                            } else {
                                pending_prompts_events
                                    .lock_or_recover()
                                    .entry(prompt.session_id.clone())
                                    .or_default()
                                    .push(prompt.clone());
                                let _ =
                                    prompt_events_events.send(HostToClient::PagePrompt { prompt });
                            }
                        }
                        Ok(EngineEvent::PagePromptResolved {
                            session_id,
                            prompt_id,
                        }) => {
                            if let Some(prompts) = pending_prompts_events
                                .lock_or_recover()
                                .get_mut(&session_id)
                            {
                                prompts.retain(|prompt| prompt.prompt_id != prompt_id);
                            }
                            let _ = prompt_events_events.send(HostToClient::PagePromptResolved {
                                session_id,
                                prompt_id,
                            });
                        }
                        Ok(EngineEvent::SessionClosed { session_id, .. })
                        | Ok(EngineEvent::TargetDestroyed {
                            session_id: Some(session_id),
                            ..
                        }) => {
                            allowlist_events
                                .lock_or_recover()
                                .retain(|(sid, _, _)| sid != &session_id);
                            pending_prompts_events.lock_or_recover().remove(&session_id);
                            if cert_trust_events.on_session_closed(&session_id) {
                                let _ = engine_events
                                    .set_ignore_certificate_errors(&session_id, false)
                                    .await;
                            }
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        let memory_saver = MemorySaverPolicy::new(config.memory_saver.clone());
        Self {
            storage,
            engine,
            discovery,
            policy: PolicyEngine::new(),
            snapshots,
            sandbox,
            audit,
            spaces,
            sessions,
            leases,
            config,
            proxy: None,
            approvals: BrowserApprovalRouter::default(),
            handoffs: BrowserHandoffRouter::default(),
            handoff_lock: tokio::sync::Mutex::new(()),
            session_allowlist,
            cert_trust,
            local_servers_cache: Arc::new(Mutex::new(None)),
            excluded_local_ports: detect_host_listen_ports(),
            last_snapshots: std::sync::Mutex::new(HashMap::new()),
            download_meta,
            event_bus,
            observer_publisher: None,
            memory_saver,
            discarded_sessions: std::sync::Mutex::new(HashMap::new()),
            pending_prompts,
            site_permissions,
            prompt_events,
            audio_playing_sessions: std::sync::Mutex::new(HashSet::new()),
            unsaved_edit_sessions: std::sync::Mutex::new(HashSet::new()),
            devtools_sessions: std::sync::Mutex::new(HashSet::new()),
            subagent_step_console_errors: std::sync::Mutex::new(
                SubagentStepConsoleErrorCache::default(),
            ),
        }
    }

    /// Route host-side browser preflight requests through the host proxy relay.
    pub fn with_proxy(mut self, proxy: Arc<braid_core::proxy::ProxyRuntime>) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Attach the host event bus so browser events reach connected clients.
    pub fn with_event_bus(self, bus: EventBus) -> Self {
        *self.event_bus.write_or_recover() = Some(bus.clone());
        self.sessions.set_event_bus(bus.clone());
        let mut changes = self.leases.subscribe();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(change) => publish_envelope(
                        &bus,
                        ServerEvent::BrowserLeaseChanged {
                            session_id: change.session_id,
                            lease: change.lease,
                        },
                    ),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        self
    }

    /// Route published browser events through the host's observer event entry.
    ///
    /// The host injects one publisher that broadcasts the unchanged wire frame, derives hook
    /// events and publishes built-in subscribers. Without one (an embedded or test service) the
    /// service falls back to broadcasting on its own event bus.
    pub fn with_observer_publisher(mut self, publisher: Arc<dyn ObserverEventPublisher>) -> Self {
        self.observer_publisher = Some(publisher);
        self
    }

    /// Borrow the underlying storage handle.
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Borrow the policy engine.
    pub fn policy_engine(&self) -> &PolicyEngine {
        &self.policy
    }

    /// Borrow the sandbox.
    pub fn sandbox(&self) -> &BrowserSandbox {
        &self.sandbox
    }

    /// Borrow the control-lease manager for subagent coordination.
    pub(crate) fn leases(&self) -> &BrowserLeaseManager {
        &self.leases
    }

    /// Current service configuration.
    pub fn config(&self) -> &BrowserServiceConfig {
        &self.config
    }

    async fn publish(&self, event: ServerEvent) {
        let event = match event {
            ServerEvent::BrowserSessionUpdated { mut session } => {
                if let Ok(Some(handoff)) = self
                    .storage
                    .get_latest_browser_handoff(&session.session_id)
                    .await
                {
                    session.handoff = Some(handoff);
                }
                ServerEvent::BrowserSessionUpdated { session }
            }
            ServerEvent::BrowserSessionOpenedByAgent {
                mut session,
                project_id,
            } => {
                if let Ok(Some(handoff)) = self
                    .storage
                    .get_latest_browser_handoff(&session.session_id)
                    .await
                {
                    session.handoff = Some(handoff);
                }
                ServerEvent::BrowserSessionOpenedByAgent {
                    session,
                    project_id,
                }
            }
            other => other,
        };
        if let Some(publisher) = &self.observer_publisher {
            publisher
                .publish_observer_event(BROWSER_EVENT_STREAM, event)
                .await;
            return;
        }
        publish_event_slot(&self.event_bus, event);
    }

    /// Publish one browser event on the host-wide browser stream.
    pub(crate) async fn publish_event(&self, event: ServerEvent) {
        self.publish(event).await;
    }

    /// Capability bits of the active browser engine adjusted for this machine's real desktop.
    pub fn capabilities(&self) -> BrowserCapabilities {
        let mut capabilities = self.engine.capabilities();
        if capabilities.browser_engine.is_empty() {
            capabilities.browser_engine = "chromium".to_owned();
        }
        let native_display = platform_supports_native_window();
        capabilities.supports_native_browser_window =
            capabilities.supports_native_browser_window && native_display;
        let cft_platform = matches!(std::env::consts::OS, "macos" | "linux" | "windows");
        capabilities.supports_cft_download = capabilities.supports_cft_download && cft_platform;
        capabilities
    }

    /// Runtime discovery status and CfT download progress.
    pub async fn runtime_status(&self) -> BrowserResult<BrowserRuntimeStatusResponse> {
        let capabilities = self.capabilities();
        if capabilities.browser_engine == "electron" {
            return Ok(BrowserRuntimeStatusResponse {
                status: BrowserRuntimeInstallStatus::Ready,
                capabilities,
                progress: None,
            });
        }
        let status = self.discovery.runtime_status(&capabilities).await;
        let progress = status.download_progress.clone();
        let install = if status.browser_found || status.cft_installed {
            BrowserRuntimeInstallStatus::Ready
        } else if status.download_in_progress {
            BrowserRuntimeInstallStatus::Downloading
        } else if progress
            .as_ref()
            .is_some_and(|progress| progress.runtime == BrowserRuntimeInstallStatus::Failed)
        {
            BrowserRuntimeInstallStatus::Failed
        } else {
            BrowserRuntimeInstallStatus::NotInstalled
        };
        Ok(BrowserRuntimeStatusResponse {
            status: install,
            capabilities,
            progress,
        })
    }

    /// Download and install Chrome for Testing after explicit user confirmation.
    pub async fn prepare_runtime(
        &self,
        request: &BrowserPrepareRuntimeRequest,
    ) -> BrowserResult<BrowserRuntimeStatusResponse> {
        if self.capabilities().browser_engine == "electron" {
            return self.runtime_status().await;
        }
        let bus = self.event_bus.read_or_recover().clone();
        let sink: Option<DownloadProgressSink> = bus.map(|bus| {
            Arc::new(move |progress: BrowserDownloadProgress| {
                publish_envelope(
                    &bus,
                    ServerEvent::BrowserRuntimeDownloadProgress { progress },
                );
            }) as DownloadProgressSink
        });
        let _installation = self.discovery.install_cft(request, sink).await?;
        self.runtime_status().await
    }

    /// Ensure the default project-scoped space exists and return it.
    pub async fn ensure_project_space(
        &self,
        project_id: &str,
        name: Option<&str>,
    ) -> BrowserResult<BrowserSpace> {
        let space = self
            .spaces
            .ensure_project_space(
                project_id,
                name.unwrap_or("Browser"),
                BrowserDisplayMode::Headless,
            )
            .await?;
        self.publish(ServerEvent::BrowserSpaceUpdated {
            space: space.clone(),
        })
        .await;
        Ok(space)
    }

    /// List browser spaces.
    pub async fn list_spaces(
        &self,
        project_id: Option<&str>,
    ) -> BrowserResult<BrowserSpacesResponse> {
        Ok(BrowserSpacesResponse {
            spaces: self.spaces.list_spaces(project_id).await?,
        })
    }

    /// Create an explicit browser space.
    pub async fn create_space(
        &self,
        request: &CreateBrowserSpaceRequest,
    ) -> BrowserResult<BrowserSpaceResponse> {
        let space = self.spaces.create_space(request).await?;
        self.publish(ServerEvent::BrowserSpaceUpdated {
            space: space.clone(),
        })
        .await;
        Ok(BrowserSpaceResponse { space })
    }

    /// Look up one browser space.
    pub async fn get_space(&self, space_id: &str) -> BrowserResult<BrowserSpace> {
        self.spaces.get_space(space_id).await
    }

    /// Replace a browser space policy.
    pub async fn update_policy(
        &self,
        space_id: &str,
        request: &UpdateBrowserPolicyRequest,
    ) -> BrowserResult<BrowserSpaceResponse> {
        let space = self.spaces.update_policy(space_id, request).await?;
        self.publish(ServerEvent::BrowserSpaceUpdated {
            space: space.clone(),
        })
        .await;
        Ok(BrowserSpaceResponse { space })
    }

    /// Update a space's profile scope and user-agent mode, persist profile metadata and apply
    /// the resulting user agent to every live session in the space.
    pub async fn update_space_identity(
        &self,
        space_id: &str,
        request: &BrowserIdentityRequest,
    ) -> BrowserResult<BrowserSpaceResponse> {
        let space = self.spaces.update_identity(space_id, request).await?;
        let mode = space
            .user_agent_mode
            .unwrap_or(BrowserUserAgentMode::Native);
        let user_agent = build_user_agent(mode, DEFAULT_CHROME_USER_AGENT);
        for session in self.live_sessions_in_space(space_id).await? {
            if let Err(error) = self
                .engine
                .set_user_agent(&session.session_id, &user_agent)
                .await
            {
                tracing::debug!(
                    %error,
                    session_id = %session.session_id,
                    "applying browser space user agent to active session failed"
                );
            }
        }
        self.publish(ServerEvent::BrowserSpaceUpdated {
            space: space.clone(),
        })
        .await;
        Ok(BrowserSpaceResponse { space })
    }

    async fn live_sessions_in_space(&self, space_id: &str) -> BrowserResult<Vec<BrowserSession>> {
        let sessions = self.sessions.list_sessions(Some(space_id)).await?;
        Ok(sessions
            .into_iter()
            .filter(|session| {
                !matches!(
                    session.status,
                    BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
                )
            })
            .collect())
    }

    /// Validate and inject cookies into every live session of one browser space.
    pub async fn import_cookies(
        &self,
        space_id: &str,
        request: &BrowserCookieImportRequest,
    ) -> BrowserResult<BrowserCookieImportResponse> {
        self.spaces.get_space(space_id).await?;
        let plan = sanitize_cookies(&request.cookies);
        let sessions = self.live_sessions_in_space(space_id).await?;
        for session in &sessions {
            self.engine
                .import_cookies(&session.session_id, &plan.cookies)
                .await?;
        }
        Ok(BrowserCookieImportResponse {
            imported_count: plan.cookies.len() as u32,
            skipped_count: plan.skipped_count,
            warnings: plan.warnings,
        })
    }

    /// Clear cookies in every live session of one browser space, optionally filtered by domain.
    pub async fn clear_cookies(
        &self,
        space_id: &str,
        request: &BrowserClearCookiesRequest,
    ) -> BrowserResult<()> {
        self.spaces.get_space(space_id).await?;
        let domain = match request
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(domain) => {
                Some(sanitize_clear_domain(domain).map_err(BrowserError::InvalidRequest)?)
            }
            None => None,
        };
        for session in self.live_sessions_in_space(space_id).await? {
            self.engine
                .clear_cookies(&session.session_id, domain.as_deref())
                .await?;
        }
        Ok(())
    }

    /// List unpacked extensions configured for a space profile.
    pub async fn list_extensions(
        &self,
        space_id: &str,
    ) -> BrowserResult<BrowserExtensionsResponse> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        Ok(BrowserExtensionsResponse {
            extensions: list_profile_extensions(&profile_dir)?,
        })
    }

    /// Validate and register one unpacked MV3 extension for a space profile.
    pub async fn load_extension(
        &self,
        space_id: &str,
        request: &LoadBrowserExtensionRequest,
    ) -> BrowserResult<BrowserExtensionEntry> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        load_unpacked_extension(&profile_dir, &request.path)
    }

    /// Toggle one configured extension for a space profile.
    pub async fn toggle_extension(
        &self,
        space_id: &str,
        extension_id: &str,
        request: &ToggleBrowserExtensionRequest,
    ) -> BrowserResult<BrowserExtensionEntry> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        toggle_extension(&profile_dir, extension_id, request.enabled)
    }

    /// Remove one configured extension from a space profile.
    pub async fn remove_extension(&self, space_id: &str, extension_id: &str) -> BrowserResult<()> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        remove_extension(&profile_dir, extension_id)
    }

    /// List saved-password summaries of one space without any plaintext password.
    pub async fn list_passwords(&self, space_id: &str) -> BrowserResult<BrowserPasswordsResponse> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        Ok(BrowserPasswordsResponse {
            entries: PasswordVault::new(profile_dir).list()?,
        })
    }

    /// Save or update one password credential in a space profile vault.
    pub async fn save_password(
        &self,
        space_id: &str,
        request: &SaveBrowserPasswordRequest,
    ) -> BrowserResult<BrowserPasswordSummary> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        PasswordVault::new(profile_dir).save(request)
    }

    /// Reveal one saved password for an explicit human REST call only (never exposed to MCP).
    pub async fn reveal_password(
        &self,
        space_id: &str,
        entry_id: &str,
    ) -> BrowserResult<RevealBrowserPasswordResponse> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        PasswordVault::new(profile_dir).reveal(entry_id)
    }

    /// Delete one saved password from a space profile vault.
    pub async fn delete_password(&self, space_id: &str, entry_id: &str) -> BrowserResult<()> {
        let space = self.spaces.get_space(space_id).await?;
        let profile_dir = self.spaces.ensure_private_profile_dir(&space)?;
        PasswordVault::new(profile_dir).delete(entry_id)
    }

    /// Delete a browser space.
    pub async fn delete_space(&self, space_id: &str) -> BrowserResult<()> {
        self.spaces.delete_space(space_id).await
    }

    /// Discover local loopback development servers listening on common dev ports and ports
    /// already allowed by `space_id`. Results are cached in memory for 10 seconds.
    pub async fn list_local_servers(
        &self,
        space_id: &str,
    ) -> BrowserResult<BrowserLocalServersResponse> {
        let space = self.spaces.get_space(space_id).await?;
        let ports = candidate_ports(
            &space.policy.allowed_localhost_ports,
            &self.excluded_local_ports,
        );
        let probed = {
            let cached = self.local_servers_cache.lock().await;
            cached
                .as_ref()
                .filter(|entry| {
                    entry.scanned_at.elapsed() < LOCAL_SERVERS_CACHE_TTL
                        && entry.scanned_ports == ports
                })
                .map(|entry| entry.servers.clone())
        };
        let probed = match probed {
            Some(servers) => servers,
            None => {
                let servers = probe_local_servers(&ports, &self.excluded_local_ports).await;
                let mut cache = self.local_servers_cache.lock().await;
                *cache = Some(LocalServersCacheEntry {
                    scanned_at: tokio::time::Instant::now(),
                    scanned_ports: ports,
                    servers: servers.clone(),
                });
                servers
            }
        };
        let servers = probed
            .into_iter()
            .map(|entry| BrowserLocalServerEntry {
                allowed: true,
                port: entry.port,
                url: entry.url,
                origin: entry.origin,
                title: entry.title,
                process_name: entry.process_name,
            })
            .collect();
        Ok(BrowserLocalServersResponse { servers })
    }

    /// Allow one local loopback development server (`1024..=65535`) in a browser space by adding
    /// its port and loopback origins (`http://localhost:{port}`, `http://127.0.0.1:{port}`, plus
    /// any validated loopback `origin`) to the space policy and broadcasting `BrowserSpaceUpdated`.
    pub async fn allow_local_server(
        &self,
        space_id: &str,
        request: &AllowLocalServerRequest,
    ) -> BrowserResult<BrowserSpaceResponse> {
        let (port, origins) = validate_allow_local_server(request)?;
        let space = self.spaces.get_space(space_id).await?;
        let mut policy = space.policy;
        if !policy.allowed_localhost_ports.contains(&port) {
            policy.allowed_localhost_ports.push(port);
            policy.allowed_localhost_ports.sort_unstable();
        }
        for origin in origins {
            if !policy
                .trusted_dev_origins
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&origin))
            {
                policy.trusted_dev_origins.push(origin);
            }
        }
        let updated = self
            .spaces
            .update_policy(space_id, &UpdateBrowserPolicyRequest { policy })
            .await?;
        self.publish(ServerEvent::BrowserSpaceUpdated {
            space: updated.clone(),
        })
        .await;
        Ok(BrowserSpaceResponse { space: updated })
    }

    /// Open a browser session, launching its space on demand.
    pub async fn open_session(
        &self,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession> {
        let (session, _space) = self.open_session_core(request).await?;
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: session.clone(),
        })
        .await;
        Ok(session)
    }

    /// Open a browser session on behalf of an agent, signalling that the agent opened it.
    pub async fn open_agent_session(
        &self,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession> {
        let (session, space) = self.open_session_core(request).await?;
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: session.clone(),
        })
        .await;
        self.publish(ServerEvent::BrowserSessionOpenedByAgent {
            session: session.clone(),
            project_id: space.project_id.clone(),
        })
        .await;
        Ok(session)
    }

    /// Signal that an agent navigated or surfaced an existing session so clients focus its tab.
    pub async fn announce_agent_session(&self, session: &BrowserSession) -> BrowserResult<()> {
        let space = self.spaces.get_space(&session.space_id).await?;
        self.publish(ServerEvent::BrowserSessionOpenedByAgent {
            session: session.clone(),
            project_id: space.project_id.clone(),
        })
        .await;
        Ok(())
    }

    async fn open_session_core(
        &self,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<(BrowserSession, BrowserSpace)> {
        let space = self.spaces.get_space(&request.space_id).await?;
        let healthy = self.engine.health(&space.space_id).await.unwrap_or(false);
        if !healthy {
            self.spaces.launch_space(&space).await?;
            if let Ok(updated) = self.spaces.get_space(&space.space_id).await {
                self.publish(ServerEvent::BrowserSpaceUpdated { space: updated })
                    .await;
            }
        }
        let session = self.sessions.open_session(request).await?;
        if let Some(mode) = space.user_agent_mode {
            let user_agent = build_user_agent(mode, DEFAULT_CHROME_USER_AGENT);
            if let Err(error) = self
                .engine
                .set_user_agent(&session.session_id, &user_agent)
                .await
            {
                tracing::debug!(
                    %error,
                    session_id = %session.session_id,
                    "applying browser space user agent to new session failed"
                );
            }
        }
        let download_dir = self.sandbox.downloads_dir(&session.session_id);
        if let Err(error) = self
            .engine
            .set_download_behavior(&space.space_id, &download_dir)
            .await
        {
            tracing::debug!(%error, "routing browser downloads into the sandbox failed");
        }
        Ok((session, space))
    }

    /// Open a session in the project's default space, creating that space on demand.
    pub async fn open_project_session(
        &self,
        project_id: &str,
        thread_id: Option<String>,
        url: Option<String>,
    ) -> BrowserResult<BrowserSession> {
        let space = self.ensure_project_space(project_id, None).await?;
        self.open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id,
            url,
        })
        .await
    }

    /// Look up one browser session.
    pub async fn get_session(&self, session_id: &str) -> BrowserResult<BrowserSession> {
        let session = self.sessions.get_session(session_id).await?;
        let session = self.overlay_discarded(session);
        self.attach_handoff(session).await
    }

    /// List browser sessions.
    pub async fn list_sessions(
        &self,
        space_id: Option<&str>,
    ) -> BrowserResult<Vec<BrowserSession>> {
        let sessions = self.sessions.list_sessions(space_id).await?;
        let mut enriched = Vec::with_capacity(sessions.len());
        for session in sessions {
            let session = self.overlay_discarded(session);
            enriched.push(self.attach_handoff(session).await?);
        }
        Ok(enriched)
    }

    fn overlay_discarded(&self, mut session: BrowserSession) -> BrowserSession {
        let discarded = self
            .discarded_sessions
            .lock_or_recover()
            .contains_key(&session.session_id);
        if discarded {
            session.discarded = Some(true);
        }
        session
    }

    async fn attach_handoff(&self, mut session: BrowserSession) -> BrowserResult<BrowserSession> {
        session.handoff = self
            .storage
            .get_latest_browser_handoff(&session.session_id)
            .await?;
        Ok(session)
    }

    async fn session_with_handoff(&self, session_id: &str) -> BrowserResult<BrowserSession> {
        let session = self.sessions.get_session(session_id).await?;
        let session = self.overlay_discarded(session);
        self.attach_handoff(session).await
    }

    async fn publish_session_with_handoff(
        &self,
        mut session: BrowserSession,
        handoff: Option<BrowserHandoff>,
    ) -> BrowserResult<BrowserSession> {
        session.handoff = match handoff {
            Some(handoff) => Some(handoff),
            None => {
                self.storage
                    .get_latest_browser_handoff(&session.session_id)
                    .await?
            }
        };
        let session = self.overlay_discarded(session);
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: session.clone(),
        })
        .await;
        Ok(session)
    }

    async fn active_handoff_record(
        &self,
        session_id: &str,
    ) -> BrowserResult<Option<braid_core::storage::browser::BrowserHandoffRecord>> {
        Ok(self
            .storage
            .get_active_browser_handoff_record(session_id)
            .await?)
    }

    async fn ensure_no_active_handoff(&self, session_id: &str) -> BrowserResult<()> {
        if let Some(active) = self.active_handoff_record(session_id).await?
            && matches!(
                active.handoff.status,
                BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing
            )
        {
            return Err(BrowserError::HumanHandoffRequired(format!(
                "human handoff `{}` is {}; wait with browser_control action 'wait' or browser_request_human until the human returns control",
                active.handoff.handoff_id,
                active.handoff.status.as_str()
            )));
        }
        Ok(())
    }

    fn effective_handoff_timeout_ms(&self, requested: Option<u64>) -> i64 {
        let max = self.config.handoff.max_timeout_ms.max(1);
        let default = self.config.handoff.default_timeout_ms.clamp(1, max);
        let timeout = requested.unwrap_or(default).clamp(1, max);
        i64::try_from(timeout).unwrap_or(i64::MAX)
    }

    /// Pending page-level prompts of one session.
    pub async fn list_prompts(&self, session_id: &str) -> BrowserResult<BrowserPromptsResponse> {
        self.sessions.get_session(session_id).await?;
        let prompts = self
            .pending_prompts
            .lock_or_recover()
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        Ok(BrowserPromptsResponse { prompts })
    }

    /// Respond to one pending page-level prompt and remember a site permission when asked.
    pub async fn respond_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        request: &BrowserPromptRespondRequest,
    ) -> BrowserResult<()> {
        self.sessions.get_session(session_id).await?;
        let prompt = {
            let prompts = self.pending_prompts.lock_or_recover();
            prompts
                .get(session_id)
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|entry| entry.prompt_id == prompt_id)
                        .cloned()
                })
                .ok_or_else(|| BrowserError::NotFound(format!("page prompt `{prompt_id}`")))?
        };
        self.engine
            .respond_prompt(session_id, prompt_id, request)
            .await?;
        if request.remember_site.unwrap_or(false) {
            let key = site_permission_key(
                prompt.origin.as_deref().unwrap_or_default(),
                prompt.permission.as_deref(),
                prompt.kind,
            );
            self.site_permissions
                .lock_or_recover()
                .insert(key, request.accept);
        }
        {
            let mut prompts = self.pending_prompts.lock_or_recover();
            if let Some(entries) = prompts.get_mut(session_id) {
                entries.retain(|entry| entry.prompt_id != prompt_id);
                if entries.is_empty() {
                    prompts.remove(session_id);
                }
            }
        }
        let _ = self.prompt_events.send(HostToClient::PagePromptResolved {
            session_id: session_id.to_owned(),
            prompt_id: prompt_id.to_owned(),
        });
        Ok(())
    }

    /// Subscribe to browser WebSocket page-prompt frames emitted by this service.
    pub fn subscribe_prompt_events(&self) -> tokio::sync::broadcast::Receiver<HostToClient> {
        self.prompt_events.subscribe()
    }

    /// Look up one remembered site permission decision.
    pub fn remembered_site_permission(
        &self,
        origin: &str,
        permission: Option<&str>,
        kind: braid_protocol::browser::BrowserPromptKind,
    ) -> Option<bool> {
        let key = site_permission_key(origin, permission, kind);
        self.site_permissions.lock_or_recover().get(&key).copied()
    }

    /// Mark whether a session is currently playing unmuted audio.
    pub fn set_audio_playing(&self, session_id: &str, playing: bool) {
        let mut playing_set = self.audio_playing_sessions.lock_or_recover();
        if playing {
            playing_set.insert(session_id.to_owned());
        } else {
            playing_set.remove(session_id);
        }
    }

    /// Mark whether a session currently holds unsaved form edits.
    pub fn set_unsaved_edits(&self, session_id: &str, unsaved: bool) {
        let mut edits = self.unsaved_edit_sessions.lock_or_recover();
        if unsaved {
            edits.insert(session_id.to_owned());
        } else {
            edits.remove(session_id);
        }
    }

    /// Remember console errors observed for one subagent step in this process.
    pub(crate) fn set_subagent_step_console_errors(
        &self,
        session_id: &str,
        step_id: &str,
        errors: Vec<String>,
    ) {
        if errors.is_empty() {
            return;
        }
        self.subagent_step_console_errors
            .lock_or_recover()
            .insert(session_id, step_id, errors);
    }

    /// Recover console errors recorded for one subagent step of a session.
    pub(crate) fn subagent_step_console_errors(
        &self,
        session_id: &str,
        step_id: &str,
    ) -> Option<Vec<String>> {
        self.subagent_step_console_errors
            .lock_or_recover()
            .get(session_id, step_id)
    }

    /// Mark whether DevTools is currently attached to a session.
    pub fn set_devtools_attached(&self, session_id: &str, attached: bool) {
        let mut sessions = self.devtools_sessions.lock_or_recover();
        if attached {
            sessions.insert(session_id.to_owned());
        } else {
            sessions.remove(session_id);
        }
    }

    fn session_has_pending_prompt(&self, session_id: &str) -> bool {
        self.pending_prompts
            .lock_or_recover()
            .get(session_id)
            .is_some_and(|prompts| !prompts.is_empty())
    }

    /// Discard every idle, unprotected session across all spaces.
    pub async fn discard_idle_sessions(&self, now_ms: i64) -> BrowserResult<Vec<String>> {
        self.discard_idle_sessions_in_space(None, now_ms).await
    }

    /// Discard every idle, unprotected session of one space (or the whole host when `None`).
    pub async fn discard_idle_sessions_in_space(
        &self,
        space_id: Option<&str>,
        now_ms: i64,
    ) -> BrowserResult<Vec<String>> {
        let sessions = self.sessions.list_sessions(space_id).await?;
        let pending_approvals: HashSet<String> = self
            .storage
            .list_browser_approvals(None, Some(BrowserApprovalStatus::Pending))
            .await?
            .into_iter()
            .map(|approval| approval.session_id)
            .collect();
        let mut active_counts: HashMap<String, usize> = HashMap::new();
        for session in &sessions {
            let already_discarded = self
                .discarded_sessions
                .lock_or_recover()
                .contains_key(&session.session_id);
            if !already_discarded
                && !matches!(
                    session.status,
                    BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
                )
            {
                *active_counts.entry(session.space_id.clone()).or_default() += 1;
            }
        }
        let mut ordered = sessions;
        ordered.sort_by_key(|session| (session.updated_at, session.session_id.clone()));
        let mut discarded = Vec::new();
        for session in ordered {
            let already_discarded = self
                .discarded_sessions
                .lock_or_recover()
                .contains_key(&session.session_id);
            if already_discarded
                || matches!(
                    session.status,
                    BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
                )
            {
                continue;
            }
            let lease = self.leases.get_lease(&session.session_id).await?;
            let active_agent_lease = lease.is_some_and(|lease| {
                lease.owner_kind == LeaseOwnerKind::Agent
                    && lease.status == braid_protocol::browser::LeaseStatus::Active
                    && lease.expires_at > now_ms
            });
            let audio_playing = !session.muted
                && self
                    .audio_playing_sessions
                    .lock_or_recover()
                    .contains(&session.session_id);
            let has_unsaved_edits = self
                .unsaved_edit_sessions
                .lock_or_recover()
                .contains(&session.session_id);
            let devtools_attached = self
                .devtools_sessions
                .lock_or_recover()
                .contains(&session.session_id);
            let active_tabs_in_space = active_counts.get(&session.space_id).copied().unwrap_or(0);
            let candidate = MemorySaverCandidate {
                session_id: session.session_id.clone(),
                last_active_at: session.updated_at,
                discarded: false,
                active_agent_lease,
                audio_playing,
                pending_prompt: self.session_has_pending_prompt(&session.session_id),
                pending_approval: pending_approvals.contains(&session.session_id),
                has_unsaved_edits,
                devtools_attached,
                active_tabs_in_space,
            };
            match self.memory_saver.evaluate(&candidate, now_ms) {
                MemorySaverDecision::Discard => {
                    if let Err(error) = self.engine.discard_session(&session.session_id).await {
                        tracing::debug!(%error, session_id = %session.session_id, "memory saver discard failed");
                        continue;
                    }
                    self.discarded_sessions.lock_or_recover().insert(
                        session.session_id.clone(),
                        (session.url.clone(), session.title.clone()),
                    );
                    if let Some(count) = active_counts.get_mut(&session.space_id) {
                        *count = count.saturating_sub(1);
                    }
                    let mut stored = session.clone();
                    stored.updated_at = now_ms;
                    let mut published = self
                        .storage
                        .upsert_browser_session(&stored)
                        .await
                        .unwrap_or(stored);
                    published.discarded = Some(true);
                    self.publish(ServerEvent::BrowserSessionUpdated { session: published })
                        .await;
                    discarded.push(session.session_id);
                }
                MemorySaverDecision::Skip(_) => {}
            }
        }
        Ok(discarded)
    }

    /// Restore a previously discarded session to its saved page.
    pub async fn restore_session(&self, session_id: &str) -> BrowserResult<BrowserSession> {
        let mut session = self.sessions.get_session(session_id).await?;
        let saved = self.discarded_sessions.lock_or_recover().remove(session_id);
        let Some((url, _title)) = saved else {
            return Ok(session);
        };
        let restore_url = if url.trim().is_empty() {
            session.url.clone()
        } else {
            url
        };
        if !restore_url.is_empty() {
            session.url = restore_url.clone();
        }
        session.status = BrowserSessionStatus::Active;
        session.updated_at = braid_core::now_ms();
        let mut restored = self.storage.upsert_browser_session(&session).await?;
        let _ = self.engine.restore_session(session_id, &restore_url).await;
        restored.discarded = Some(false);
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: restored.clone(),
        })
        .await;
        Ok(restored)
    }

    /// Close one browser session and revoke its lease.
    ///
    /// An active handoff is cancelled with `decided_by = "session_closed"` so its waiter exits
    /// instead of blocking until the handoff deadline.
    pub async fn close_session(&self, session_id: &str) -> BrowserResult<()> {
        let _handoff_guard = self.handoff_lock.lock().await;
        self.leases.revoke_for_session_close(session_id).await?;
        if self.cert_trust.on_session_closed(session_id) {
            let _ = self
                .engine
                .set_ignore_certificate_errors(session_id, false)
                .await;
        }
        let result = self.sessions.close_session(session_id).await;
        let _ = self
            .sandbox
            .clear_uploads(session_id, "session_closed")
            .await;
        self.last_snapshots.lock_or_recover().remove(session_id);
        self.clear_session_allowlist(session_id);
        self.discarded_sessions.lock_or_recover().remove(session_id);
        self.pending_prompts.lock_or_recover().remove(session_id);
        self.download_meta
            .lock_or_recover()
            .retain(|_, meta| meta.session_id != session_id);
        self.subagent_step_console_errors
            .lock_or_recover()
            .prune_session(session_id);
        for set in [
            &self.audio_playing_sessions,
            &self.unsaved_edit_sessions,
            &self.devtools_sessions,
        ] {
            set.lock_or_recover().remove(session_id);
        }
        let mut closed_handoff_id = None;
        if let Some(record) = self.active_handoff_record(session_id).await? {
            let now = braid_core::now_ms();
            let transition = self
                .storage
                .finish_browser_handoff_without_agent_lease(
                    &record.handoff.handoff_id,
                    BrowserHandoffStatus::Cancelled,
                    Some("session_closed"),
                    now,
                )
                .await?;
            let _ = self
                .publish_session_with_handoff(transition.session, Some(transition.handoff))
                .await;
            closed_handoff_id = Some(record.handoff.handoff_id);
        }
        if let Ok(Some(session)) = self.storage.get_browser_session(session_id).await {
            let _ = self.publish_session_with_handoff(session, None).await;
        }
        if let Some(handoff_id) = closed_handoff_id {
            let _ = self
                .handoffs
                .resolve(&handoff_id, BrowserHandoffStatus::Cancelled);
        }
        result
    }

    /// Navigate one browser session as the local operator (hard-block policy check only).
    pub async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        self.require_url_not_denied(&space, &request.url, BrowserActionPermission::ExecuteUrl)?;
        self.navigate_internal(&session, &space, request, "human", "browser.navigate", None)
            .await
    }

    /// Navigate one browser session on behalf of an agent, enforcing policy approvals.
    pub async fn navigate_agent(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        actor: &str,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        self.ensure_no_active_handoff(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let approval_id = self
            .enforce_url_policy(
                &space,
                &session,
                &request.url,
                BrowserActionPermission::ExecuteUrl,
                actor,
                "mcp.browser_navigate",
            )
            .await?;
        self.navigate_internal(
            &session,
            &space,
            request,
            actor,
            "mcp.browser_navigate",
            approval_id,
        )
        .await
    }

    /// Approve a short-lived loopback certificate challenge for one session, temporarily enable
    /// certificate error bypass for that loopback origin, and retry navigation to the original URL.
    pub async fn trust_local_certificate(
        &self,
        session_id: &str,
        challenge_id: &str,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        let space = self.spaces.get_space(&session.space_id).await?;
        let approved = self
            .cert_trust
            .approve_challenge(session_id, challenge_id)?;
        self.require_url_not_denied(&space, &approved.url, BrowserActionPermission::ExecuteUrl)?;
        self.engine
            .set_ignore_certificate_errors(session_id, true)
            .await?;
        self.navigate_internal(
            &session,
            &space,
            &NavigateBrowserRequest { url: approved.url },
            "human",
            "browser.trust_certificate",
            None,
        )
        .await
    }

    async fn navigate_internal(
        &self,
        session: &BrowserSession,
        space: &BrowserSpace,
        request: &NavigateBrowserRequest,
        actor: &str,
        tool: &str,
        approval_id: Option<String>,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let previous_url = session.url.clone();
        if self
            .cert_trust
            .is_origin_trusted(&session.session_id, &request.url)
        {
            let _ = self
                .engine
                .set_ignore_certificate_errors(&session.session_id, true)
                .await;
        } else if self
            .cert_trust
            .on_session_navigated(&session.session_id, &request.url)
        {
            let _ = self
                .engine
                .set_ignore_certificate_errors(&session.session_id, false)
                .await;
        }
        self.preflight_redirect_and_download(space, &request.url)
            .await?;
        let response = self
            .sessions
            .navigate(&session.session_id, request, &space.policy)
            .await?;
        if let Some(mut nav_error) = response.navigation_error {
            self.cert_trust
                .attach_challenge_if_eligible(&session.session_id, &mut nav_error);
            self.sessions
                .set_last_error(&session.session_id, Some(nav_error.clone()));
            let mut updated = response.session;
            updated.last_error = Some(nav_error.clone());
            let origin = origin_of(&request.url);
            let facts = BrowserHostFacts {
                facts: vec![format!(
                    "navigation failed: {} ({})",
                    nav_error.error_code,
                    nav_error.kind.as_str()
                )],
                final_url: Some(request.url.clone()),
                origin: (!origin.is_empty()).then_some(origin.clone()),
                navigation_hops: vec![request.url.clone()],
                blocked_redirect_count: 0,
                uploads_cleared: false,
                masked: false,
                download_path: None,
                screenshot_blob_sha256: None,
            };
            self.record_action(
                &session.session_id,
                session.thread_id.clone(),
                actor,
                tool,
                origin,
                BrowserActionKind::Navigate,
                &request.url,
                BrowserActionResult::Failed,
                facts,
                approval_id,
            )
            .await?;
            self.publish(ServerEvent::BrowserSessionUpdated {
                session: updated.clone(),
            })
            .await;
            return Ok(BrowserNavigateResponse {
                session: updated,
                snapshot: None,
                navigation_error: Some(nav_error),
            });
        }
        let final_url = if response.session.url.is_empty() {
            request.url.clone()
        } else {
            response.session.url.clone()
        };
        if self
            .cert_trust
            .on_session_navigated(&session.session_id, &final_url)
        {
            let _ = self
                .engine
                .set_ignore_certificate_errors(&session.session_id, false)
                .await;
        }
        let uploads_cleared = self
            .sandbox
            .on_navigation(
                &session.session_id,
                &origin_or_url(&previous_url),
                &origin_or_url(&final_url),
            )
            .await
            .unwrap_or(false);
        self.sessions.set_last_error(&session.session_id, None);
        let mut updated = response.session;
        updated.last_error = None;
        if self.policy.is_sensitive_host(&final_url)
            && updated.status != BrowserSessionStatus::WaitingHuman
        {
            updated.status = BrowserSessionStatus::WaitingHuman;
            updated.updated_at = braid_core::now_ms();
            updated = self.storage.upsert_browser_session(&updated).await?;
            updated.last_error = None;
        }
        let origin = origin_of(&final_url);
        let facts = BrowserHostFacts {
            facts: vec!["navigated through the host policy gateway".to_owned()],
            final_url: Some(final_url.clone()),
            origin: (!origin.is_empty()).then_some(origin.clone()),
            navigation_hops: vec![request.url.clone(), final_url.clone()],
            blocked_redirect_count: 0,
            uploads_cleared,
            masked: false,
            download_path: None,
            screenshot_blob_sha256: None,
        };
        self.record_action(
            &session.session_id,
            session.thread_id.clone(),
            actor,
            tool,
            origin,
            BrowserActionKind::Navigate,
            &request.url,
            BrowserActionResult::Ok,
            facts,
            approval_id,
        )
        .await?;
        if let Some(sanitized_url) = crate::session::sanitize_visit_url(&updated.url) {
            let _ = self
                .storage
                .record_browser_visit(
                    &updated.space_id,
                    &sanitized_url,
                    &updated.title,
                    updated.favicon_url.as_deref(),
                    updated.updated_at,
                )
                .await;
        }
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: updated.clone(),
        })
        .await;
        Ok(BrowserNavigateResponse {
            session: updated,
            snapshot: None,
            navigation_error: None,
        })
    }

    /// Navigate back in one session's history.
    pub async fn go_back(&self, session_id: &str) -> BrowserResult<BrowserNavigateResponse> {
        self.history_action(session_id, BrowserActionKind::Back)
            .await
    }

    /// Navigate forward in one session's history.
    pub async fn go_forward(&self, session_id: &str) -> BrowserResult<BrowserNavigateResponse> {
        self.history_action(session_id, BrowserActionKind::Forward)
            .await
    }

    /// Reload the current page.
    pub async fn reload(&self, session_id: &str) -> BrowserResult<BrowserNavigateResponse> {
        self.reload_with_options(session_id, false).await
    }

    /// Reload the current page, optionally bypassing the browser cache (hard reload).
    pub async fn reload_with_options(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        self.require_url_not_denied(&space, &session.url, BrowserActionPermission::ExecuteUrl)?;
        let response = self
            .sessions
            .reload_with_options(session_id, ignore_cache)
            .await?;
        let mut updated = response.session;
        if self.policy.is_sensitive_host(&updated.url)
            && updated.status != BrowserSessionStatus::WaitingHuman
        {
            updated.status = BrowserSessionStatus::WaitingHuman;
            updated.updated_at = braid_core::now_ms();
            updated = self.storage.upsert_browser_session(&updated).await?;
        }
        let origin = origin_of(&updated.url);
        let facts = BrowserHostFacts {
            facts: vec![if ignore_cache {
                "reloaded page bypassing cache".to_owned()
            } else {
                "reloaded page".to_owned()
            }],
            final_url: Some(updated.url.clone()),
            origin: (!origin.is_empty()).then_some(origin.clone()),
            navigation_hops: Vec::new(),
            blocked_redirect_count: 0,
            uploads_cleared: false,
            masked: false,
            download_path: None,
            screenshot_blob_sha256: None,
        };
        self.record_action(
            session_id,
            updated.thread_id.clone(),
            "human",
            "browser.history",
            origin,
            BrowserActionKind::Reload,
            if ignore_cache {
                "Reload(ignore_cache=true)"
            } else {
                "Reload"
            },
            BrowserActionResult::Ok,
            facts,
            None,
        )
        .await?;
        let mut navigation_error = response.navigation_error;
        if let Some(err) = navigation_error.as_mut() {
            self.cert_trust
                .attach_challenge_if_eligible(session_id, err);
            self.sessions.set_last_error(session_id, Some(err.clone()));
            updated.last_error = Some(err.clone());
        } else {
            self.sessions.set_last_error(session_id, None);
            updated.last_error = None;
        }
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: updated.clone(),
        })
        .await;
        Ok(BrowserNavigateResponse {
            session: updated,
            snapshot: response.snapshot,
            navigation_error,
        })
    }

    /// Mute or unmute audio playback for one session, persisting and broadcasting the new state.
    pub async fn set_muted(&self, session_id: &str, muted: bool) -> BrowserResult<BrowserSession> {
        let mut session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        self.sessions.set_muted(session_id, muted).await?;
        session.muted = muted;
        session.updated_at = braid_core::now_ms();
        let persisted = self.storage.upsert_browser_session(&session).await?;
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: persisted.clone(),
        })
        .await;
        Ok(persisted)
    }

    /// List sanitized visit history entries for one browser space.
    pub async fn list_visits(
        &self,
        space_id: &str,
        query: Option<&str>,
        limit: i64,
    ) -> BrowserResult<BrowserVisitsResponse> {
        self.spaces.get_space(space_id).await?;
        let visits = self
            .storage
            .list_browser_visits(space_id, query, limit.clamp(1, 200))
            .await?;
        Ok(BrowserVisitsResponse { visits })
    }

    /// Delete one visit history entry in a browser space.
    pub async fn delete_visit(
        &self,
        space_id: &str,
        visit_id: &str,
    ) -> BrowserResult<BrowserVisitEntry> {
        self.spaces.get_space(space_id).await?;
        self.storage
            .delete_browser_visit(space_id, visit_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser visit `{visit_id}`")))
    }

    /// Clear visit history entries in a browser space and return the removed entries for Undo.
    pub async fn clear_visits(
        &self,
        space_id: &str,
        since_ms: Option<i64>,
    ) -> BrowserResult<BrowserVisitsResponse> {
        self.spaces.get_space(space_id).await?;
        let visits = self
            .storage
            .clear_browser_visits(space_id, since_ms)
            .await?;
        Ok(BrowserVisitsResponse { visits })
    }

    /// Restore previously cleared visit history entries into a browser space after URL sanitization.
    pub async fn restore_visits(
        &self,
        space_id: &str,
        visits: &[BrowserVisitEntry],
    ) -> BrowserResult<BrowserVisitsResponse> {
        self.spaces.get_space(space_id).await?;
        let sanitized: Vec<BrowserVisitEntry> = visits
            .iter()
            .filter_map(|entry| {
                let clean_url = crate::session::sanitize_visit_url(&entry.url)?;
                Some(BrowserVisitEntry {
                    visit_id: entry.visit_id.clone(),
                    space_id: space_id.to_owned(),
                    url: clean_url,
                    title: entry.title.clone(),
                    favicon_url: entry.favicon_url.clone(),
                    visit_count: entry.visit_count.max(1),
                    last_visited_at: entry.last_visited_at,
                    created_at: entry.created_at,
                })
            })
            .collect();
        let restored = self
            .storage
            .restore_browser_visits(space_id, &sanitized)
            .await?;
        Ok(BrowserVisitsResponse { visits: restored })
    }

    /// Navigate browser history or reload on behalf of an agent.
    pub async fn history_action_agent(
        &self,
        session_id: &str,
        kind: BrowserActionKind,
        actor: &str,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        self.ensure_no_active_handoff(session_id).await?;
        self.history_action_with(session, kind, actor, "mcp.browser_navigate", None)
            .await
    }

    async fn history_action(
        &self,
        session_id: &str,
        kind: BrowserActionKind,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        self.require_url_not_denied(&space, &session.url, BrowserActionPermission::ExecuteUrl)?;
        self.history_action_with(session, kind, "human", "browser.history", None)
            .await
    }

    async fn history_action_with(
        &self,
        session: BrowserSession,
        kind: BrowserActionKind,
        actor: &str,
        tool: &str,
        approval_id: Option<String>,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let session_id = session.session_id.clone();
        let request = browser_act_request(0, kind);
        let response = self.sessions.act(&session_id, &request).await?;
        let mut updated = self.sessions.get_session(&session_id).await?;
        if let Some(final_url) = response.action.host_facts.final_url.clone()
            && final_url != updated.url
            && !final_url.is_empty()
        {
            updated.url = final_url;
            updated.updated_at = braid_core::now_ms();
            updated = self.storage.upsert_browser_session(&updated).await?;
        }
        if self.policy.is_sensitive_host(&updated.url)
            && updated.status != BrowserSessionStatus::WaitingHuman
        {
            updated.status = BrowserSessionStatus::WaitingHuman;
            updated.updated_at = braid_core::now_ms();
            updated = self.storage.upsert_browser_session(&updated).await?;
            self.publish(ServerEvent::BrowserSessionUpdated {
                session: updated.clone(),
            })
            .await;
            if actor != "human" {
                return Err(BrowserError::HumanHandoffRequired(
                    "sensitive page requires a human operator".to_owned(),
                ));
            }
        }
        let origin = origin_of(&updated.url);
        let facts = response.action.host_facts.clone();
        self.record_action(
            &session_id,
            updated.thread_id.clone(),
            actor,
            tool,
            origin,
            kind,
            &format!("{kind:?}"),
            BrowserActionResult::Ok,
            facts,
            approval_id,
        )
        .await?;
        if self
            .cert_trust
            .on_session_navigated(&session_id, &updated.url)
        {
            let _ = self
                .engine
                .set_ignore_certificate_errors(&session_id, false)
                .await;
        }
        self.publish(ServerEvent::BrowserSessionUpdated {
            session: updated.clone(),
        })
        .await;
        Ok(BrowserNavigateResponse {
            session: updated,
            snapshot: response.snapshot,
            navigation_error: None,
        })
    }

    /// Stop an in-flight page load through the active browser engine.
    pub async fn stop_loading(&self, session_id: &str) -> BrowserResult<()> {
        self.sessions.get_session(session_id).await?;
        self.sessions.stop_loading(session_id).await
    }

    /// Search the current page as a human-only ephemeral UI control (no lease or audit gate).
    pub async fn find_in_page(
        &self,
        session_id: &str,
        request: &BrowserFindRequest,
    ) -> BrowserResult<BrowserFindResponse> {
        self.sessions.get_session(session_id).await?;
        let (matches_count, active_match_ordinal) = self
            .engine
            .find_in_page(
                session_id,
                &request.text,
                request.forward,
                request.find_next,
            )
            .await?;
        Ok(BrowserFindResponse {
            matches_count,
            active_match_ordinal,
        })
    }

    /// Set the page zoom percentage of one session as a human-only ephemeral UI control.
    pub async fn set_zoom(
        &self,
        session_id: &str,
        request: &BrowserZoomRequest,
    ) -> BrowserResult<BrowserZoomResponse> {
        self.sessions.get_session(session_id).await?;
        let percent = request.percent.clamp(25, 300);
        self.engine.set_zoom(session_id, percent).await?;
        Ok(BrowserZoomResponse { percent })
    }

    /// Override or reset the emulated viewport and touch simulation of one session.
    pub async fn set_viewport(
        &self,
        session_id: &str,
        request: &BrowserViewportRequest,
    ) -> BrowserResult<()> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        if request.reset {
            self.engine.clear_viewport_override(session_id).await?;
            return Ok(());
        }
        let width = request.width.clamp(240, 4096);
        let height = request.height.clamp(240, 4096);
        self.engine
            .set_viewport(session_id, width, height, request.dpr_x100, request.mobile)
            .await?;
        self.engine
            .set_touch_emulation(session_id, request.touch)
            .await?;
        Ok(())
    }

    /// Emulate the preferred site color scheme for one session (`System` clears the override).
    pub async fn set_appearance(
        &self,
        session_id: &str,
        mode: BrowserAppearanceMode,
    ) -> BrowserResult<()> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        if mode == BrowserAppearanceMode::Unknown {
            return Err(BrowserError::InvalidRequest(
                "unknown browser appearance mode".to_owned(),
            ));
        }
        self.engine.set_color_scheme(session_id, mode).await
    }

    /// Navigation back/forward availability and zoom state for one session.
    pub async fn history_state(&self, session_id: &str) -> BrowserResult<BrowserHistoryResponse> {
        self.sessions.get_session(session_id).await?;
        let (can_go_back, can_go_forward, zoom_percent) =
            self.engine.navigation_state(session_id).await?;
        Ok(BrowserHistoryResponse {
            can_go_back,
            can_go_forward,
            zoom_percent,
        })
    }

    /// Capture a structured snapshot.
    pub async fn snapshot(
        &self,
        session_id: &str,
        request: &SnapshotRequest,
    ) -> BrowserResult<BrowserSnapshotResponse> {
        let snapshot = self.snapshot_as(session_id, request, "browser").await?;
        Ok(BrowserSnapshotResponse { snapshot })
    }

    /// Capture a structured snapshot attributed to an actor.
    pub async fn snapshot_as(
        &self,
        session_id: &str,
        request: &SnapshotRequest,
        actor: &str,
    ) -> BrowserResult<BrowserSnapshot> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let approval_id = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                actor,
                "browser.snapshot",
            )
            .await?;
        let mut snapshot = {
            let mut snapshots = self.snapshots.lock().await;
            let captured = snapshots
                .capture(self.engine.as_ref(), &session, request)
                .await?;
            let mut captured = captured;
            if request.include_diff
                && let Some(previous) = self
                    .last_snapshots
                    .lock_or_recover()
                    .get(session_id)
                    .cloned()
            {
                captured.diff = Some(snapshots.diff(&previous, &captured));
            }
            captured
        };
        if snapshot.url.is_empty() {
            snapshot.url = session.url.clone();
        }
        if snapshot.title.is_empty() {
            snapshot.title = session.title.clone();
        }
        let sensitive = self.policy.is_sensitive_host(&session.url)
            || self.policy.is_sensitive_host(&snapshot.url);
        if sensitive {
            crate::snapshot::mask_sensitive_snapshot(&mut snapshot);
            snapshot.nodes.clear();
            snapshot.node_count = 0;
            snapshot.text_excerpt =
                "[sensitive identity or payment page content masked by the host]".to_owned();
            snapshot.text_truncated = false;
            snapshot.screenshot_blob_sha256 = None;
            snapshot.diff = None;
        }
        self.last_snapshots
            .lock_or_recover()
            .insert(session_id.to_owned(), snapshot.clone());
        self.storage.insert_browser_snapshot(&snapshot).await?;
        if let Ok(Some(mut stored)) = self.storage.get_browser_session(session_id).await {
            stored.last_snapshot_id = Some(snapshot.snapshot_id.clone());
            if !snapshot.url.is_empty() {
                stored.url = snapshot.url.clone();
            }
            if !snapshot.title.is_empty() {
                stored.title = snapshot.title.clone();
            }
            stored.updated_at = braid_core::now_ms();
            if let Ok(persisted) = self.storage.upsert_browser_session(&stored).await {
                self.publish(ServerEvent::BrowserSessionUpdated { session: persisted })
                    .await;
            }
        }
        let facts = BrowserHostFacts {
            facts: if sensitive {
                vec!["sensitive page snapshot masked by the host".to_owned()]
            } else {
                vec![format!("captured {} snapshot nodes", snapshot.node_count)]
            },
            final_url: Some(snapshot.url.clone()),
            origin: Some(origin_of(&snapshot.url)).filter(|origin| !origin.is_empty()),
            navigation_hops: Vec::new(),
            blocked_redirect_count: 0,
            uploads_cleared: false,
            masked: sensitive,
            download_path: None,
            screenshot_blob_sha256: snapshot.screenshot_blob_sha256.clone(),
        };
        self.record_action(
            session_id,
            session.thread_id.clone(),
            actor,
            "browser.snapshot",
            origin_of(&snapshot.url),
            BrowserActionKind::Snapshot,
            &snapshot.snapshot_id,
            BrowserActionResult::Ok,
            facts,
            approval_id,
        )
        .await?;
        Ok(snapshot)
    }

    /// Execute one interaction action.
    pub async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> BrowserResult<BrowserActResponse> {
        self.act_as(session_id, request, "agent", "browser.act")
            .await
    }

    /// Execute one interaction action attributed to an actor and tool name.
    pub async fn act_as(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
        actor: &str,
        tool: &str,
    ) -> BrowserResult<BrowserActResponse> {
        self.leases
            .verify_fencing(session_id, request.fencing_token, braid_core::now_ms())
            .await?;
        // Slide the lease deadline on every successful agent action so long, careful
        // interaction sequences do not expire mid-flight without changing the token.
        let _ = self.leases.extend(session_id, request.fencing_token).await;
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        self.ensure_no_active_handoff(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let target_url = if request.kind == BrowserActionKind::Navigate {
            request.url.as_deref().unwrap_or(&session.url)
        } else {
            &session.url
        };
        if request.kind == BrowserActionKind::Navigate {
            self.preflight_redirect_and_download(&space, target_url)
                .await?;
        }
        let approval_id = self
            .enforce_url_policy(
                &space,
                &session,
                target_url,
                BrowserActionPermission::ExecuteUrl,
                actor,
                tool,
            )
            .await?;
        let before_console_ids: HashSet<String> = self
            .audit
            .list_console(session_id)
            .into_iter()
            .map(|entry| entry.entry_id)
            .collect();
        let before_download_ids: HashSet<String> = self
            .storage
            .list_browser_downloads(session_id, 200)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|download| download.download_id)
            .collect();
        let mut response = self.sessions.act(session_id, request).await?;
        let engine_effects = response.effects.take();
        let origin = origin_of(&session.url);
        let facts = response.action.host_facts.clone();
        let input = serde_json::to_string(request)?;
        let audited = self
            .record_action(
                session_id,
                session.thread_id.clone(),
                actor,
                tool,
                origin,
                request.kind,
                &input,
                BrowserActionResult::Ok,
                facts.clone(),
                approval_id,
            )
            .await?;
        if actor != "human"
            && is_agent_cursor_action(request.kind)
            && let Some((x, y)) = self.resolve_agent_cursor_point(session_id, request).await
        {
            self.publish(ServerEvent::BrowserAgentCursor {
                session_id: session_id.to_owned(),
                x,
                y,
                action_kind: Some(request.kind),
                label: Some(agent_cursor_label(request)),
                timestamp_ms: audited.finished_at.unwrap_or_else(braid_core::now_ms),
            })
            .await;
        }
        response.action = audited;
        let mut effective_session = session.clone();
        let engine_url = engine_effects
            .as_ref()
            .map(|effects| effects.url.clone())
            .filter(|url| !url.is_empty());
        let engine_title = engine_effects
            .as_ref()
            .map(|effects| effects.title.clone())
            .filter(|title| !title.is_empty());
        let target_url = engine_url
            .clone()
            .or_else(|| facts.final_url.clone())
            .filter(|url| !url.is_empty() && *url != session.url);
        let target_title = engine_title.clone().filter(|title| *title != session.title);
        if target_url.is_some() || target_title.is_some() {
            let mut updated = session.clone();
            if let Some(url) = target_url {
                updated.url = url;
            }
            if let Some(title) = target_title {
                updated.title = title;
            }
            updated.updated_at = braid_core::now_ms();
            if let Ok(persisted) = self.storage.upsert_browser_session(&updated).await {
                self.publish(ServerEvent::BrowserSessionUpdated {
                    session: persisted.clone(),
                })
                .await;
                effective_session = persisted;
            } else {
                effective_session = updated;
            }
        } else if let Ok(Some(persisted)) = self.storage.get_browser_session(session_id).await {
            effective_session = persisted;
        }
        let mut settled = self
            .settle_action_effects(
                session_id,
                &effective_session,
                &before_console_ids,
                &before_download_ids,
            )
            .await;
        if let Some(engine) = &engine_effects {
            if !engine.url.is_empty() {
                settled.url = engine.url.clone();
            }
            if !engine.title.is_empty() {
                settled.title = engine.title.clone();
            }
            for error in &engine.console_errors {
                if !settled.console_errors.contains(error) {
                    settled.console_errors.push(error.clone());
                }
            }
            for download in &engine.new_downloads {
                if !settled.new_downloads.contains(download) {
                    settled.new_downloads.push(download.clone());
                }
            }
            settled.settled = engine.settled && !self.session_has_pending_prompt(session_id);
        }
        response.effects = Some(settled);
        Ok(response)
    }

    async fn settle_action_effects(
        &self,
        session_id: &str,
        session: &BrowserSession,
        before_console_ids: &HashSet<String>,
        before_download_ids: &HashSet<String>,
    ) -> BrowserActionEffects {
        // Let the engine event pump record console entries emitted right before the action
        // returned so they are attributed to this action window.
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        let console_errors: Vec<String> = self
            .audit
            .list_console(session_id)
            .into_iter()
            .filter(|entry| {
                entry.level == BrowserConsoleLevel::Error
                    && !before_console_ids.contains(&entry.entry_id)
            })
            .map(|entry| entry.text)
            .collect();
        let new_downloads: Vec<String> = self
            .storage
            .list_browser_downloads(session_id, 200)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|download| download.download_id)
            .filter(|download_id| !before_download_ids.contains(download_id))
            .collect();
        let network = self.audit.list_network(session_id);
        let http_status = network
            .iter()
            .rev()
            .find(|entry| {
                entry.status.is_some()
                    && (entry.url == session.url
                        || entry.resource_type.eq_ignore_ascii_case("document"))
            })
            .and_then(|entry| entry.status);
        let snapshot_text = self
            .last_snapshots
            .lock_or_recover()
            .get(session_id)
            .map(|snapshot| snapshot.text_excerpt.clone())
            .unwrap_or_default();
        let auth_notice = detect_auth_notice(
            &session.url,
            http_status,
            &format!("{} {}", session.title, snapshot_text),
        );
        let pending_prompt = self.session_has_pending_prompt(session_id);
        BrowserActionEffects {
            url: session.url.clone(),
            title: session.title.clone(),
            http_status,
            auth_notice,
            console_errors,
            new_downloads,
            settled: !session.loading && !pending_prompt,
        }
    }

    /// Execute one human pointer/keyboard input event coming from the workbench stream.
    ///
    /// Human input bypasses agent fencing and approval gates while still being audited and
    /// translated into the same engine action primitive, so the operator and agents drive the
    /// exact same tab and profile.
    pub async fn input_event(
        &self,
        session_id: &str,
        event: &BrowserInputEvent,
        actor: &str,
    ) -> BrowserResult<Option<BrowserActResponse>> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        let is_move = matches!(event, BrowserInputEvent::Move { .. });
        let request = match event {
            BrowserInputEvent::Click { x, y, button } => BrowserActRequest {
                kind: BrowserActionKind::Click,
                x: Some(*x),
                y: Some(*y),
                button: button.clone(),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::DblClick { x, y } => BrowserActRequest {
                kind: BrowserActionKind::DblClick,
                x: Some(*x),
                y: Some(*y),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::Move { x, y } => BrowserActRequest {
                kind: BrowserActionKind::Hover,
                x: Some(*x),
                y: Some(*y),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => BrowserActRequest {
                kind: BrowserActionKind::Scroll,
                x: Some(*x),
                y: Some(*y),
                delta_x: Some(*delta_x),
                delta_y: Some(*delta_y),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::Key { key, modifiers } => BrowserActRequest {
                kind: BrowserActionKind::Press,
                key: Some(key.clone()),
                modifiers: modifiers.clone(),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::Paste { text } => BrowserActRequest {
                kind: BrowserActionKind::Type,
                text: Some(text.clone()),
                ..BrowserActRequest::default()
            },
            BrowserInputEvent::Resize {
                width,
                height,
                dpr_x100,
            } => {
                let width = (*width).clamp(160, 4096);
                let height = (*height).clamp(160, 4096);
                self.sessions
                    .set_viewport(session_id, width, height, *dpr_x100, false)
                    .await?;
                return Ok(None);
            }
            BrowserInputEvent::Unknown => {
                return Err(BrowserError::InvalidRequest(
                    "unknown browser input event".to_owned(),
                ));
            }
        };
        let response = self.sessions.act(session_id, &request).await?;
        if is_move {
            return Ok(Some(response));
        }
        let origin = origin_of(&session.url);
        let kind = request.kind;
        let _ = self
            .record_action(
                session_id,
                session.thread_id.clone(),
                actor,
                "browser.input",
                origin,
                kind,
                &serde_json::to_string(event)?,
                BrowserActionResult::Ok,
                response.action.host_facts.clone(),
                None,
            )
            .await?;
        Ok(Some(response))
    }

    /// Start streaming viewport frames for one session.
    pub async fn start_screencast(
        &self,
        session_id: &str,
        config: &ScreencastConfig,
    ) -> BrowserResult<()> {
        self.sessions.get_session(session_id).await?;
        self.engine.start_screencast(session_id, config).await
    }

    /// Stop streaming viewport frames for one session.
    pub async fn stop_screencast(&self, session_id: &str) -> BrowserResult<()> {
        self.sessions.get_session(session_id).await?;
        self.engine.stop_screencast(session_id).await
    }

    /// Capture a screenshot artifact.
    pub async fn screenshot(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<BrowserScreenshotResponse> {
        self.screenshot_as(session_id, request, "browser").await
    }

    /// Capture a screenshot artifact attributed to an actor.
    pub async fn screenshot_as(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
        actor: &str,
    ) -> BrowserResult<BrowserScreenshotResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let approval_id = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                actor,
                "browser.screenshot",
            )
            .await?;
        let sensitive = self.policy.is_sensitive_host(&session.url);
        let (mut response, png_bytes) = if sensitive && actor != "human" {
            let (resp, bytes) =
                crate::engine::chromium::masked_screenshot_capture(1280, 800, request.full_page);
            (resp, Some(bytes))
        } else {
            self.sessions.screenshot_bytes(session_id, request).await?
        };
        if let Some(bytes) = png_bytes {
            response.blob_sha256 = self.storage.blob_store().put(&bytes).await?;
        }
        let facts = BrowserHostFacts {
            facts: if sensitive {
                vec!["captured a solid-color masked screenshot for a sensitive page".to_owned()]
            } else {
                vec!["captured a viewport screenshot".to_owned()]
            },
            final_url: Some(session.url.clone()),
            origin: Some(origin_of(&session.url)).filter(|origin| !origin.is_empty()),
            navigation_hops: Vec::new(),
            blocked_redirect_count: 0,
            uploads_cleared: false,
            masked: sensitive,
            download_path: None,
            screenshot_blob_sha256: Some(response.blob_sha256.clone()),
        };
        let audited = self
            .record_action(
                session_id,
                session.thread_id.clone(),
                actor,
                "browser.screenshot",
                origin_of(&session.url),
                BrowserActionKind::Screenshot,
                &request
                    .node_ref
                    .clone()
                    .unwrap_or_else(|| "viewport".to_owned()),
                BrowserActionResult::Ok,
                facts,
                approval_id,
            )
            .await?;
        response.action = Some(audited);
        Ok(response)
    }

    /// Local content-addressed path of one stored blob.
    pub fn blob_path(&self, sha256: &str) -> Option<String> {
        self.storage
            .blob_store()
            .path_for(sha256)
            .ok()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// Write a directly viewable copy of a stored blob with a proper extension (for screenshots).
    pub async fn viewable_blob_path(
        &self,
        sha256: &str,
        extension: &str,
    ) -> BrowserResult<Option<String>> {
        let store = self.storage.blob_store();
        if !sha256
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        let bytes = match store.get(sha256).await {
            Ok(bytes) => bytes,
            Err(_) => return Ok(None),
        };
        let clean_extension: String = extension
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .collect();
        let extension = if clean_extension.is_empty() {
            "bin".to_owned()
        } else {
            clean_extension.to_ascii_lowercase()
        };
        let dir = store.dir().join("screenshots");
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(format!("{sha256}.{extension}"));
        if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
            tokio::fs::write(&path, &bytes).await?;
        }
        Ok(Some(path.to_string_lossy().into_owned()))
    }

    /// Probe the deepest element under viewport coordinates `(x, y)` for grab highlighting.
    pub async fn grab_hover(
        &self,
        session_id: &str,
        request: &BrowserGrabHoverRequest,
    ) -> BrowserResult<BrowserGrabHoverResponse> {
        self.sessions.get_session(session_id).await?;
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab hover coordinates must be finite numbers".to_owned(),
            ));
        }
        self.engine.grab_hover(session_id, request).await
    }

    /// Grab structured context of the element at `(x, y)` and persist its optional PNG screenshot.
    pub async fn grab_element(
        &self,
        session_id: &str,
        request: &BrowserGrabRequest,
    ) -> BrowserResult<BrowserGrabResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        if self.policy.is_sensitive_host(&session.url) {
            return Err(BrowserError::PolicyDenied(
                "element grab is blocked on sensitive identity or payment pages".to_owned(),
            ));
        }
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab element coordinates must be finite numbers".to_owned(),
            ));
        }
        let _ = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                "human",
                "browser.grab",
            )
            .await?;
        let (payload, png_bytes) = self.engine.grab_element(session_id, request).await?;
        let mut payload = crate::engine::grab::clamp_and_redact_grab_payload(payload);
        if self.policy.is_sensitive_host(&payload.url) {
            return Err(BrowserError::PolicyDenied(
                "element grab is blocked on sensitive identity or payment pages".to_owned(),
            ));
        }
        if let Some(bytes) = png_bytes {
            let sha256 = self.storage.blob_store().put(&bytes).await?;
            payload.screenshot_blob_sha256 = Some(sha256);
        }
        Ok(BrowserGrabResponse { payload })
    }

    /// Recent redacted network and console logs of a session.
    pub fn network(&self, session_id: &str) -> BrowserNetworkResponse {
        BrowserNetworkResponse {
            entries: self.audit.list_network(session_id),
            console: self.audit.list_console(session_id),
        }
    }

    /// Recent redacted network and console logs after enforcing the read policy.
    pub async fn network_checked(
        &self,
        session_id: &str,
        actor: &str,
    ) -> BrowserResult<BrowserNetworkResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let _ = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                actor,
                "browser.network",
            )
            .await?;
        Ok(self.network(session_id))
    }

    /// Clear captured console entries for one session.
    pub async fn clear_console(&self, session_id: &str) -> BrowserResult<()> {
        self.sessions.get_session(session_id).await?;
        self.audit.clear_console(session_id);
        Ok(())
    }

    /// Wait until a snapshot matches a URL, node or text condition.
    pub async fn wait(
        &self,
        session_id: &str,
        request: &BrowserWaitRequest,
    ) -> BrowserResult<BrowserWaitResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let approval_id = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                "agent",
                "mcp.browser_wait",
            )
            .await?;
        let timeout_ms = request.timeout_ms.unwrap_or(5_000).min(MAX_WAIT_TIMEOUT_MS);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
        let needle = request.wait_for.trim();
        loop {
            let snapshot = self
                .snapshot_as(
                    session_id,
                    &SnapshotRequest {
                        include_diff: false,
                        include_screenshot: false,
                        max_nodes: Some(self.config.snapshot.max_interactive_nodes),
                    },
                    "agent",
                )
                .await?;
            let error_page = is_error_page_snapshot(&snapshot);
            let current = self
                .sessions
                .get_session(session_id)
                .await
                .unwrap_or_else(|_| session.clone());
            let loading = current.loading;
            let raw_match = request.wait_for.is_empty() || wait_matches(&snapshot, needle);
            let ready_match = raw_match && !loading && !error_page;
            let expired = tokio::time::Instant::now() >= deadline;
            if error_page || ready_match || expired {
                let matched = !error_page && raw_match && !loading;
                let mut fact_lines = vec![format!("wait matched={matched}")];
                if loading {
                    fact_lines.push("page is still loading".to_owned());
                }
                if error_page {
                    fact_lines.push(format!(
                        "wait aborted on error page: {} — {}",
                        snapshot.title, snapshot.text_excerpt
                    ));
                }
                let facts = BrowserHostFacts {
                    facts: fact_lines,
                    final_url: Some(snapshot.url.clone()),
                    origin: Some(origin_of(&snapshot.url)).filter(|origin| !origin.is_empty()),
                    navigation_hops: Vec::new(),
                    blocked_redirect_count: 0,
                    uploads_cleared: false,
                    masked: snapshot.url != session.url
                        && self.policy.is_sensitive_host(&snapshot.url)
                        || self.policy.is_sensitive_host(&session.url),
                    download_path: None,
                    screenshot_blob_sha256: None,
                };
                let action = self
                    .record_action(
                        session_id,
                        session.thread_id.clone(),
                        "agent",
                        "mcp.browser_wait",
                        origin_of(&snapshot.url),
                        BrowserActionKind::Wait,
                        needle,
                        if matched {
                            BrowserActionResult::Ok
                        } else {
                            BrowserActionResult::Failed
                        },
                        facts,
                        approval_id,
                    )
                    .await?;
                return Ok(BrowserWaitResponse {
                    matched,
                    action: Some(action),
                    snapshot: Some(snapshot),
                });
            }
            tokio::time::sleep(WAIT_POLL_INTERVAL).await;
        }
    }

    /// Acquire a control lease for an agent.
    ///
    /// While a human handoff is active or another owner holds control, the caller is queued with
    /// `queued = true` and receives no usable lease or fencing token.
    pub async fn acquire_control(
        &self,
        session_id: &str,
        owner_id: &str,
        read_only: bool,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<BrowserLeaseResponse> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        if let Some(active) = self.active_handoff_record(session_id).await?
            && matches!(
                active.handoff.status,
                BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing
            )
        {
            let position = self.leases.queue_only(session_id, owner_id, ttl_ms).await;
            return Ok(BrowserLeaseResponse {
                session_id: session_id.to_owned(),
                lease: None,
                queued: true,
                queue_position: Some(position),
            });
        }
        let acquired = self
            .leases
            .acquire(session_id, owner_id, read_only, ttl_ms)
            .await?;
        Ok(BrowserLeaseResponse {
            session_id: session_id.to_owned(),
            lease: if acquired.queued {
                None
            } else {
                Some(acquired.lease)
            },
            queued: acquired.queued,
            queue_position: acquired.queue_position,
        })
    }

    /// Take over control as a human operator, moving a waiting handoff to human processing.
    pub async fn takeover(
        &self,
        session_id: &str,
        request: &BrowserTakeoverRequest,
    ) -> BrowserResult<BrowserLeaseResponse> {
        let _guard = self.handoff_lock.lock().await;
        self.sessions.get_session(session_id).await?;
        let owner_id = request.actor_id.as_deref().unwrap_or("human");
        let lease = self
            .leases
            .take_over_human(session_id, owner_id, None)
            .await?;
        let mut active_handoff = None;
        if let Some(record) = self.active_handoff_record(session_id).await? {
            let updated = if record.handoff.status == BrowserHandoffStatus::Waiting {
                self.storage
                    .mark_browser_handoff_human_processing(
                        &record.handoff.handoff_id,
                        braid_core::now_ms(),
                    )
                    .await?
            } else {
                record.handoff
            };
            if let Some(session) = self.storage.get_browser_session(session_id).await? {
                self.publish_session_with_handoff(session, Some(updated.clone()))
                    .await?;
            }
            active_handoff = Some(updated);
        }
        if active_handoff.is_none() {
            self.refresh_session_after_control(session_id).await;
        }
        crate::subagent::BrowserSubagentManager::on_human_takeover(self, session_id).await?;
        Ok(BrowserLeaseResponse {
            session_id: session_id.to_owned(),
            lease: Some(lease),
            queued: false,
            queue_position: None,
        })
    }

    /// Start an isolated browser subagent bound to its own tab and exclusive lease.
    pub async fn start_subagent(
        &self,
        request: &StartBrowserSubagentRequest,
        actor: &str,
    ) -> BrowserResult<BrowserSubagentRun> {
        crate::subagent::BrowserSubagentManager::start_subagent(self, request, actor, false).await
    }

    /// Start an isolated browser subagent on behalf of an agent, signalling that the agent opened
    /// its session.
    pub async fn start_agent_subagent(
        &self,
        request: &StartBrowserSubagentRequest,
        actor: &str,
    ) -> BrowserResult<BrowserSubagentRun> {
        crate::subagent::BrowserSubagentManager::start_subagent(self, request, actor, true).await
    }

    /// Send a follow-up message to an idle or waiting browser subagent on its same tab.
    pub async fn message_subagent(
        &self,
        run_id: &str,
        request: &BrowserSubagentMessageRequest,
        actor: &str,
    ) -> BrowserResult<BrowserSubagentRun> {
        crate::subagent::BrowserSubagentManager::send_message(self, run_id, request, actor).await
    }

    /// Stop one browser subagent and revoke its exclusive lease.
    pub async fn stop_subagent(&self, run_id: &str) -> BrowserResult<BrowserSubagentRun> {
        crate::subagent::BrowserSubagentManager::stop_subagent(self, run_id).await
    }

    /// One browser subagent run together with its recorded steps.
    pub async fn get_subagent(&self, run_id: &str) -> BrowserResult<BrowserSubagentDetailResponse> {
        crate::subagent::BrowserSubagentManager::get_subagent_detail(self, run_id).await
    }

    /// List browser subagent runs, optionally filtered by project, session or thread.
    pub async fn list_subagents(
        &self,
        project_id: Option<&str>,
        session_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> BrowserResult<BrowserSubagentRunsResponse> {
        crate::subagent::BrowserSubagentManager::list_subagents(
            self, project_id, session_id, thread_id,
        )
        .await
    }

    /// Release human/agent control, completing an active human handoff first.
    pub async fn release_control(
        &self,
        session_id: &str,
        request: &BrowserReleaseControlRequest,
    ) -> BrowserResult<BrowserLeaseResponse> {
        self.sessions.get_session(session_id).await?;
        if self.active_handoff_record(session_id).await?.is_some() {
            let completed = self
                .complete_handoff(
                    session_id,
                    &BrowserHandoffCompleteRequest {
                        by: request.actor_id.clone(),
                    },
                )
                .await?;
            return Ok(BrowserLeaseResponse {
                session_id: session_id.to_owned(),
                lease: completed.lease,
                queued: false,
                queue_position: None,
            });
        }
        let lease = self
            .leases
            .release(session_id, request.actor_id.as_deref(), None)
            .await?;
        self.refresh_session_after_control(session_id).await;
        Ok(BrowserLeaseResponse {
            session_id: session_id.to_owned(),
            lease,
            queued: false,
            queue_position: None,
        })
    }

    /// Renew an agent lease from its current fencing token.
    pub async fn renew_control(
        &self,
        session_id: &str,
        fencing_token: u64,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<BrowserLeaseResponse> {
        self.sessions.get_session(session_id).await?;
        let lease = self.leases.renew(session_id, fencing_token, ttl_ms).await?;
        Ok(BrowserLeaseResponse {
            session_id: session_id.to_owned(),
            lease: Some(lease),
            queued: false,
            queue_position: None,
        })
    }

    /// Wait up to a bounded timeout for control, returning an active lease once available.
    ///
    /// When a human holds control or a handoff is active, the call polls and then returns the
    /// queued state with no usable lease instead of a placeholder token.
    pub async fn wait_for_control(
        &self,
        session_id: &str,
        owner_id: &str,
        timeout_ms: Option<u64>,
        ttl_ms: Option<u64>,
    ) -> BrowserResult<BrowserLeaseResponse> {
        self.sessions.get_session(session_id).await?;
        let timeout = timeout_ms.unwrap_or(30_000).clamp(1, 120_000);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout);
        loop {
            let response = self
                .acquire_control(session_id, owner_id, false, ttl_ms)
                .await?;
            if !response.queued
                && response
                    .lease
                    .as_ref()
                    .is_some_and(|lease| lease.status == LeaseStatus::Active)
            {
                return Ok(response);
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(response);
            }
            let remaining = deadline - now;
            tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
        }
    }

    async fn refresh_session_after_control(&self, session_id: &str) {
        if let Ok(Some(active)) = self.active_handoff_record(session_id).await
            && matches!(
                active.handoff.status,
                BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing
            )
        {
            return;
        }
        if let Ok(Some(mut session)) = self.storage.get_browser_session(session_id).await
            && session.status == BrowserSessionStatus::WaitingHuman
        {
            session.status = BrowserSessionStatus::Active;
            session.updated_at = braid_core::now_ms();
            if let Ok(persisted) = self.storage.upsert_browser_session(&session).await {
                let _ = self.publish_session_with_handoff(persisted, None).await;
            }
        }
    }

    /// Current lease of a session, expiring a stale lease first.
    pub async fn lease_status(&self, session_id: &str) -> BrowserResult<BrowserLeaseResponse> {
        self.sessions.get_session(session_id).await?;
        let _ = self.leases.expire_if_due(session_id).await;
        let lease = self.leases.get_lease(session_id).await?;
        Ok(BrowserLeaseResponse {
            session_id: session_id.to_owned(),
            lease,
            queued: false,
            queue_position: None,
        })
    }

    /// Raise the managed browser window, optionally docked beside the workbench.
    pub async fn open_native_window(
        &self,
        session_id: &str,
        bounds: Option<NativeWindowBounds>,
    ) -> BrowserResult<()> {
        let session = self.sessions.get_session(session_id).await?;
        let capabilities = self.capabilities();
        if !capabilities.supports_native_browser_window {
            return Err(BrowserError::Unsupported(
                "this host has no native browser window".to_owned(),
            ));
        }
        self.engine
            .open_native_window_with_bounds(session_id, bounds)
            .await?;
        if let Ok(mut space) = self.spaces.get_space(&session.space_id).await
            && (space.display_mode != BrowserDisplayMode::Headful
                || space.status != BrowserSpaceStatus::Active)
        {
            space.display_mode = BrowserDisplayMode::Headful;
            space.status = BrowserSpaceStatus::Active;
            space.updated_at = braid_core::now_ms();
            if let Ok(space) = self.storage.upsert_browser_space(&space).await {
                self.publish(ServerEvent::BrowserSpaceUpdated { space })
                    .await;
            }
        }
        Ok(())
    }

    /// Pending browser approvals.
    pub async fn approvals(&self) -> BrowserResult<BrowserApprovalsResponse> {
        Ok(BrowserApprovalsResponse {
            approvals: self
                .storage
                .list_browser_approvals(None, Some(BrowserApprovalStatus::Pending))
                .await?,
        })
    }

    /// List browser approvals, optionally filtered by session and status.
    pub async fn list_approvals(
        &self,
        session_id: Option<&str>,
        status: Option<BrowserApprovalStatus>,
    ) -> BrowserResult<BrowserApprovalsResponse> {
        Ok(BrowserApprovalsResponse {
            approvals: self
                .storage
                .list_browser_approvals(session_id, status)
                .await?,
        })
    }

    /// Look up one browser approval by identifier.
    pub async fn get_approval(&self, approval_id: &str) -> BrowserResult<BrowserApproval> {
        self.storage
            .get_browser_approval(approval_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser approval `{approval_id}`")))
    }

    /// Resolve one pending browser approval and wake any waiting action.
    pub async fn respond_approval(
        &self,
        approval_id: &str,
        request: &BrowserApprovalRespondRequest,
    ) -> BrowserResult<BrowserApprovalResponse> {
        let status = if request.approved {
            BrowserApprovalStatus::Approved
        } else {
            BrowserApprovalStatus::Denied
        };
        let approval = self
            .storage
            .resolve_browser_approval(
                approval_id,
                status,
                request.decided_by.as_deref(),
                braid_core::now_ms(),
            )
            .await?;
        if request.approved && request.decided_by.as_deref() == Some("human:session") {
            self.allow_for_session(
                &approval.session_id,
                &approval.target_origin,
                approval.action_kind,
            );
        }
        self.approvals.resolve(approval_id, status);
        self.publish(ServerEvent::BrowserApprovalResolved {
            approval: approval.clone(),
        })
        .await;
        self.refresh_session_after_control(&approval.session_id)
            .await;
        Ok(BrowserApprovalResponse { approval })
    }

    async fn handoff_agent_owner(
        &self,
        session_id: &str,
        requested_by: Option<&str>,
    ) -> BrowserResult<String> {
        let now = braid_core::now_ms();
        if let Some(lease) = self.storage.get_browser_lease(session_id).await?
            && lease.status == LeaseStatus::Active
            && lease.expires_at > now
            && lease.owner_kind == LeaseOwnerKind::Agent
        {
            return Ok(lease.owner_id);
        }
        Ok(requested_by
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("agent")
            .to_owned())
    }

    /// Create a human handoff and block until the human completes, cancels or the deadline expires.
    ///
    /// Handoffs never create a [`BrowserApproval`] row; action permissions keep using the
    /// approval flow independently.
    #[allow(clippy::too_many_arguments)]
    pub async fn request_human_handoff(
        &self,
        session_id: &str,
        reason: &str,
        thread_id: Option<String>,
        turn_id: Option<String>,
        next_step: Option<String>,
        timeout_ms: Option<u64>,
        requested_by: Option<&str>,
    ) -> BrowserResult<BrowserHandoffResponse> {
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        let (handoff, waiter) = {
            let _guard = self.handoff_lock.lock().await;
            if let Some(active) = self.active_handoff_record(session_id).await? {
                return Err(BrowserError::InvalidRequest(format!(
                    "session already has an active human handoff `{}`",
                    active.handoff.handoff_id
                )));
            }
            let agent_owner = self.handoff_agent_owner(session_id, requested_by).await?;
            let now = braid_core::now_ms();
            let timeout = self.effective_handoff_timeout_ms(timeout_ms);
            let requester = requested_by
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("agent")
                .to_owned();
            let handoff = BrowserHandoff {
                handoff_id: Uuid::now_v7().to_string(),
                session_id: session_id.to_owned(),
                thread_id: thread_id.or(session.thread_id.clone()),
                turn_id,
                reason: reason.to_owned(),
                next_step,
                status: BrowserHandoffStatus::Waiting,
                requested_by: requester,
                created_at: now,
                updated_at: now,
                expires_at: now.saturating_add(timeout),
                completed_at: None,
                completed_by: None,
            };
            let receiver = self.handoffs.register(&handoff.handoff_id);
            let transition = match self
                .storage
                .create_browser_handoff(&handoff, &agent_owner)
                .await
            {
                Ok(transition) => transition,
                Err(error) => {
                    self.handoffs.cancel(&handoff.handoff_id);
                    return Err(error.into());
                }
            };
            let _ = self
                .publish_session_with_handoff(transition.session, Some(handoff.clone()))
                .await?;
            (handoff, receiver)
        };

        let mut handoff = handoff;
        let mut waiter = Some(waiter);
        loop {
            let current = self
                .storage
                .get_browser_handoff(&handoff.handoff_id)
                .await?
                .ok_or_else(|| {
                    BrowserError::NotFound(format!("browser handoff `{}`", handoff.handoff_id))
                })?;
            handoff = current;
            if handoff_is_terminal(handoff.status) {
                break;
            }
            let now = braid_core::now_ms();
            if now >= handoff.expires_at {
                {
                    let _guard = self.handoff_lock.lock().await;
                    match self
                        .finish_handoff_terminal_locked(
                            &handoff.handoff_id,
                            BrowserHandoffStatus::Expired,
                            Some("host"),
                            now,
                        )
                        .await
                    {
                        Ok(response) => {
                            if let Some(updated) = response.handoff {
                                handoff = updated;
                            }
                        }
                        Err(BrowserError::Storage(_)) => {
                            if let Some(updated) = self
                                .storage
                                .get_browser_handoff(&handoff.handoff_id)
                                .await?
                            {
                                handoff = updated;
                            }
                        }
                        Err(error) => return Err(error),
                    }
                }
                if handoff_is_terminal(handoff.status) {
                    break;
                }
                continue;
            }
            let remaining = u64::try_from(handoff.expires_at - now).unwrap_or(0).max(1);
            let sleep_ms = remaining.min(WAIT_POLL_INTERVAL.as_millis() as u64);
            if let Some(receiver) = waiter.as_mut() {
                tokio::select! {
                    _ = receiver => {
                        waiter = None;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(sleep_ms)) => {}
                }
            } else {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
        }
        let session = self.session_with_handoff(session_id).await?;
        let lease = self.leases.get_lease(session_id).await?;
        Ok(BrowserHandoffResponse {
            session,
            handoff: Some(handoff),
            lease,
        })
    }

    /// Complete the active handoff, returning control to the stored agent atomically.
    ///
    /// Repeating this call after completion is idempotent and never rotates the fencing token or
    /// creates another lease.
    pub async fn complete_handoff(
        &self,
        session_id: &str,
        request: &BrowserHandoffCompleteRequest,
    ) -> BrowserResult<BrowserHandoffResponse> {
        let _guard = self.handoff_lock.lock().await;
        let Some(record) = self
            .storage
            .get_latest_browser_handoff_record(session_id)
            .await?
        else {
            return Err(BrowserError::NotFound(format!(
                "browser handoff for session `{session_id}`"
            )));
        };
        match record.handoff.status {
            BrowserHandoffStatus::Completed => {
                let session = self.session_with_handoff(session_id).await?;
                let lease = self.leases.get_lease(session_id).await?;
                return Ok(BrowserHandoffResponse {
                    session,
                    handoff: Some(record.handoff),
                    lease,
                });
            }
            BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing => {
                let now = braid_core::now_ms();
                if record.handoff.expires_at <= now {
                    self.finish_handoff_terminal_locked(
                        &record.handoff.handoff_id,
                        BrowserHandoffStatus::Expired,
                        Some("host"),
                        now,
                    )
                    .await?;
                    return Err(BrowserError::InvalidRequest(format!(
                        "browser handoff `{}` expired and cannot be completed; request a new handoff if the human still needs to act",
                        record.handoff.handoff_id
                    )));
                }
            }
            BrowserHandoffStatus::Cancelled
            | BrowserHandoffStatus::Expired
            | BrowserHandoffStatus::Unknown => {
                return Err(BrowserError::InvalidRequest(format!(
                    "browser handoff `{}` is {} and cannot be completed",
                    record.handoff.handoff_id,
                    record.handoff.status.as_str()
                )));
            }
        }
        let session = self.sessions.get_session(session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        let completed_by = request
            .by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("human");
        let completion = self
            .leases
            .complete_handoff(
                session_id,
                &record.handoff.handoff_id,
                Some(completed_by),
                None,
            )
            .await?;
        let session = self
            .publish_session_with_handoff(completion.session, Some(completion.handoff.clone()))
            .await?;
        let _ = self.handoffs.resolve(
            &completion.handoff.handoff_id,
            BrowserHandoffStatus::Completed,
        );
        Ok(BrowserHandoffResponse {
            session,
            handoff: Some(completion.handoff),
            lease: Some(completion.lease),
        })
    }

    /// Cancel the active handoff without granting an agent lease.
    pub async fn cancel_handoff(
        &self,
        session_id: &str,
        request: &BrowserHandoffCancelRequest,
    ) -> BrowserResult<BrowserHandoffResponse> {
        let _guard = self.handoff_lock.lock().await;
        let handoff_id = match self.active_handoff_record(session_id).await? {
            Some(record) => record.handoff.handoff_id,
            None => match self
                .storage
                .get_latest_browser_handoff_record(session_id)
                .await?
            {
                Some(record) if record.handoff.status == BrowserHandoffStatus::Cancelled => {
                    let session = self.session_with_handoff(session_id).await?;
                    let lease = self.leases.get_lease(session_id).await?;
                    return Ok(BrowserHandoffResponse {
                        session,
                        handoff: Some(record.handoff),
                        lease,
                    });
                }
                Some(record) => {
                    return Err(BrowserError::InvalidRequest(format!(
                        "browser handoff `{}` is {} and cannot be cancelled",
                        record.handoff.handoff_id,
                        record.handoff.status.as_str()
                    )));
                }
                None => {
                    return Err(BrowserError::NotFound(format!(
                        "browser handoff for session `{session_id}`"
                    )));
                }
            },
        };
        let by = request
            .by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("human");
        self.finish_handoff_terminal_locked(
            &handoff_id,
            BrowserHandoffStatus::Cancelled,
            Some(by),
            braid_core::now_ms(),
        )
        .await
    }

    /// Extend the deadline of the active handoff without changing its status.
    pub async fn extend_handoff(
        &self,
        session_id: &str,
        request: &BrowserHandoffExtendRequest,
    ) -> BrowserResult<BrowserHandoffResponse> {
        let _guard = self.handoff_lock.lock().await;
        let Some(active) = self.active_handoff_record(session_id).await? else {
            return match self
                .storage
                .get_latest_browser_handoff_record(session_id)
                .await?
            {
                Some(record) => Err(BrowserError::InvalidRequest(format!(
                    "browser handoff `{}` is {} and cannot be extended",
                    record.handoff.handoff_id,
                    record.handoff.status.as_str()
                ))),
                None => Err(BrowserError::NotFound(format!(
                    "browser handoff for session `{session_id}`"
                ))),
            };
        };
        let now = braid_core::now_ms();
        if active.handoff.expires_at <= now {
            self.finish_handoff_terminal_locked(
                &active.handoff.handoff_id,
                BrowserHandoffStatus::Expired,
                Some("host"),
                now,
            )
            .await?;
            return Err(BrowserError::InvalidRequest(format!(
                "browser handoff `{}` expired and cannot be extended; request a new handoff if the human still needs to act",
                active.handoff.handoff_id
            )));
        }
        let max_timeout = self.config.handoff.max_timeout_ms.max(1);
        let extend_ms = request
            .extend_ms
            .unwrap_or(self.config.handoff.default_timeout_ms)
            .clamp(1, max_timeout);
        let base = active.handoff.expires_at.max(now);
        let max_deadline = now.saturating_add(i64::try_from(max_timeout).unwrap_or(i64::MAX));
        let expires_at = base
            .saturating_add(i64::try_from(extend_ms).unwrap_or(i64::MAX))
            .min(max_deadline);
        let updated = self
            .storage
            .extend_browser_handoff(&active.handoff.handoff_id, expires_at, now)
            .await?;
        let session_row = self
            .storage
            .get_browser_session(session_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
        let session = self
            .publish_session_with_handoff(session_row, Some(updated.clone()))
            .await?;
        let lease = self.leases.get_lease(session_id).await?;
        Ok(BrowserHandoffResponse {
            session,
            handoff: Some(updated),
            lease,
        })
    }

    /// Latest handoff snapshot of one session, expiring an overdue active handoff first.
    pub async fn current_handoff(&self, session_id: &str) -> BrowserResult<BrowserHandoffResponse> {
        let handoff = self.storage.get_latest_browser_handoff(session_id).await?;
        if let Some(handoff) = &handoff
            && matches!(
                handoff.status,
                BrowserHandoffStatus::Waiting | BrowserHandoffStatus::HumanProcessing
            )
            && handoff.expires_at <= braid_core::now_ms()
        {
            let now = braid_core::now_ms();
            let _guard = self.handoff_lock.lock().await;
            if let Ok(response) = self
                .finish_handoff_terminal_locked(
                    &handoff.handoff_id,
                    BrowserHandoffStatus::Expired,
                    Some("host"),
                    now,
                )
                .await
            {
                return Ok(response);
            }
        }
        let session = self.session_with_handoff(session_id).await?;
        let handoff = self.storage.get_latest_browser_handoff(session_id).await?;
        let lease = self.leases.get_lease(session_id).await?;
        Ok(BrowserHandoffResponse {
            session,
            handoff,
            lease,
        })
    }

    async fn finish_handoff_terminal_locked(
        &self,
        handoff_id: &str,
        status: BrowserHandoffStatus,
        decided_by: Option<&str>,
        now: i64,
    ) -> BrowserResult<BrowserHandoffResponse> {
        let transition = self
            .storage
            .finish_browser_handoff_without_agent_lease(handoff_id, status, decided_by, now)
            .await?;
        let _ = self
            .leases
            .release_active_without_promote(&transition.session.session_id)
            .await;
        let session = self
            .publish_session_with_handoff(transition.session, Some(transition.handoff.clone()))
            .await?;
        let _ = self.handoffs.resolve(handoff_id, status);
        let lease = self.leases.get_lease(&session.session_id).await?;
        Ok(BrowserHandoffResponse {
            session,
            handoff: Some(transition.handoff),
            lease,
        })
    }

    async fn await_approval(
        &self,
        session_id: String,
        thread_id: Option<String>,
        turn_id: Option<String>,
        action_kind: BrowserApprovalActionKind,
        target_origin: String,
        payload_summary: Value,
    ) -> BrowserResult<BrowserApproval> {
        let approval_id = Uuid::now_v7().to_string();
        let now = braid_core::now_ms();
        let approval = BrowserApproval {
            approval_id: approval_id.clone(),
            session_id,
            thread_id,
            turn_id,
            action_kind,
            target_origin,
            payload_summary,
            status: BrowserApprovalStatus::Pending,
            decided_by: None,
            created_at: now,
            decided_at: None,
        };
        let receiver = self.approvals.register(&approval_id);
        self.storage.insert_browser_approval(&approval).await?;
        self.publish(ServerEvent::BrowserApprovalRequested {
            approval: approval.clone(),
        })
        .await;
        let received = tokio::time::timeout(APPROVAL_TIMEOUT, receiver).await;
        match received {
            Ok(Ok(status)) => {
                let resolved = self
                    .storage
                    .get_browser_approval(&approval_id)
                    .await?
                    .unwrap_or(BrowserApproval { status, ..approval });
                Ok(resolved)
            }
            _ => {
                self.approvals.cancel(&approval_id);
                let resolved = self
                    .storage
                    .resolve_browser_approval(
                        &approval_id,
                        BrowserApprovalStatus::Expired,
                        Some("host"),
                        braid_core::now_ms(),
                    )
                    .await?;
                self.publish(ServerEvent::BrowserApprovalResolved {
                    approval: resolved.clone(),
                })
                .await;
                Ok(resolved)
            }
        }
    }

    /// Walk every redirect hop before the browser navigates so cross-origin 3xx chains and
    /// executable attachment downloads are refused by policy instead of being followed.
    async fn preflight_redirect_and_download(
        &self,
        space: &BrowserSpace,
        url: &str,
    ) -> BrowserResult<()> {
        let Ok(mut current) = url::Url::parse(url) else {
            return Ok(());
        };
        if !matches!(current.scheme(), "http" | "https") {
            return Ok(());
        }
        let builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(1500));
        let builder = match &self.proxy {
            Some(proxy) => proxy.configure_reqwest(builder),
            None => builder.no_proxy(),
        };
        let Ok(client) = builder.build() else {
            return Ok(());
        };
        const MAX_REDIRECT_HOPS: usize = 10;
        let mut visited: HashSet<String> = HashSet::new();
        for _ in 0..=MAX_REDIRECT_HOPS {
            if !visited.insert(current.to_string()) {
                return Err(BrowserError::PolicyDenied(
                    "redirect loop detected by the host policy".to_owned(),
                ));
            }
            let response = match client.head(current.as_str()).send().await {
                Ok(response) if matches!(response.status().as_u16(), 405 | 501) => {
                    match client.get(current.as_str()).send().await {
                        Ok(response) => response,
                        Err(_) => return Ok(()),
                    }
                }
                Ok(response) => response,
                Err(_) => return Ok(()),
            };
            let status = response.status();
            if status.is_redirection() {
                let Some(location) = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                else {
                    return Ok(());
                };
                let Ok(target) = current.join(location) else {
                    return Err(BrowserError::PolicyDenied(
                        "invalid redirect target URL".to_owned(),
                    ));
                };
                let evaluation = self.policy.evaluate_redirect_hop(
                    &space.policy,
                    current.as_str(),
                    target.as_str(),
                    status.as_u16(),
                    BrowserActionPermission::ExecuteUrl,
                );
                if !evaluation.is_allowed() {
                    let requires_approval = evaluation.is_ask();
                    let reason = evaluation.reason.unwrap_or_else(|| {
                        if requires_approval {
                            "redirect target requires approval and is blocked by the host policy"
                                .to_owned()
                        } else {
                            "redirect target blocked by host policy".to_owned()
                        }
                    });
                    return Err(BrowserError::PolicyDenied(reason));
                }
                if visited.len() > MAX_REDIRECT_HOPS {
                    return Err(BrowserError::PolicyDenied(
                        "too many redirects for the host policy".to_owned(),
                    ));
                }
                current = target;
                continue;
            }
            let disposition = response
                .headers()
                .get("content-disposition")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            if !disposition.to_ascii_lowercase().contains("attachment") {
                return Ok(());
            }
            let mime = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default();
            let header_name = disposition
                .split("filename=")
                .nth(1)
                .map(|value| {
                    value
                        .trim()
                        .trim_matches('"')
                        .split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_owned()
                })
                .unwrap_or_default();
            let filename = if header_name.is_empty() {
                current
                    .path_segments()
                    .and_then(|mut segments| segments.next_back())
                    .unwrap_or_default()
                    .to_owned()
            } else {
                header_name
            };
            let evaluation =
                self.policy
                    .evaluate_download(&space.policy, current.as_str(), &filename, mime);
            if evaluation.decision == PolicyDecision::Deny {
                return Err(BrowserError::PolicyDenied(
                    evaluation
                        .reason
                        .unwrap_or_else(|| "download denied by host policy".to_owned()),
                ));
            }
            return Ok(());
        }
        Err(BrowserError::PolicyDenied(
            "too many redirects for the host policy".to_owned(),
        ))
    }

    async fn enforce_url_policy(
        &self,
        space: &BrowserSpace,
        session: &BrowserSession,
        url: &str,
        permission: BrowserActionPermission,
        actor: &str,
        tool: &str,
    ) -> BrowserResult<Option<String>> {
        if is_blank_url(url) {
            return Ok(None);
        }
        let evaluation = self.policy.evaluate_url(&space.policy, url, permission);
        match evaluation.decision {
            PolicyDecision::Deny => Err(BrowserError::PolicyDenied(
                evaluation
                    .reason
                    .unwrap_or_else(|| "denied by the browser space policy".to_owned()),
            )),
            PolicyDecision::Ask => {
                let action_kind = evaluation
                    .approval_kind
                    .unwrap_or(BrowserApprovalActionKind::RequestHuman);
                let target_origin = origin_of(url);
                if !self.policy.is_sensitive_host(url)
                    && self.is_session_allowed(&session.session_id, &target_origin, action_kind)
                {
                    return Ok(None);
                }
                let approval = self
                    .await_approval(
                        session.session_id.clone(),
                        session.thread_id.clone(),
                        None,
                        action_kind,
                        target_origin,
                        json!({
                            "actor": actor,
                            "tool": tool,
                            "url": url,
                            "reason": evaluation.reason,
                        }),
                    )
                    .await?;
                if approval.status == BrowserApprovalStatus::Approved {
                    Ok(Some(approval.approval_id))
                } else {
                    Err(BrowserError::ApprovalRequired(format!(
                        "browser approval `{}` was not granted",
                        approval.approval_id
                    )))
                }
            }
            _ => Ok(None),
        }
    }

    fn require_url_not_denied(
        &self,
        space: &BrowserSpace,
        url: &str,
        permission: BrowserActionPermission,
    ) -> BrowserResult<()> {
        if is_blank_url(url) {
            return Ok(());
        }
        let evaluation = self.policy.evaluate_url(&space.policy, url, permission);
        if evaluation.decision == PolicyDecision::Deny {
            return Err(BrowserError::PolicyDenied(
                evaluation
                    .reason
                    .unwrap_or_else(|| "denied by the browser space policy".to_owned()),
            ));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_action(
        &self,
        session_id: &str,
        turn_id: Option<String>,
        actor: &str,
        tool: &str,
        origin: String,
        action_kind: BrowserActionKind,
        input: &str,
        result_status: BrowserActionResult,
        host_facts: BrowserHostFacts,
        approval_id: Option<String>,
    ) -> BrowserResult<BrowserAction> {
        let now = braid_core::now_ms();
        let digest = hex::encode(Sha256::digest(input.as_bytes()));
        let action = BrowserAction {
            action_id: Uuid::now_v7().to_string(),
            session_id: session_id.to_owned(),
            turn_id,
            actor: actor.to_owned(),
            tool: tool.to_owned(),
            origin,
            action_kind,
            input_digest: format!("sha256:{digest}"),
            result_status,
            host_facts,
            approval_id,
            trace_id: Uuid::now_v7().to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        self.audit.record_action(&action).await?;
        Ok(action)
    }

    /// Stage one upload file in the session sandbox.
    pub async fn stage_upload(
        &self,
        session_id: &str,
        request: &BrowserUploadStageRequest,
    ) -> BrowserResult<BrowserUploadsResponse> {
        self.sessions.get_session(session_id).await?;
        let file = self.sandbox.stage_upload(session_id, request).await?;
        Ok(BrowserUploadsResponse { files: vec![file] })
    }

    /// List staged uploads of a session.
    pub fn list_uploads(&self, session_id: &str) -> BrowserResult<BrowserUploadsResponse> {
        Ok(BrowserUploadsResponse {
            files: self.sandbox.list_staged_uploads(session_id)?,
        })
    }

    /// Submit staged upload files to the page file input after approval.
    pub async fn submit_upload(
        &self,
        session_id: &str,
        request: &BrowserUploadSubmitRequest,
    ) -> BrowserResult<BrowserUploadSubmitResponse> {
        self.leases
            .verify_fencing(session_id, request.fencing_token, braid_core::now_ms())
            .await?;
        let session = self.sessions.get_session(session_id).await?;
        self.ensure_no_active_handoff(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        self.require_url_not_denied(&space, &session.url, BrowserActionPermission::UploadFile)?;
        let selected = self
            .sandbox
            .resolve_staged_uploads(session_id, &request.staged_file_ids)?;
        let paths: Vec<String> = selected
            .iter()
            .map(|file| file.sandbox_path.clone())
            .collect();
        let act_request = BrowserActRequest {
            fencing_token: request.fencing_token,
            snapshot_id: session.last_snapshot_id.clone().unwrap_or_default(),
            node_ref: String::new(),
            kind: BrowserActionKind::Upload,
            text: Some(serde_json::to_string(&paths)?),
            ..BrowserActRequest::default()
        };
        let response = self.sessions.act(session_id, &act_request).await?;
        let audited = self
            .record_action(
                session_id,
                session.thread_id.clone(),
                "agent",
                "mcp.browser_upload",
                origin_of(&session.url),
                BrowserActionKind::Upload,
                &serde_json::to_string(&paths)?,
                BrowserActionResult::Ok,
                response.action.host_facts.clone(),
                None,
            )
            .await?;
        Ok(BrowserUploadSubmitResponse {
            action: audited,
            approval_id: None,
        })
    }

    /// List downloads of a session.
    pub async fn list_downloads(
        &self,
        session_id: &str,
        limit: i64,
    ) -> BrowserResult<BrowserDownloadsResponse> {
        let session = self.sessions.get_session(session_id).await?;
        let space = self.spaces.get_space(&session.space_id).await?;
        let _ = self
            .enforce_url_policy(
                &space,
                &session,
                &session.url,
                BrowserActionPermission::ReadUrl,
                "browser",
                "browser.download_list",
            )
            .await?;
        let downloads = self
            .storage
            .list_browser_downloads(session_id, limit.clamp(1, 200))
            .await?
            .into_iter()
            .map(|download| apply_download_meta(download, &self.download_meta))
            .collect();
        Ok(BrowserDownloadsResponse { downloads })
    }

    /// Look up one download.
    pub async fn get_download(&self, download_id: &str) -> BrowserResult<BrowserDownloadResponse> {
        let download: BrowserDownload = self
            .storage
            .get_browser_download(download_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser download `{download_id}`")))?;
        if let Ok(session) = self.sessions.get_session(&download.session_id).await
            && let Ok(space) = self.spaces.get_space(&session.space_id).await
        {
            let _ = self
                .enforce_url_policy(
                    &space,
                    &session,
                    &session.url,
                    BrowserActionPermission::ReadUrl,
                    "browser",
                    "browser.download",
                )
                .await?;
        }
        Ok(BrowserDownloadResponse {
            download: apply_download_meta(download, &self.download_meta),
        })
    }

    /// Cancel an active download owned by `session_id`, persist its cancelled status and broadcast
    /// `BrowserDownloadUpdated`.
    pub async fn cancel_download(
        &self,
        session_id: &str,
        download_id: &str,
    ) -> BrowserResult<BrowserDownloadResponse> {
        self.sessions.get_session(session_id).await?;
        let mut download = self
            .storage
            .get_browser_download(download_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser download `{download_id}`")))?;
        if download.session_id != session_id {
            return Err(BrowserError::NotFound(format!(
                "browser download `{download_id}` in session `{session_id}`"
            )));
        }
        let guid = self
            .download_meta
            .lock_or_recover()
            .get(download_id)
            .and_then(|meta| meta.guid.clone())
            .unwrap_or_else(|| download_id.to_owned());
        if !matches!(
            download.status,
            BrowserDownloadStatus::Completed
                | BrowserDownloadStatus::Denied
                | BrowserDownloadStatus::Failed
                | BrowserDownloadStatus::Cancelled
        ) {
            self.engine.cancel_download(session_id, &guid).await?;
        }
        download.status = BrowserDownloadStatus::Cancelled;
        download.updated_at = braid_core::now_ms();
        let persisted = self.storage.update_browser_download(&download).await?;
        let updated = apply_download_meta(persisted, &self.download_meta);
        self.publish(ServerEvent::BrowserDownloadUpdated {
            download: updated.clone(),
        })
        .await;
        Ok(BrowserDownloadResponse { download: updated })
    }

    /// Audit trail of one session.
    pub async fn audit_actions(
        &self,
        session_id: &str,
        limit: i64,
    ) -> BrowserResult<BrowserAuditResponse> {
        Ok(BrowserAuditResponse {
            actions: self.audit.list_actions(session_id, limit).await?,
        })
    }

    /// Capability response for REST callers.
    pub async fn capabilities_response(&self) -> BrowserCapabilitiesResponse {
        BrowserCapabilitiesResponse {
            capabilities: self.capabilities(),
        }
    }

    /// Stop every managed browser process and expire pending approvals on host shutdown.
    pub async fn shutdown(&self) {
        if let Ok(spaces) = self.spaces.list_spaces(None).await {
            for space in spaces {
                if let Err(error) = self.spaces.stop_space(&space.space_id).await {
                    tracing::debug!(%error, space_id = %space.space_id, "stopping browser space failed");
                }
            }
        }
        self.session_allowlist.lock_or_recover().clear();
        if let Ok(pending) = self.storage.list_pending_browser_approvals().await {
            for approval in pending {
                if let Ok(resolved) = self
                    .storage
                    .resolve_browser_approval(
                        &approval.approval_id,
                        BrowserApprovalStatus::Expired,
                        Some("host-shutdown"),
                        braid_core::now_ms(),
                    )
                    .await
                {
                    self.approvals
                        .resolve(&approval.approval_id, BrowserApprovalStatus::Expired);
                    self.publish(ServerEvent::BrowserApprovalResolved { approval: resolved })
                        .await;
                }
            }
        }
    }
    fn allow_for_session(
        &self,
        session_id: &str,
        target_origin: &str,
        action_kind: BrowserApprovalActionKind,
    ) {
        let origin = normalize_origin(target_origin);
        if origin.is_empty() {
            return;
        }
        self.session_allowlist.lock_or_recover().insert((
            session_id.to_owned(),
            origin,
            action_kind,
        ));
    }

    fn is_session_allowed(
        &self,
        session_id: &str,
        target_origin: &str,
        action_kind: BrowserApprovalActionKind,
    ) -> bool {
        let origin = normalize_origin(target_origin);
        if origin.is_empty() {
            return false;
        }
        self.session_allowlist.lock_or_recover().contains(&(
            session_id.to_owned(),
            origin,
            action_kind,
        ))
    }

    fn clear_session_allowlist(&self, session_id: &str) {
        self.session_allowlist
            .lock_or_recover()
            .retain(|(sid, _, _)| sid != session_id);
    }

    async fn resolve_agent_cursor_point(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> Option<(f64, f64)> {
        if let (Some(x), Some(y)) = (request.x, request.y)
            && x.is_finite()
            && y.is_finite()
        {
            return Some((x, y));
        }
        if !request.node_ref.is_empty() {
            if let Some((x, y)) = self
                .engine
                .resolve_ref_point(session_id, &request.node_ref)
                .await
                && x.is_finite()
                && y.is_finite()
            {
                return Some((x, y));
            }
            let from_snapshot = self
                .last_snapshots
                .lock_or_recover()
                .get(session_id)
                .and_then(|snapshot| {
                    snapshot
                        .nodes
                        .iter()
                        .find(|node| node.node_ref == request.node_ref)
                        .map(|node| (node.x, node.y))
                });
            if let Some((x, y)) = from_snapshot
                && x.is_finite()
                && y.is_finite()
            {
                return Some((x, y));
            }
        }
        if request.kind == BrowserActionKind::Scroll {
            return Some((400.0, 300.0));
        }
        None
    }
}

fn handoff_is_terminal(status: BrowserHandoffStatus) -> bool {
    matches!(
        status,
        BrowserHandoffStatus::Completed
            | BrowserHandoffStatus::Cancelled
            | BrowserHandoffStatus::Expired
    )
}

fn is_agent_cursor_action(kind: BrowserActionKind) -> bool {
    matches!(
        kind,
        BrowserActionKind::Click
            | BrowserActionKind::DblClick
            | BrowserActionKind::Hover
            | BrowserActionKind::Type
            | BrowserActionKind::Select
            | BrowserActionKind::Scroll
            | BrowserActionKind::Drag
    )
}

fn agent_cursor_label(request: &BrowserActRequest) -> String {
    let verb = match request.kind {
        BrowserActionKind::Click => "Click",
        BrowserActionKind::DblClick => "Double-click",
        BrowserActionKind::Hover => "Hover",
        BrowserActionKind::Type => "Type",
        BrowserActionKind::Select => "Select",
        BrowserActionKind::Scroll => "Scroll",
        BrowserActionKind::Drag => "Drag",
        _ => "Act",
    };
    let node_ref = request.node_ref.trim();
    if node_ref.is_empty() {
        verb.to_owned()
    } else {
        format!("{verb} {node_ref}")
    }
}

fn normalize_origin(origin: &str) -> String {
    origin.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn publish_envelope(bus: &EventBus, event: ServerEvent) {
    bus.broadcast(EventEnvelope {
        seq: 0,
        stream_id: BROWSER_EVENT_STREAM.to_owned(),
        event,
        hook_event_id: None,
    });
}

fn browser_act_request(fencing_token: u64, kind: BrowserActionKind) -> BrowserActRequest {
    BrowserActRequest {
        fencing_token,
        kind,
        ..BrowserActRequest::default()
    }
}

fn is_error_page_snapshot(snapshot: &BrowserSnapshot) -> bool {
    snapshot.url.starts_with("chrome-error://") || snapshot.title.starts_with("Navigation failed:")
}

fn wait_matches(snapshot: &BrowserSnapshot, needle: &str) -> bool {
    if is_error_page_snapshot(snapshot) {
        return false;
    }
    let lowered = needle.to_ascii_lowercase();
    if let Some(expected) = lowered.strip_prefix("url:") {
        return snapshot.url.to_ascii_lowercase().contains(expected.trim());
    }
    if let Some(expected) = lowered.strip_prefix("text:") {
        return snapshot
            .text_excerpt
            .to_ascii_lowercase()
            .contains(expected.trim());
    }
    snapshot.url.to_ascii_lowercase().contains(&lowered)
        || snapshot.title.to_ascii_lowercase().contains(&lowered)
        || snapshot
            .text_excerpt
            .to_ascii_lowercase()
            .contains(&lowered)
        || snapshot
            .nodes
            .iter()
            .any(|node| node.name.to_ascii_lowercase().contains(&lowered))
}

fn is_blank_url(url: &str) -> bool {
    let trimmed = url.trim();
    trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank")
}

pub(crate) fn origin_of(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return String::new();
    };
    let Some(host) = parsed.host_str() else {
        return String::new();
    };
    match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    }
}

fn origin_or_url(url: &str) -> String {
    let origin = origin_of(url);
    if origin.is_empty() {
        url.to_owned()
    } else {
        origin
    }
}

async fn handle_download_event(
    storage: &Storage,
    sandbox: &BrowserSandbox,
    download_meta: &std::sync::Mutex<HashMap<String, DownloadRuntimeMeta>>,
    event_bus: &std::sync::RwLock<Option<EventBus>>,
    event: DownloadEvent,
) {
    let now = braid_core::now_ms();
    match event {
        DownloadEvent::DownloadStarted {
            download_id,
            session_id,
            guid,
            url,
            filename,
            mime,
            sandbox_path,
            total_bytes,
        } => {
            let safe_name = BrowserSandbox::sanitize_filename(&filename);
            let resolved_path = if sandbox_path.trim().is_empty() {
                sandbox
                    .downloads_dir(&session_id)
                    .join(&safe_name)
                    .to_string_lossy()
                    .into_owned()
            } else {
                sandbox_path
            };
            {
                let mut meta = download_meta.lock_or_recover();
                meta.insert(
                    download_id.clone(),
                    DownloadRuntimeMeta {
                        session_id: session_id.clone(),
                        total_bytes,
                        received_bytes: Some(0),
                        guid: Some(guid.clone()),
                    },
                );
            }
            let record = BrowserDownload {
                download_id: download_id.clone(),
                session_id,
                url,
                redirect_origin: None,
                filename,
                mime,
                size_bytes: 0,
                total_bytes,
                received_bytes: Some(0),
                guid: Some(guid),
                sandbox_path: resolved_path,
                status: BrowserDownloadStatus::Downloading,
                approval_id: None,
                created_at: now,
                updated_at: now,
            };
            let persisted = match storage.get_browser_download(&download_id).await {
                Ok(Some(_)) => storage.update_browser_download(&record).await.ok(),
                Ok(None) => storage
                    .insert_browser_download(&record)
                    .await
                    .ok()
                    .map(|()| record.clone()),
                Err(_) => None,
            };
            if let Some(saved) = persisted {
                let enriched = apply_download_meta(saved, download_meta);
                publish_event_slot(
                    event_bus,
                    ServerEvent::BrowserDownloadUpdated { download: enriched },
                );
            }
        }
        DownloadEvent::DownloadProgress {
            download_id,
            session_id,
            guid,
            received_bytes,
            total_bytes,
        } => {
            {
                let mut meta = download_meta.lock_or_recover();
                let entry = meta.entry(download_id.clone()).or_default();
                if entry.session_id.is_empty() {
                    entry.session_id = session_id;
                }
                entry.received_bytes = Some(received_bytes);
                if total_bytes.is_some() {
                    entry.total_bytes = total_bytes;
                }
                if !guid.is_empty() {
                    entry.guid = Some(guid);
                }
            }
            if let Ok(Some(mut download)) = storage.get_browser_download(&download_id).await
                && matches!(
                    download.status,
                    BrowserDownloadStatus::Pending | BrowserDownloadStatus::Downloading
                )
            {
                download.status = BrowserDownloadStatus::Downloading;
                download.size_bytes = received_bytes;
                download.updated_at = now;
                update_and_publish_download(storage, download_meta, event_bus, download).await;
            }
        }
        DownloadEvent::DownloadCompleted {
            download_id,
            session_id,
            guid,
            sandbox_path,
            byte_size,
            total_bytes,
        } => {
            {
                let mut meta = download_meta.lock_or_recover();
                let entry = meta.entry(download_id.clone()).or_default();
                if entry.session_id.is_empty() {
                    entry.session_id = session_id;
                }
                entry.received_bytes = Some(byte_size);
                if total_bytes.is_some() {
                    entry.total_bytes = total_bytes;
                } else if entry.total_bytes.is_none() {
                    entry.total_bytes = Some(byte_size);
                }
                if !guid.is_empty() {
                    entry.guid = Some(guid);
                }
            }
            if let Ok(Some(mut download)) = storage.get_browser_download(&download_id).await
                && !matches!(
                    download.status,
                    BrowserDownloadStatus::Cancelled | BrowserDownloadStatus::Denied
                )
            {
                download.status = BrowserDownloadStatus::Completed;
                download.size_bytes = byte_size;
                if let Some(path) = sandbox_path
                    && !path.trim().is_empty()
                {
                    download.sandbox_path = path;
                }
                download.updated_at = now;
                update_and_publish_download(storage, download_meta, event_bus, download).await;
            }
        }
        DownloadEvent::DownloadCanceled {
            download_id,
            session_id,
            guid,
        } => {
            {
                let mut meta = download_meta.lock_or_recover();
                let entry = meta.entry(download_id.clone()).or_default();
                if entry.session_id.is_empty() {
                    entry.session_id = session_id;
                }
                if !guid.is_empty() {
                    entry.guid = Some(guid);
                }
            }
            if let Ok(Some(mut download)) = storage.get_browser_download(&download_id).await
                && !matches!(
                    download.status,
                    BrowserDownloadStatus::Completed | BrowserDownloadStatus::Denied
                )
            {
                download.status = BrowserDownloadStatus::Cancelled;
                download.updated_at = now;
                update_and_publish_download(storage, download_meta, event_bus, download).await;
            }
        }
    }
}

/// Whether this machine can display a native browser window.
fn platform_supports_native_window() -> bool {
    !(cfg!(target_os = "linux")
        && std::env::var_os("DISPLAY").is_none()
        && std::env::var_os("WAYLAND_DISPLAY").is_none())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_matches_rejects_chromium_error_pages_and_error_titles() {
        let failed = BrowserSnapshot {
            url: "https://www.google.com/search?q=放假".to_owned(),
            title: "Navigation failed: ERR_NAME_NOT_RESOLVED".to_owned(),
            text_excerpt:
                "Navigation failed: ERR_NAME_NOT_RESOLVED (dns_failed) — 放假信息 — https://www.google.com/search?q=放假"
                    .to_owned(),
            ..Default::default()
        };
        assert!(is_error_page_snapshot(&failed));
        assert!(!wait_matches(&failed, "放假"));

        let chrome_error = BrowserSnapshot {
            url: "chrome-error://chromewebdata/".to_owned(),
            title: "google.com/search?q=放假".to_owned(),
            ..Default::default()
        };
        assert!(is_error_page_snapshot(&chrome_error));
        assert!(!wait_matches(&chrome_error, "放假"));

        let ready = BrowserSnapshot {
            url: "https://www.bing.com/search?q=美国圣诞节放假几天".to_owned(),
            title: "Search".to_owned(),
            text_excerpt: "美国圣诞节放假几天 - 搜索结果".to_owned(),
            ..Default::default()
        };
        assert!(!is_error_page_snapshot(&ready));
        assert!(wait_matches(&ready, "放假"));
        assert!(wait_matches(&ready, "text:搜索结果"));
        assert!(wait_matches(&ready, "url:bing.com/search"));
    }

    #[test]
    fn auth_notice_ignores_homepage_sign_in_links_but_flags_real_login_prompts() {
        use braid_protocol::browser::BrowserAuthNoticeKind;
        assert!(
            detect_auth_notice("https://www.google.com/", Some(200), "Google 登录 Gmail").is_none()
        );
        assert!(
            detect_auth_notice("https://www.bing.com/", Some(200), "Sign in Rewards Search")
                .is_none()
        );
        let path = detect_auth_notice("https://accounts.example.com/signin", Some(200), "Sign in")
            .expect("login path notice");
        assert_eq!(path.kind, BrowserAuthNoticeKind::SignInPage);
        let prompt = detect_auth_notice(
            "https://example.com/portal",
            Some(200),
            "Sign in to your account. Password",
        )
        .expect("password prompt notice");
        assert_eq!(prompt.kind, BrowserAuthNoticeKind::SignInPage);
        let missing = detect_auth_notice(
            "https://example.com/missing",
            Some(404),
            "404 Not Found login",
        )
        .expect("not-found login notice");
        assert_eq!(missing.kind, BrowserAuthNoticeKind::NotFoundSignInPrompt);
        let http = detect_auth_notice("https://example.com/", Some(401), "Unauthorized")
            .expect("401 notice");
        assert_eq!(http.kind, BrowserAuthNoticeKind::HttpAuthError);
    }

    #[test]
    fn subagent_console_error_cache_prunes_session_and_caps_recent_entries() {
        let mut cache = SubagentStepConsoleErrorCache::default();
        cache.insert("session-a", "step-a", vec!["error".to_owned()]);
        cache.insert("session-b", "step-b", vec!["error".to_owned()]);
        assert_eq!(
            cache.get("session-a", "step-a"),
            Some(vec!["error".to_owned()])
        );
        assert_eq!(cache.get("session-b", "step-a"), None);

        cache.prune_session("session-a");
        assert_eq!(cache.get("session-a", "step-a"), None);
        assert_eq!(
            cache.get("session-b", "step-b"),
            Some(vec!["error".to_owned()])
        );

        for index in 0..=MAX_SUBAGENT_STEP_CONSOLE_ERRORS {
            cache.insert(
                "session-b",
                &format!("step-{index}"),
                vec!["error".to_owned()],
            );
        }
        assert_eq!(cache.entries.len(), MAX_SUBAGENT_STEP_CONSOLE_ERRORS);
        assert_eq!(cache.order.len(), MAX_SUBAGENT_STEP_CONSOLE_ERRORS);
        assert_eq!(cache.get("session-b", "step-b"), None);
        assert_eq!(cache.get("session-b", "step-0"), None);
        let newest = format!("step-{MAX_SUBAGENT_STEP_CONSOLE_ERRORS}");
        assert_eq!(
            cache.get("session-b", &newest),
            Some(vec!["error".to_owned()])
        );
    }
}
