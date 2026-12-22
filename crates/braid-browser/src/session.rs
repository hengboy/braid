//! Browser session (tab) lifecycle and page operations.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use braid_core::runtime::EventBus;
use braid_core::storage::Storage;
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserNavigateResponse, BrowserPolicy,
    BrowserScreenshotRequest, BrowserScreenshotResponse, BrowserSession, BrowserSessionStatus,
    BrowserSnapshot, BrowserSnapshotRequest, NavigateBrowserRequest, OpenBrowserSessionRequest,
};
use braid_protocol::domain::ServerEvent;
use braid_protocol::rpc::EventEnvelope;

use crate::engine::{BrowserEngine, EngineEvent};
use crate::error::{BrowserError, BrowserResult};

/// Host-wide browser summary event stream shared with [`crate::service::BrowserService`].
const BROWSER_EVENT_STREAM: &str = "browser";

/// Session limits enforced by the manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserSessionConfig {
    pub max_sessions_per_space: usize,
    pub max_sessions_total: usize,
}

impl Default for BrowserSessionConfig {
    fn default() -> Self {
        Self {
            max_sessions_per_space: 16,
            max_sessions_total: 64,
        }
    }
}

/// Opens, navigates, interacts with and closes browser tab sessions.
pub struct BrowserSessionManager {
    storage: Storage,
    engine: Arc<dyn BrowserEngine>,
    config: BrowserSessionConfig,
    listener_started: AtomicBool,
    event_bus: Arc<RwLock<Option<EventBus>>>,
}

impl BrowserSessionManager {
    /// Create a session manager.
    pub fn new(
        storage: Storage,
        engine: Arc<dyn BrowserEngine>,
        config: BrowserSessionConfig,
    ) -> Self {
        Self {
            storage,
            engine,
            config,
            listener_started: AtomicBool::new(false),
            event_bus: Arc::new(RwLock::new(None)),
        }
    }

    /// Attach the host event bus so engine-originated session updates fan out immediately.
    pub(crate) fn set_event_bus(&self, bus: EventBus) {
        *self
            .event_bus
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(bus);
        self.ensure_event_listener();
    }

    /// Current session configuration.
    pub fn config(&self) -> &BrowserSessionConfig {
        &self.config
    }

    /// Open a new tab session in a space.
    pub async fn open_session(
        &self,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession> {
        self.ensure_event_listener();
        let active_in_space = self
            .storage
            .list_browser_sessions(Some(&request.space_id))
            .await?
            .into_iter()
            .filter(is_live_session)
            .count();
        if active_in_space >= self.config.max_sessions_per_space {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "space `{}` already has {active_in_space} open sessions (limit {})",
                request.space_id, self.config.max_sessions_per_space
            )));
        }
        let active_total = self
            .storage
            .list_browser_sessions(None)
            .await?
            .into_iter()
            .filter(is_live_session)
            .count();
        if active_total >= self.config.max_sessions_total {
            return Err(BrowserError::ResourceLimitExceeded(format!(
                "host already has {active_total} open browser sessions (limit {})",
                self.config.max_sessions_total
            )));
        }
        let session = self
            .engine
            .create_session(&request.space_id, request)
            .await?;
        Ok(self.storage.upsert_browser_session(&session).await?)
    }

    /// Look up one session.
    pub async fn get_session(&self, session_id: &str) -> BrowserResult<BrowserSession> {
        self.storage
            .get_browser_session(session_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))
    }

    /// List sessions, optionally scoped to one space.
    pub async fn list_sessions(
        &self,
        space_id: Option<&str>,
    ) -> BrowserResult<Vec<BrowserSession>> {
        Ok(self.storage.list_browser_sessions(space_id).await?)
    }

    /// Close one session and clear its live engine state.
    pub async fn close_session(&self, session_id: &str) -> BrowserResult<()> {
        self.ensure_event_listener();
        let result = self.engine.close_session(session_id).await;
        let now = braid_core::now_ms();
        if let Some(mut session) = self.storage.get_browser_session(session_id).await? {
            session.status = BrowserSessionStatus::Closed;
            session.updated_at = now;
            let _ = self.storage.upsert_browser_session(&session).await?;
        }
        let _ = self.storage.revoke_browser_lease(session_id, now).await;
        result
    }

    /// Navigate one session.
    pub async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        policy: &BrowserPolicy,
    ) -> BrowserResult<BrowserNavigateResponse> {
        self.ensure_event_listener();
        let outcome = self.engine.navigate(session_id, request, policy).await?;
        let session = self
            .storage
            .upsert_browser_session(&outcome.session)
            .await?;
        Ok(BrowserNavigateResponse {
            session,
            snapshot: None,
        })
    }

    /// Capture a snapshot of the current page.
    pub async fn capture_snapshot(
        &self,
        session_id: &str,
        request: &BrowserSnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        self.ensure_event_listener();
        let snapshot = self.engine.capture_snapshot(session_id, request).await?;
        self.storage.insert_browser_snapshot(&snapshot).await?;
        if let Some(mut session) = self.storage.get_browser_session(session_id).await? {
            session.last_snapshot_id = Some(snapshot.snapshot_id.clone());
            if !snapshot.url.is_empty() {
                session.url = snapshot.url.clone();
            }
            if !snapshot.title.is_empty() {
                session.title = snapshot.title.clone();
            }
            session.updated_at = braid_core::now_ms();
            let _ = self.storage.upsert_browser_session(&session).await?;
        }
        Ok(snapshot)
    }

    /// Execute one interaction action.
    pub async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> BrowserResult<BrowserActResponse> {
        self.ensure_event_listener();
        self.engine.act(session_id, request).await
    }

    /// Capture a screenshot artifact.
    pub async fn screenshot(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<BrowserScreenshotResponse> {
        self.ensure_event_listener();
        self.engine.screenshot(session_id, request).await
    }

    /// Capture a screenshot artifact together with its PNG bytes when available.
    pub async fn screenshot_bytes(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        self.ensure_event_listener();
        self.engine.screenshot_bytes(session_id, request).await
    }

    /// Update the emulated viewport size and device metrics for one session.
    pub async fn set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        dpr_x100: Option<u32>,
        mobile: bool,
    ) -> BrowserResult<()> {
        self.ensure_event_listener();
        self.engine
            .set_viewport(session_id, width, height, dpr_x100, mobile)
            .await
    }

    /// Stop an in-flight navigation or page load for one session.
    pub async fn stop_loading(&self, session_id: &str) -> BrowserResult<()> {
        self.ensure_event_listener();
        self.engine.stop_loading(session_id).await
    }

    fn ensure_event_listener(&self) {
        if self.listener_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(mut receiver) = self.engine.subscribe_events() else {
            self.listener_started.store(false, Ordering::Release);
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.listener_started.store(false, Ordering::Release);
            return;
        };
        let storage = self.storage.clone();
        let event_bus = Arc::clone(&self.event_bus);
        handle.spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(event) => match event {
                        EngineEvent::SessionClosed {
                            session_id,
                            crashed,
                            ..
                        } => {
                            mark_session_terminal(&storage, &event_bus, &session_id, crashed).await;
                        }
                        EngineEvent::TargetDestroyed {
                            session_id: Some(session_id),
                            ..
                        } => {
                            mark_session_terminal(&storage, &event_bus, &session_id, false).await;
                        }
                        EngineEvent::SessionUpdated {
                            session_id,
                            url,
                            title,
                            ..
                        } => {
                            if let Ok(Some(mut session)) =
                                storage.get_browser_session(&session_id).await
                                && is_live_session(&session)
                            {
                                let next_url = if url.is_empty() {
                                    session.url.clone()
                                } else {
                                    url
                                };
                                if session.url != next_url || session.title != title {
                                    session.url = next_url;
                                    session.title = title;
                                    session.updated_at = braid_core::now_ms();
                                    if let Ok(persisted) =
                                        storage.upsert_browser_session(&session).await
                                    {
                                        publish_session_updated(&event_bus, persisted);
                                    }
                                }
                            }
                        }
                        _ => {}
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
}

fn publish_session_updated(event_bus: &RwLock<Option<EventBus>>, session: BrowserSession) {
    let bus = event_bus
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if let Some(bus) = bus {
        bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: BROWSER_EVENT_STREAM.to_owned(),
            event: ServerEvent::BrowserSessionUpdated { session },
        });
    }
}

async fn mark_session_terminal(
    storage: &Storage,
    event_bus: &RwLock<Option<EventBus>>,
    session_id: &str,
    crashed: bool,
) {
    let now = braid_core::now_ms();
    if let Ok(Some(mut session)) = storage.get_browser_session(session_id).await
        && is_live_session(&session)
    {
        session.status = if crashed {
            BrowserSessionStatus::Crashed
        } else {
            BrowserSessionStatus::Closed
        };
        session.updated_at = now;
        if let Ok(persisted) = storage.upsert_browser_session(&session).await {
            publish_session_updated(event_bus, persisted);
        }
    }
    let _ = storage.revoke_browser_lease(session_id, now).await;
}

fn is_live_session(session: &BrowserSession) -> bool {
    !matches!(
        session.status,
        BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
    )
}
