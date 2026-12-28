//! Braid browser control plane.
//!
//! `braid-browser` is a pure-Rust L3 crate that owns isolated browser spaces, tab sessions,
//! fencing-token control leases, structured snapshots, policy enforcement, upload/download
//! sandboxing, action audit and the pluggable [`engine::BrowserEngine`] execution contract.
//! It depends only on `braid-protocol` and `braid-core`; it never depends on Tauri or
//! `braid-server`.

pub mod audit;
pub mod cdp;
pub mod cookies;
pub mod engine;
pub mod error;
pub mod extensions;
pub mod identity;
pub mod lease;
pub mod local_servers;
pub mod memory_saver;
pub mod passwords;
pub mod policy;
pub mod sandbox;
pub mod service;
pub mod session;
pub mod snapshot;
pub mod space;
pub mod subagent;

pub use audit::BrowserAudit;
pub use cdp::{
    CdpClient, CdpError, CdpRequest, CdpResponse, CdpTransport, LoopbackWsTransport, PipeTransport,
};
pub use engine::{
    ApprovedCertificateChallenge, BrowserDiscovery, BrowserDiscoveryConfig, BrowserEngine,
    BrowserInstallSource, BrowserInstallation, BrowserLaunchConfig, BrowserProxyConfig,
    BrowserSpaceRuntime, ChromiumEngine, ChromiumEngineConfig, DownloadProgressSink,
    ElectronBridge, ElectronBrowserEngine, LocalCertificateTrustController, NavigationOutcome,
    ScreencastConfig, classify_navigation_error, is_loopback_url,
};
pub use error::{BrowserError, BrowserResult};
pub use identity::{
    DEFAULT_CHROME_USER_AGENT, SpaceIdentityMetadata, build_user_agent, read_identity_metadata,
    write_identity_metadata,
};
pub use lease::{BrowserLeaseManager, LeaseAcquireResult, LeaseConfig};
pub use memory_saver::{
    MemorySaverCandidate, MemorySaverDecision, MemorySaverPolicy, MemorySaverSkipReason,
};
pub use passwords::PasswordVault;
pub use policy::{PolicyEngine, PolicyEvaluation};
pub use sandbox::{BrowserSandbox, BrowserSandboxConfig};
pub use service::{BrowserHandoffConfig, BrowserService, BrowserServiceConfig, detect_auth_notice};
pub use session::{BrowserSessionConfig, BrowserSessionManager};
pub use snapshot::{SnapshotConfig, SnapshotEngine, SnapshotRequest};
pub use space::{BrowserSpaceConfig, BrowserSpaceManager};
pub use subagent::BrowserSubagentManager;
