//! Shared server state assembled by a host entry point.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, default_data_dir};
use braid_git::GitDiffService;
use braid_pty::{PtyManager, PtyManagerConfig};

use crate::config::{DEFAULT_MAX_ATTACHMENT_BYTES, DEFAULT_MAX_PTY_SESSIONS, ServerConfig};

/// Redeemed code digests remembered for fast replay rejection.
const REDEEMED_CODE_CAPACITY: usize = 64;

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
    /// Monotonic counter used to label WebSocket sessions.
    sessions: AtomicU64,
    /// Digests of pairing codes this listener already burned, newest last.
    recently_redeemed: Mutex<VecDeque<[u8; 32]>>,
    /// Terminal sessions this listener opened through its HTTP terminal endpoint, by workspace.
    terminal_sessions: Mutex<HashMap<String, String>>,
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
            sessions: AtomicU64::new(0),
            recently_redeemed: Mutex::new(VecDeque::new()),
            terminal_sessions: Mutex::new(HashMap::new()),
        })
    }

    /// Whether this listener already burned the pairing code with `digest`.
    ///
    /// Replaying a code we just redeemed is not a guess at the code, so it is rejected without
    /// consuming the caller's brute-force budget. The store remains authoritative for every code
    /// this listener has not seen.
    pub(crate) fn was_redeemed(&self, digest: &[u8; 32]) -> bool {
        let remembered = self
            .recently_redeemed
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        remembered.contains(digest)
    }

    /// Remember one successfully redeemed code digest, forgetting the oldest past the bound.
    pub(crate) fn remember_redeemed(&self, digest: [u8; 32]) {
        let mut remembered = self
            .recently_redeemed
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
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

    /// Remember a terminal this listener opened through the HTTP terminal endpoint.
    ///
    /// The endpoint lists the shells a client can open, attach to and close directly. A Quick
    /// Action terminal is announced by its run result and resolved by identifier instead, so it is
    /// not part of that management listing.
    pub(crate) fn remember_terminal_session(&self, session_id: &str, workspace_id: &str) {
        self.terminal_sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(session_id.to_owned(), workspace_id.to_owned());
    }

    /// Forget a terminal this listener no longer retains.
    pub(crate) fn forget_terminal_session(&self, session_id: &str) {
        self.terminal_sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session_id);
    }

    /// Drop remembered terminals of `workspace_id` that the adapter no longer retains.
    pub(crate) fn retain_terminal_sessions(&self, workspace_id: &str, retained: &[String]) {
        self.terminal_sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .retain(|session_id, owner| {
                owner != workspace_id || retained.iter().any(|id| id == session_id)
            });
    }

    /// Whether this listener opened the terminal through its HTTP terminal endpoint.
    pub(crate) fn is_terminal_session(&self, session_id: &str) -> bool {
        self.terminal_sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains_key(session_id)
    }
}
