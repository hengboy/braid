//! Browser session (tab) lifecycle and page operations.

use braid_core::sync::MutexRecovery;
use braid_core::sync::RwLockRecovery;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};

use braid_core::runtime::EventBus;
use braid_core::storage::Storage;
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserNavigateResponse, BrowserNavigationError,
    BrowserPolicy, BrowserScreenshotRequest, BrowserScreenshotResponse, BrowserSession,
    BrowserSessionStatus, BrowserSnapshot, BrowserSnapshotRequest, NavigateBrowserRequest,
    OpenBrowserSessionRequest,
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
    last_errors: Arc<StdMutex<HashMap<String, BrowserNavigationError>>>,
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
            last_errors: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    /// Record or clear the transient navigation failure for one session.
    pub(crate) fn set_last_error(&self, session_id: &str, error: Option<BrowserNavigationError>) {
        let mut guard = self.last_errors.lock_or_recover();
        match error {
            Some(err) => {
                guard.insert(session_id.to_owned(), err);
            }
            None => {
                guard.remove(session_id);
            }
        }
    }

    /// Look up the transient navigation failure recorded for one session.
    pub(crate) fn get_last_error(&self, session_id: &str) -> Option<BrowserNavigationError> {
        self.last_errors.lock_or_recover().get(session_id).cloned()
    }

    fn attach_last_error(&self, mut session: BrowserSession) -> BrowserSession {
        session.last_error = self.get_last_error(&session.session_id);
        session
    }

    /// Attach the host event bus so engine-originated session updates fan out immediately.
    pub(crate) fn set_event_bus(&self, bus: EventBus) {
        *self.event_bus.write_or_recover() = Some(bus);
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
        let session = self
            .storage
            .get_browser_session(session_id)
            .await?
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
        Ok(self.attach_last_error(session))
    }

    /// List sessions, optionally scoped to one space.
    pub async fn list_sessions(
        &self,
        space_id: Option<&str>,
    ) -> BrowserResult<Vec<BrowserSession>> {
        let sessions = self.storage.list_browser_sessions(space_id).await?;
        Ok(sessions
            .into_iter()
            .map(|session| self.attach_last_error(session))
            .collect())
    }

    /// Close one session and clear its live engine state.
    pub async fn close_session(&self, session_id: &str) -> BrowserResult<()> {
        self.ensure_event_listener();
        self.set_last_error(session_id, None);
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
        let navigation_error = outcome
            .navigation_error
            .or_else(|| outcome.session.last_error.clone());
        self.set_last_error(session_id, navigation_error.clone());
        let mut session = self
            .storage
            .upsert_browser_session(&outcome.session)
            .await?;
        session.last_error = navigation_error.clone();
        Ok(BrowserNavigateResponse {
            session,
            snapshot: None,
            navigation_error,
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

    /// Reload one session with optional cache bypass (`ignore_cache`).
    pub async fn reload_with_options(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> BrowserResult<BrowserNavigateResponse> {
        self.ensure_event_listener();
        let response = self
            .engine
            .reload_with_options(session_id, ignore_cache)
            .await?;
        let mut session = self.get_session(session_id).await?;
        let mut changed = false;
        if !response.session.url.is_empty() && response.session.url != session.url {
            session.url = response.session.url;
            changed = true;
        }
        if !response.session.title.is_empty() && response.session.title != session.title {
            session.title = response.session.title;
            changed = true;
        }
        if response.session.favicon_url.is_some()
            && response.session.favicon_url != session.favicon_url
        {
            session.favicon_url = response.session.favicon_url;
            changed = true;
        }
        if session.loading {
            session.loading = false;
            changed = true;
        }
        let navigation_error = response
            .navigation_error
            .or_else(|| response.session.last_error.clone());
        self.set_last_error(session_id, navigation_error.clone());
        if changed {
            session.updated_at = braid_core::now_ms();
            session = self.storage.upsert_browser_session(&session).await?;
        }
        session.last_error = navigation_error.clone();
        Ok(BrowserNavigateResponse {
            session,
            snapshot: response.snapshot,
            navigation_error,
        })
    }

    /// Mute or unmute audio playback for one session.
    pub async fn set_muted(&self, session_id: &str, muted: bool) -> BrowserResult<()> {
        self.ensure_event_listener();
        self.engine.set_muted(session_id, muted).await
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
        let last_errors = Arc::clone(&self.last_errors);
        handle.spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(event) => match event {
                        EngineEvent::SessionClosed {
                            session_id,
                            crashed,
                            ..
                        } => {
                            last_errors.lock_or_recover().remove(&session_id);
                            mark_session_terminal(&storage, &event_bus, &session_id, crashed).await;
                        }
                        EngineEvent::TargetDestroyed {
                            session_id: Some(session_id),
                            ..
                        } => {
                            last_errors.lock_or_recover().remove(&session_id);
                            mark_session_terminal(&storage, &event_bus, &session_id, false).await;
                        }
                        EngineEvent::SessionUpdated {
                            session_id,
                            url,
                            title,
                            favicon_url,
                            loading,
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
                                let url_changed = session.url != next_url;
                                let next_title = if title.is_empty() && !url_changed {
                                    session.title.clone()
                                } else {
                                    title
                                };
                                let next_favicon = if favicon_url.is_some() {
                                    favicon_url
                                } else if url_changed {
                                    None
                                } else {
                                    session.favicon_url.clone()
                                };
                                let next_loading = loading.unwrap_or(session.loading);
                                let title_changed = session.title != next_title;
                                let favicon_changed = session.favicon_url != next_favicon;
                                let loading_changed = session.loading != next_loading;
                                if url_changed
                                    || title_changed
                                    || favicon_changed
                                    || loading_changed
                                {
                                    session.url = next_url;
                                    session.title = next_title;
                                    session.favicon_url = next_favicon;
                                    session.loading = next_loading;
                                    session.updated_at = braid_core::now_ms();
                                    if let Ok(mut persisted) =
                                        storage.upsert_browser_session(&session).await
                                    {
                                        persisted.last_error = last_errors
                                            .lock_or_recover()
                                            .get(&persisted.session_id)
                                            .cloned();
                                        persisted.handoff = storage
                                            .get_latest_browser_handoff(&persisted.session_id)
                                            .await
                                            .ok()
                                            .flatten();
                                        if let Some(sanitized_url) =
                                            sanitize_visit_url(&persisted.url)
                                        {
                                            if url_changed {
                                                let _ = storage
                                                    .record_browser_visit(
                                                        &persisted.space_id,
                                                        &sanitized_url,
                                                        &persisted.title,
                                                        persisted.favicon_url.as_deref(),
                                                        persisted.updated_at,
                                                    )
                                                    .await;
                                            } else if title_changed || favicon_changed {
                                                let _ = storage
                                                    .update_browser_visit_metadata(
                                                        &persisted.space_id,
                                                        &sanitized_url,
                                                        &persisted.title,
                                                        persisted.favicon_url.as_deref(),
                                                    )
                                                    .await;
                                            }
                                        }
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
    let bus = event_bus.read_or_recover().clone();
    if let Some(bus) = bus {
        bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: BROWSER_EVENT_STREAM.to_owned(),
            event: ServerEvent::BrowserSessionUpdated { session },
            hook_event_id: None,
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
            let mut persisted = persisted;
            persisted.handoff = storage
                .get_latest_browser_handoff(&persisted.session_id)
                .await
                .ok()
                .flatten();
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

/// Sanitize a visited URL before storing it in `browser_visit_history`.
///
/// Only `http:` and `https:` URLs are recorded (`about:blank`, `data:`, `file:`, etc. return
/// `None`). Credentials in userinfo are removed and sensitive query/fragment parameters
/// (`token`, `key`, `secret`, `password`, `code`, and everything flagged by
/// [`crate::audit::redact_url`]) are stripped completely.
pub(crate) fn sanitize_visit_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return None;
    }
    let initial = url::Url::parse(trimmed).ok()?;
    if !matches!(initial.scheme(), "http" | "https") || initial.host_str().is_none() {
        return None;
    }
    let redacted = crate::audit::redact_url(trimmed);
    let mut parsed = url::Url::parse(&redacted).ok()?;
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);

    if parsed.query().is_some() {
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(key, value)| {
                value != crate::audit::REDACTED_PLACEHOLDER && !is_extra_sensitive_visit_param(key)
            })
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        if kept.is_empty() {
            parsed.set_query(None);
        } else {
            parsed.query_pairs_mut().clear().extend_pairs(kept);
        }
    }

    if let Some(fragment) = parsed.fragment().map(str::to_owned)
        && fragment.contains('=')
    {
        let kept: Vec<&str> = fragment
            .split('&')
            .filter(|pair| match pair.split_once('=') {
                Some((key, value)) => {
                    value != crate::audit::REDACTED_PLACEHOLDER
                        && !is_extra_sensitive_visit_param(key)
                }
                None => true,
            })
            .collect();
        if kept.is_empty() {
            parsed.set_fragment(None);
        } else {
            parsed.set_fragment(Some(&kept.join("&")));
        }
    }

    Some(parsed.to_string())
}

fn is_extra_sensitive_visit_param(key: &str) -> bool {
    let lowered = key.trim().to_ascii_lowercase();
    matches!(
        lowered.as_str(),
        "key"
            | "auth"
            | "authorization"
            | "cookie"
            | "credential"
            | "credentials"
            | "jwt"
            | "bearer"
    ) || lowered.ends_with("_key")
        || lowered.ends_with("-key")
        || lowered.contains("token")
        || lowered.contains("secret")
        || lowered.contains("password")
}

#[cfg(test)]
mod tests {
    use super::sanitize_visit_url;

    #[test]
    fn sanitize_visit_url_strips_sensitive_params_credentials_and_non_http_urls() {
        assert_eq!(sanitize_visit_url("about:blank"), None);
        assert_eq!(sanitize_visit_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_visit_url("data:text/html,hi"), None);
        assert_eq!(sanitize_visit_url("file:///tmp/a.html"), None);

        assert_eq!(
            sanitize_visit_url(
                "https://alice:hunter2@example.com/app?q=rust&token=t1&key=k1&secret=s1&password=p1&code=c1&api_key=ak1&page=2"
            )
            .as_deref(),
            Some("https://example.com/app?q=rust&page=2")
        );
        assert_eq!(
            sanitize_visit_url("https://example.com/oauth/callback?code=abc&state=xyz").as_deref(),
            Some("https://example.com/oauth/callback")
        );
        assert_eq!(
            sanitize_visit_url("https://example.com/spa#access_token=abc&tab=overview").as_deref(),
            Some("https://example.com/spa#tab=overview")
        );
    }
}
