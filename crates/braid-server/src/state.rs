//! Shared server state assembled by a host entry point.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::RuntimeHandle;
use braid_core::storage::Storage;

use crate::config::ServerConfig;

/// Redeemed code digests remembered for fast replay rejection.
const REDEEMED_CODE_CAPACITY: usize = 64;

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
    /// Monotonic counter used to label WebSocket sessions.
    sessions: AtomicU64,
    /// Digests of pairing codes this listener already burned, newest last.
    recently_redeemed: Mutex<VecDeque<[u8; 32]>>,
}

impl ServerState {
    /// Assemble the state shared by the HTTP and WebSocket transports.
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
        Arc::new(Self {
            storage,
            tokens,
            pairing,
            blobs,
            runtime,
            providers,
            identity,
            config,
            sessions: AtomicU64::new(0),
            recently_redeemed: Mutex::new(VecDeque::new()),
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
}
