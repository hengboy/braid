//! Braid desktop shell.
//!
//! The desktop binary is a thin host: it starts the same embedded local Braid server the
//! headless CLI runs, holds its loopback endpoint and in-memory credential in process, and
//! exposes only the small set of native IPC commands the workbench needs. Persistence,
//! authentication, provider dispatch and the wire protocol all stay in the shared crates.

pub mod commands;
pub mod secret;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use braid_adapters::registry::AdapterRegistry;
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{ActiveRunSupervisor, Runtime, RuntimeConfig, RuntimeHandle};
use braid_core::storage::{Storage, StorageConfig, default_data_dir};
use braid_server::{ServerConfig, ServerHandle, ServerState, serve};
use serde::{Deserialize, Serialize};
use tauri::Manager;

/// Upper bound on provider probing before the listener is announced.
const PROBE_BUDGET: Duration = Duration::from_secs(4);
/// Upper bound on embedded startup, including database migration and provider probing.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Browser origins the desktop webview may present to the control channel.
const ALLOWED_ORIGINS: [&str; 2] = ["tauri://localhost", "http://tauri.localhost"];

/// Everything a webview needs to reach the embedded host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHostEndpoint {
    /// Stable identifier of this host, persisted with its data directory.
    pub host_id: String,
    /// Authenticated JSON-RPC control channel URL.
    pub ws_url: String,
    /// HTTP data plane base URL.
    pub http_url: String,
    /// Ephemeral bearer credential; it lives only in process memory.
    pub session_token: String,
}

/// Shutdown signal and worker thread of one embedded host.
struct HostService {
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<Result<()>>>,
}

/// Handle to the embedded local host started for this process.
pub struct LocalHostHandle {
    endpoint: LocalHostEndpoint,
    service: Mutex<Option<HostService>>,
}

impl LocalHostHandle {
    /// The endpoint and in-memory credential the webview should use.
    pub fn endpoint(&self) -> LocalHostEndpoint {
        self.endpoint.clone()
    }

    /// Stop accepting requests, cancel supervised turns and release the listener.
    ///
    /// Calling it more than once is a no-op, so both window close and application exit can call
    /// it without racing each other.
    pub async fn shutdown(&self) {
        let service = {
            let mut slot = self
                .service
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            slot.take()
        };
        let Some(mut service) = service else {
            return;
        };
        if let Some(signal) = service.shutdown.take() {
            let _ = signal.send(());
        }
        if let Some(thread) = service.thread.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                let _ = tokio::task::spawn_blocking(move || thread.join()).await;
            } else {
                let _ = thread.join();
            }
        }
    }
}

/// Start the embedded host in `data_dir` and return once its loopback listener is bound.
///
/// The host runs on its own worker thread and runtime, so this function can be called from a
/// plain `main`, a Tauri setup hook or an async test without requiring a webview. Startup
/// reconciliation of turns that survived a crash completes before the listener accepts a client.
pub fn start_local_host(data_dir: PathBuf) -> std::result::Result<LocalHostHandle, String> {
    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<std::result::Result<LocalHostEndpoint, String>>(1);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();

    let thread = std::thread::Builder::new()
        .name("braid-local-host".to_owned())
        .spawn(move || -> Result<()> {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .context("build the embedded host runtime")?;
            runtime.block_on(async move {
                let (endpoint, server, runtime_handle) = start_host(data_dir).await?;
                if ready_tx.send(Ok(endpoint)).is_err() {
                    return Ok(());
                }
                let _ = shutdown_rx.await;
                server.shutdown().await;
                runtime_handle.shutdown().await;
                Ok(())
            })
        })
        .map_err(|error| format!("spawn embedded host thread: {error}"))?;

    match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(endpoint)) => Ok(LocalHostHandle {
            endpoint,
            service: Mutex::new(Some(HostService {
                shutdown: Some(shutdown_tx),
                thread: Some(thread),
            })),
        }),
        Ok(Err(message)) => {
            let _ = thread.join();
            Err(message)
        }
        Err(error) => {
            drop(shutdown_tx);
            let _ = thread.join();
            Err(format!("embedded host did not start: {error}"))
        }
    }
}

/// Assemble and bind the embedded host on the calling runtime.
async fn start_host(data_dir: PathBuf) -> Result<(LocalHostEndpoint, ServerHandle, RuntimeHandle)> {
    let storage = Storage::open(StorageConfig {
        data_dir: data_dir.clone(),
        ..StorageConfig::default()
    })
    .await
    .context("open the host database")?;
    let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
    let blobs = BlobStore::new(data_dir.join("blobs"));
    let identity =
        HostIdentity::load_or_create(&data_dir.join("host.json")).context("load host identity")?;

    // The desktop credential never touches disk: a fresh 256-bit token is generated for this
    // process and handed to the webview through native IPC.
    let session_token = TokenService::generate_token();
    let tokens = TokenService::with_memory_token(storage.clone(), &session_token);

    let registry = Arc::new(AdapterRegistry::default());
    if tokio::time::timeout(PROBE_BUDGET, registry.discover())
        .await
        .is_err()
    {
        let registry = Arc::clone(&registry);
        tokio::spawn(async move {
            registry.discover().await;
        });
        tracing::warn!(
            "provider probing exceeded its startup budget; the descriptor will refresh in the background"
        );
    }
    let providers: Arc<dyn ProviderRegistry> = registry;

    let runtime_handle = Runtime::spawn(
        storage.clone(),
        Arc::clone(&providers),
        blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .context("start the turn runtime")?;

    // A client must never observe a turn that no process is running any more.
    ActiveRunSupervisor::reconcile_startup(&storage, &runtime_handle.bus())
        .await
        .context("reconcile turns that survived a crash")?;

    let config = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        web_dist: None,
        allowed_origins: ALLOWED_ORIGINS.iter().map(|origin| origin.to_string()).collect(),
        allow_non_loopback: false,
        pairing_required: false,
    };
    let host_id = identity.host_id.clone();
    let state = ServerState::new(
        storage,
        tokens,
        pairing,
        blobs,
        runtime_handle.clone(),
        providers,
        identity,
        config,
    );
    let server = serve(state).await.context("bind the embedded host listener")?;
    let addr = server.addr();
    let endpoint = LocalHostEndpoint {
        host_id,
        ws_url: format!("ws://{addr}/ws/rpc"),
        http_url: format!("http://{addr}"),
        session_token,
    };
    Ok((endpoint, server, runtime_handle))
}

/// Run the Tauri application that hosts the embedded local server.
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let handle =
                start_local_host(default_data_dir()).map_err(std::io::Error::other)?;
            app.manage(handle);
            app.manage(secret::native_store()?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_local_host_endpoint,
            commands::pick_directory,
            commands::open_in_external_editor,
            commands::window_control,
            commands::update_tray_badge
        ])
        .build(tauri::generate_context!())
        .expect("failed to build the Braid desktop shell")
        .run(|app_handle, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Some(handle) = app_handle.try_state::<LocalHostHandle>()
            {
                tauri::async_runtime::block_on(handle.shutdown());
            }
        });
}
