//! Electron `<webview>` browser engine (Orca-style local desktop browser).
//!
//! The Electron main process owns the native browser pages and exposes a
//! loopback JSON-RPC bridge. This engine keeps the Rust browser control plane
//! (sessions, leases, approvals, audit, MCP) intact while delegating actual
//! page rendering, navigation, input, screenshots and snapshots to Electron.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use braid_core::sync::MutexRecovery;
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserAppearanceMode, BrowserCapabilities,
    BrowserConsoleEntry, BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabPayload,
    BrowserGrabRequest, BrowserNavigateResponse, BrowserNavigationError, BrowserNetworkEntry,
    BrowserPolicy, BrowserPromptRespondRequest, BrowserScreenshotRequest,
    BrowserScreenshotResponse, BrowserSession, BrowserSnapshot, BrowserSnapshotRequest,
    BrowserSpace, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::engine::grab::{
    build_grab_element_script, build_grab_hover_script, parse_grab_element_result,
    parse_grab_hover_result,
};
use crate::engine::{
    BrowserEngine, BrowserLaunchConfig, BrowserSpaceRuntime, EngineEvent, NativeWindowBounds,
    NavigationOutcome, ScreencastConfig,
};
use crate::error::{BrowserError, BrowserResult};

/// Loopback HTTP bridge endpoint advertised by the Electron main process.
#[derive(Clone, Debug)]
struct BridgeEndpoint {
    url: String,
    token: String,
}

/// Shared bridge handle installed in the desktop host handle so the sidecar
/// control channel can register the Electron main process endpoint.
#[derive(Clone)]
pub struct ElectronBridge {
    inner: Arc<ElectronBridgeInner>,
}

struct ElectronBridgeInner {
    endpoint: StdMutex<Option<BridgeEndpoint>>,
    client: reqwest::Client,
}

impl Default for ElectronBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl ElectronBridge {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ElectronBridgeInner {
                endpoint: StdMutex::new(None),
                client: reqwest::Client::builder()
                    .timeout(Duration::from_secs(30))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new()),
            }),
        }
    }

    /// Register or replace the Electron main-process loopback endpoint.
    pub fn set_endpoint(&self, url: impl Into<String>, token: impl Into<String>) {
        *self.inner.endpoint.lock_or_recover() = Some(BridgeEndpoint {
            url: url.into(),
            token: token.into(),
        });
    }

    fn endpoint(&self) -> Option<BridgeEndpoint> {
        self.inner.endpoint.lock_or_recover().clone()
    }

    pub fn is_connected(&self) -> bool {
        self.endpoint().is_some()
    }

    async fn call(&self, method: &str, params: Value) -> BrowserResult<Value> {
        let endpoint = self
            .endpoint()
            .ok_or_else(|| BrowserError::BrowserNotInstalled)?;
        let response = self
            .inner
            .client
            .post(&endpoint.url)
            .bearer_auth(&endpoint.token)
            .json(&json!({ "method": method, "params": params }))
            .send()
            .await
            .map_err(|error| BrowserError::Cdp(format!("electron browser bridge: {error}")))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| BrowserError::Cdp(format!("electron browser bridge body: {error}")))?;
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            BrowserError::Cdp(format!(
                "electron browser bridge returned invalid JSON ({status}): {error}"
            ))
        })?;
        if value.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
        let message = value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("electron browser bridge request failed");
        Err(BrowserError::InvalidRequest(message.to_owned()))
    }
}

struct ElectronEngineInner {
    bridge: ElectronBridge,
    sessions: StdMutex<HashMap<String, BrowserSession>>,
    events: broadcast::Sender<EngineEvent>,
}

/// Electron-backed implementation of [`BrowserEngine`] for the local desktop host.
#[derive(Clone)]
pub struct ElectronBrowserEngine {
    inner: Arc<ElectronEngineInner>,
    poll_started: Arc<AtomicBool>,
}

impl ElectronBrowserEngine {
    pub fn new(bridge: ElectronBridge) -> Self {
        let (events, _) = broadcast::channel(512);
        Self {
            inner: Arc::new(ElectronEngineInner {
                bridge,
                sessions: StdMutex::new(HashMap::new()),
                events,
            }),
            poll_started: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn bridge(&self) -> ElectronBridge {
        self.inner.bridge.clone()
    }

    fn remember_session(&self, session: &BrowserSession) {
        self.inner
            .sessions
            .lock_or_recover()
            .insert(session.session_id.clone(), session.clone());
    }

    fn start_event_poll(&self) {
        if self.poll_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.poll_started.store(false, Ordering::Release);
            return;
        };
        let inner = Arc::clone(&self.inner);
        handle.spawn(async move {
            let mut since = 0u64;
            loop {
                tokio::time::sleep(Duration::from_millis(180)).await;
                if !inner.bridge.is_connected() {
                    continue;
                }
                let Ok(value) = inner.bridge.call("events", json!({ "since": since })).await else {
                    continue;
                };
                if let Some(next) = value.get("next_seq").and_then(Value::as_u64) {
                    since = since.max(next);
                }
                let Some(events) = value.get("events").and_then(Value::as_array) else {
                    continue;
                };
                for raw in events {
                    let kind = raw.get("type").and_then(Value::as_str).unwrap_or_default();
                    match kind {
                        "session_updated" => {
                            let Some(session_value) = raw.get("session") else {
                                continue;
                            };
                            let Ok(session) =
                                serde_json::from_value::<BrowserSession>(session_value.clone())
                            else {
                                continue;
                            };
                            inner
                                .sessions
                                .lock_or_recover()
                                .insert(session.session_id.clone(), session.clone());
                            let _ = inner.events.send(EngineEvent::SessionUpdated {
                                session_id: session.session_id.clone(),
                                space_id: session.space_id.clone(),
                                url: session.url.clone(),
                                title: session.title.clone(),
                                favicon_url: session.favicon_url.clone(),
                                loading: Some(session.loading),
                            });
                        }
                        "download_updated" => {
                            if let Some(download_value) = raw.get("download")
                                && !download_value.is_null()
                            {
                                // Download metadata is persisted by the Electron main
                                // download handler; event bridging will be expanded later.
                                let _ = download_value;
                            }
                        }
                        "network_entry" => {
                            let Some(entry_value) = raw.get("entry") else {
                                continue;
                            };
                            let Ok(entry) =
                                serde_json::from_value::<BrowserNetworkEntry>(entry_value.clone())
                            else {
                                continue;
                            };
                            let _ = inner.events.send(EngineEvent::NetworkEntry {
                                entry: Box::new(entry),
                            });
                        }
                        "console_entry" => {
                            let Some(entry_value) = raw.get("entry") else {
                                continue;
                            };
                            let Ok(entry) =
                                serde_json::from_value::<BrowserConsoleEntry>(entry_value.clone())
                            else {
                                continue;
                            };
                            let _ = inner.events.send(EngineEvent::ConsoleEntry(entry));
                        }
                        _ => {}
                    }
                }
            }
        });
    }
}

#[async_trait]
impl BrowserEngine for ElectronBrowserEngine {
    fn name(&self) -> &'static str {
        "electron"
    }

    fn capabilities(&self) -> BrowserCapabilities {
        BrowserCapabilities {
            supports_browser: true,
            browser_engine: "electron".to_owned(),
            supports_native_browser_window: true,
            supports_browser_screencast: false,
            supports_browser_downloads: true,
            supports_browser_devtools: false,
            supports_cft_download: false,
        }
    }

    async fn launch_space(
        &self,
        space: &BrowserSpace,
        _config: &BrowserLaunchConfig,
    ) -> BrowserResult<BrowserSpaceRuntime> {
        let value = serde_json::to_value(space)?;
        self.inner
            .bridge
            .call("ensureSpace", json!({ "space": value }))
            .await?;
        Ok(BrowserSpaceRuntime {
            space_id: space.space_id.clone(),
            engine: "electron".to_owned(),
            process_id: None,
            display_mode: space.display_mode,
            browser_version: Some("electron".to_owned()),
            native_window_available: true,
        })
    }

    async fn stop_space(&self, space_id: &str) -> BrowserResult<()> {
        self.inner
            .bridge
            .call("stopSpace", json!({ "spaceId": space_id }))
            .await?;
        Ok(())
    }

    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> BrowserResult<BrowserSession> {
        let session_id = format!("session-{}", uuid::Uuid::now_v7());
        let value = self
            .inner
            .bridge
            .call(
                "ensureSession",
                json!({
                    "session_id": session_id,
                    "space_id": space_id,
                    "thread_id": request.thread_id,
                    "url": request.url.clone().unwrap_or_else(|| "about:blank".to_owned()),
                }),
            )
            .await?;
        let session: BrowserSession =
            serde_json::from_value(value.get("session").cloned().unwrap_or(Value::Null))?;
        self.remember_session(&session);
        Ok(session)
    }

    async fn close_session(&self, session_id: &str) -> BrowserResult<()> {
        self.inner
            .bridge
            .call("closeSession", json!({ "sessionId": session_id }))
            .await?;
        self.inner.sessions.lock_or_recover().remove(session_id);
        Ok(())
    }

    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        policy: &BrowserPolicy,
    ) -> BrowserResult<NavigationOutcome> {
        let evaluation = crate::policy::PolicyEngine::new().evaluate_url(
            policy,
            &request.url,
            braid_protocol::browser::BrowserActionPermission::ExecuteUrl,
        );
        if evaluation.decision == PolicyDecision::Deny {
            return Err(BrowserError::PolicyDenied(
                evaluation
                    .reason
                    .clone()
                    .unwrap_or_else(|| "navigation denied by space policy".to_owned()),
            ));
        }
        let value = self
            .inner
            .bridge
            .call(
                "navigate",
                json!({ "sessionId": session_id, "request": { "url": request.url } }),
            )
            .await?;
        let session: BrowserSession =
            serde_json::from_value(value.get("session").cloned().unwrap_or(Value::Null))?;
        self.remember_session(&session);
        let navigation_error = value
            .get("navigation_error")
            .filter(|value| !value.is_null())
            .cloned()
            .map(serde_json::from_value::<BrowserNavigationError>)
            .transpose()?;
        Ok(NavigationOutcome {
            session: session.clone(),
            final_url: session.url.clone(),
            title: session.title.clone(),
            navigation_occurred: true,
            policy_decision: evaluation.decision,
            policy_rule_id: evaluation.rule_id,
            navigation_error,
        })
    }

    async fn set_space_policy(
        &self,
        _space_id: &str,
        _policy: &BrowserPolicy,
    ) -> BrowserResult<()> {
        Ok(())
    }

    async fn capture_snapshot(
        &self,
        session_id: &str,
        request: &BrowserSnapshotRequest,
    ) -> BrowserResult<BrowserSnapshot> {
        let value = self
            .inner
            .bridge
            .call(
                "snapshot",
                json!({ "sessionId": session_id, "request": request }),
            )
            .await?;
        let snapshot: BrowserSnapshot =
            serde_json::from_value(value.get("snapshot").cloned().unwrap_or(Value::Null))?;
        if let Some(info) = self.inner.sessions.lock_or_recover().get_mut(session_id) {
            info.last_snapshot_id = Some(snapshot.snapshot_id.clone());
            info.url = snapshot.url.clone();
            info.title = snapshot.title.clone();
            info.updated_at = braid_core::now_ms();
        }
        Ok(snapshot)
    }

    async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> BrowserResult<BrowserActResponse> {
        let value = self
            .inner
            .bridge
            .call(
                "act",
                json!({ "sessionId": session_id, "request": request }),
            )
            .await?;
        if let Some(session_value) = value.get("session")
            && !session_value.is_null()
            && let Ok(session) = serde_json::from_value::<BrowserSession>(session_value.clone())
        {
            self.remember_session(&session);
        }
        let response: BrowserActResponse = serde_json::from_value(value)?;
        Ok(response)
    }

    async fn respond_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        request: &BrowserPromptRespondRequest,
    ) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "respondPrompt",
                json!({ "sessionId": session_id, "promptId": prompt_id, "request": request }),
            )
            .await?;
        Ok(())
    }

    async fn restore_session(&self, session_id: &str, url: &str) -> BrowserResult<()> {
        let value = self
            .inner
            .bridge
            .call(
                "restoreSession",
                json!({ "sessionId": session_id, "url": url }),
            )
            .await?;
        if let Some(session_value) = value.get("session")
            && let Ok(session) = serde_json::from_value::<BrowserSession>(session_value.clone())
        {
            self.remember_session(&session);
        }
        Ok(())
    }

    async fn grab_hover(
        &self,
        session_id: &str,
        request: &BrowserGrabHoverRequest,
    ) -> BrowserResult<BrowserGrabHoverResponse> {
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab hover coordinates must be finite numbers".to_owned(),
            ));
        }
        let expression = build_grab_hover_script(request.x, request.y);
        let value = self
            .inner
            .bridge
            .call(
                "grabHover",
                json!({
                    "sessionId": session_id,
                    "x": request.x,
                    "y": request.y,
                    "expression": expression,
                }),
            )
            .await?;
        let raw = value.get("raw").and_then(Value::as_str).ok_or_else(|| {
            BrowserError::Cdp("grab hover script returned no serialized result".to_owned())
        })?;
        parse_grab_hover_result(raw)
    }

    async fn grab_element(
        &self,
        session_id: &str,
        request: &BrowserGrabRequest,
    ) -> BrowserResult<(BrowserGrabPayload, Option<Vec<u8>>)> {
        if !request.x.is_finite() || !request.y.is_finite() {
            return Err(BrowserError::InvalidRequest(
                "grab element coordinates must be finite numbers".to_owned(),
            ));
        }
        let expression = build_grab_element_script(request.x, request.y);
        let value = self
            .inner
            .bridge
            .call(
                "grabElement",
                json!({
                    "sessionId": session_id,
                    "x": request.x,
                    "y": request.y,
                    "expression": expression,
                    "includeScreenshot": request.include_screenshot,
                }),
            )
            .await?;
        let raw = value.get("raw").and_then(Value::as_str).ok_or_else(|| {
            BrowserError::Cdp("grab element script returned no serialized result".to_owned())
        })?;
        let (fallback_url, fallback_title): (String, String) = self
            .inner
            .sessions
            .lock_or_recover()
            .get(session_id)
            .map(|session| (session.url.clone(), session.title.clone()))
            .unwrap_or_default();
        let (payload, _clip) = parse_grab_element_result(raw, &fallback_url, &fallback_title)?;
        let png = if request.include_screenshot {
            let encoded = value
                .get("pngBase64")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if encoded.is_empty() {
                None
            } else {
                Some(
                    base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|error| {
                            BrowserError::Cdp(format!("decode grab element screenshot: {error}"))
                        })?,
                )
            }
        } else {
            None
        };
        Ok((payload, png))
    }

    async fn screenshot(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<BrowserScreenshotResponse> {
        let value = self
            .inner
            .bridge
            .call(
                "screenshot",
                json!({ "sessionId": session_id, "request": request }),
            )
            .await?;
        let response: BrowserScreenshotResponse = serde_json::from_value(value)?;
        Ok(response)
    }

    async fn screenshot_bytes(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        let response = self.screenshot(session_id, request).await?;
        let blob = self
            .inner
            .bridge
            .call("fetchScreenshot", json!({ "sha256": response.blob_sha256 }))
            .await?;
        let bytes = blob
            .get("base64")
            .and_then(Value::as_str)
            .map(|encoded| {
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|error| {
                        BrowserError::Internal(format!("decode screenshot blob: {error}"))
                    })
            })
            .transpose()?;
        Ok((response, bytes))
    }

    async fn set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        dpr_x100: Option<u32>,
        mobile: bool,
    ) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setViewport",
                json!({
                    "sessionId": session_id,
                    "request": {
                        "width": width,
                        "height": height,
                        "dpr_x100": dpr_x100,
                        "mobile": mobile,
                    }
                }),
            )
            .await?;
        Ok(())
    }

    async fn clear_viewport_override(&self, session_id: &str) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setViewport",
                json!({ "sessionId": session_id, "request": { "width": 0, "height": 0, "reset": true } }),
            )
            .await?;
        Ok(())
    }

    async fn set_touch_emulation(&self, _session_id: &str, _enabled: bool) -> BrowserResult<()> {
        Ok(())
    }

    async fn set_color_scheme(
        &self,
        session_id: &str,
        mode: BrowserAppearanceMode,
    ) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setAppearance",
                json!({ "sessionId": session_id, "request": { "mode": mode } }),
            )
            .await?;
        Ok(())
    }

    async fn set_user_agent(&self, session_id: &str, user_agent: &str) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setUserAgent",
                json!({ "sessionId": session_id, "userAgent": user_agent }),
            )
            .await?;
        Ok(())
    }

    async fn stop_loading(&self, session_id: &str) -> BrowserResult<()> {
        self.inner
            .bridge
            .call("stop", json!({ "sessionId": session_id }))
            .await?;
        Ok(())
    }

    async fn reload(&self, session_id: &str) -> BrowserResult<BrowserNavigateResponse> {
        self.reload_with_options(session_id, false).await
    }

    async fn reload_with_options(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> BrowserResult<BrowserNavigateResponse> {
        let value = self
            .inner
            .bridge
            .call(
                "reload",
                json!({ "sessionId": session_id, "ignoreCache": ignore_cache }),
            )
            .await?;
        Ok(serde_json::from_value::<BrowserNavigateResponse>(value)?)
    }

    async fn set_muted(&self, session_id: &str, muted: bool) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setMuted",
                json!({ "sessionId": session_id, "muted": muted }),
            )
            .await?;
        Ok(())
    }

    async fn set_download_behavior(&self, _space_id: &str, _directory: &Path) -> BrowserResult<()> {
        Ok(())
    }

    async fn start_screencast(
        &self,
        _session_id: &str,
        _config: &ScreencastConfig,
    ) -> BrowserResult<()> {
        Ok(())
    }

    async fn stop_screencast(&self, _session_id: &str) -> BrowserResult<()> {
        Ok(())
    }

    async fn open_native_window(&self, _session_id: &str) -> BrowserResult<()> {
        Ok(())
    }

    async fn open_native_window_with_bounds(
        &self,
        _session_id: &str,
        _bounds: Option<NativeWindowBounds>,
    ) -> BrowserResult<()> {
        Ok(())
    }

    fn subscribe_events(&self) -> Option<broadcast::Receiver<EngineEvent>> {
        self.start_event_poll();
        Some(self.inner.events.subscribe())
    }

    async fn find_in_page(
        &self,
        session_id: &str,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> BrowserResult<(u32, u32)> {
        let value = self
            .inner
            .bridge
            .call(
                "find",
                json!({
                    "sessionId": session_id,
                    "request": {
                        "text": text,
                        "forward": forward,
                        "find_next": find_next,
                    }
                }),
            )
            .await?;
        let matches = value
            .get("matches_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        let active = value
            .get("active_match_ordinal")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        Ok((matches, active))
    }

    async fn set_zoom(&self, session_id: &str, percent: u32) -> BrowserResult<()> {
        self.inner
            .bridge
            .call(
                "setZoom",
                json!({ "sessionId": session_id, "percent": percent }),
            )
            .await?;
        Ok(())
    }

    async fn navigation_state(&self, session_id: &str) -> BrowserResult<(bool, bool, u32)> {
        let value = self
            .inner
            .bridge
            .call("history", json!({ "sessionId": session_id }))
            .await?;
        Ok((
            value
                .get("can_go_back")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            value
                .get("can_go_forward")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            value
                .get("zoom_percent")
                .and_then(Value::as_u64)
                .unwrap_or(100) as u32,
        ))
    }

    async fn health(&self, _space_id: &str) -> BrowserResult<bool> {
        Ok(self.inner.bridge.is_connected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    type RecordedCalls = Arc<StdMutex<Vec<(String, Value)>>>;

    async fn spawn_mock_bridge<F>(
        responder: F,
    ) -> (ElectronBridge, RecordedCalls, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str, &Value) -> Value + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls: RecordedCalls = Arc::new(StdMutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        let responder = Arc::new(responder);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded);
                let responder = Arc::clone(&responder);
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&buffer[..header_end]).to_lowercase();
                    let content_length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while buffer.len() < header_end + content_length {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                    }
                    let end = (header_end + content_length).min(buffer.len());
                    let request: Value =
                        serde_json::from_slice(&buffer[header_end..end]).unwrap_or(Value::Null);
                    let method = request
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let params = request.get("params").cloned().unwrap_or(Value::Null);
                    recorded
                        .lock_or_recover()
                        .push((method.clone(), params.clone()));
                    let result = responder(&method, &params);
                    let body = json!({ "ok": true, "result": result }).to_string();
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        let bridge = ElectronBridge::new();
        bridge.set_endpoint(format!("http://{addr}/rpc"), "test-token");
        (bridge, calls, handle)
    }

    #[tokio::test]
    async fn grab_hover_delegates_expression_and_parses_found_response() {
        let raw = r#"{"found":true,"rect":{"x":1,"y":2,"width":30,"height":40},"tag_name":"BUTTON","role":"button"}"#;
        let (bridge, calls, handle) =
            spawn_mock_bridge(move |_method, _params| json!({ "raw": raw })).await;
        let engine = ElectronBrowserEngine::new(bridge);

        let response = engine
            .grab_hover("session-1", &BrowserGrabHoverRequest { x: 12.5, y: 34.0 })
            .await
            .unwrap();

        assert!(response.found);
        assert_eq!(response.tag_name.as_deref(), Some("button"));
        assert_eq!(
            response.rect,
            Some(braid_protocol::browser::BrowserGrabRect {
                x: 1.0,
                y: 2.0,
                width: 30.0,
                height: 40.0,
            })
        );

        let recorded = calls.lock_or_recover().clone();
        assert_eq!(recorded.len(), 1);
        let (method, params) = &recorded[0];
        assert_eq!(method, "grabHover");
        assert_eq!(
            params.get("sessionId").and_then(Value::as_str),
            Some("session-1")
        );
        assert_eq!(params.get("x").and_then(Value::as_f64), Some(12.5));
        assert_eq!(params.get("y").and_then(Value::as_f64), Some(34.0));
        let expression = params.get("expression").and_then(Value::as_str).unwrap();
        assert!(expression.contains("elementFromPoint"));
        handle.abort();
    }

    #[tokio::test]
    async fn grab_element_parses_payload_and_decodes_screenshot_png() {
        let raw = r##"{"found":true,"payload":{"url":"","title":"","tag_name":"BUTTON","selector":"#save","element_path":"main > button#save","text_snippet":"Save","html_snippet":"<button id=\"save\">Save</button>","css_classes":["btn"],"react_components":[],"computed_styles":{"display":"inline-flex"},"nearby_text":"Cancel | Save","rect":{"x":5,"y":6,"width":50,"height":20},"captured_at":123},"clip":{"x":5,"y":106,"width":50,"height":20}}"##;
        let screenshot = "iVBORw0KGgo=";
        let (bridge, calls, handle) = spawn_mock_bridge(
            move |_method, _params| json!({ "raw": raw, "pngBase64": screenshot }),
        )
        .await;
        let engine = ElectronBrowserEngine::new(bridge);
        engine.remember_session(&BrowserSession {
            session_id: "session-2".to_owned(),
            url: "https://fallback.test/page".to_owned(),
            title: "Fallback Title".to_owned(),
            ..BrowserSession::default()
        });

        let (payload, png) = engine
            .grab_element(
                "session-2",
                &BrowserGrabRequest {
                    x: 20.0,
                    y: 30.0,
                    include_screenshot: true,
                },
            )
            .await
            .unwrap();

        assert_eq!(payload.tag_name, "button");
        assert_eq!(payload.selector, "#save");
        assert_eq!(payload.url, "https://fallback.test/page");
        assert_eq!(payload.title, "Fallback Title");
        assert_eq!(payload.rect.x, 5.0);
        assert_eq!(payload.rect.y, 6.0);
        assert_eq!(payload.rect.width, 50.0);
        assert_eq!(payload.rect.height, 20.0);
        assert_eq!(
            png.as_deref(),
            Some(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a][..])
        );

        let recorded = calls.lock_or_recover().clone();
        assert_eq!(recorded.len(), 1);
        let (method, params) = &recorded[0];
        assert_eq!(method, "grabElement");
        assert_eq!(
            params.get("sessionId").and_then(Value::as_str),
            Some("session-2")
        );
        assert_eq!(
            params.get("includeScreenshot").and_then(Value::as_bool),
            Some(true)
        );
        let expression = params.get("expression").and_then(Value::as_str).unwrap();
        assert!(expression.contains("elementFromPoint"));
        handle.abort();
    }

    #[tokio::test]
    async fn act_remembers_the_session_returned_by_the_bridge() {
        let (bridge, _calls, handle) = spawn_mock_bridge(|method, _params| match method {
            "act" => json!({
                "action": {
                    "action_id": "action-1",
                    "session_id": "session-act",
                    "action_kind": "click",
                    "result_status": "ok",
                    "host_facts": {
                        "facts": ["clicked at 1,2"],
                        "final_url": "https://example.test/next"
                    }
                },
                "snapshot": null,
                "effects": {
                    "url": "https://example.test/next",
                    "title": "Next Page",
                    "console_errors": [],
                    "new_downloads": [],
                    "settled": true
                },
                "session": {
                    "session_id": "session-act",
                    "space_id": "space-1",
                    "url": "https://example.test/next",
                    "title": "Next Page",
                    "loading": false,
                    "status": "active"
                }
            }),
            _ => json!({}),
        })
        .await;
        let engine = ElectronBrowserEngine::new(bridge);
        let response = engine
            .act(
                "session-act",
                &BrowserActRequest {
                    kind: braid_protocol::browser::BrowserActionKind::Click,
                    x: Some(1.0),
                    y: Some(2.0),
                    ..BrowserActRequest::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            response.action.host_facts.final_url.as_deref(),
            Some("https://example.test/next")
        );
        assert_eq!(
            response
                .effects
                .as_ref()
                .map(|effects| effects.title.as_str()),
            Some("Next Page")
        );
        let remembered = engine
            .inner
            .sessions
            .lock_or_recover()
            .get("session-act")
            .cloned()
            .expect("session remembered from act response");
        assert_eq!(remembered.url, "https://example.test/next");
        assert_eq!(remembered.title, "Next Page");
        assert!(!remembered.loading);
        handle.abort();
    }

    #[tokio::test]
    async fn event_poll_surfaces_network_and_console_entries() {
        let (bridge, _calls, handle) = spawn_mock_bridge(|method, params| match method {
            "events" => {
                let since = params.get("since").and_then(Value::as_u64).unwrap_or(0);
                if since == 0 {
                    json!({
                        "next_seq": 2,
                        "events": [
                            {
                                "type": "network_entry",
                                "entry": {
                                    "request_id": "req-1",
                                    "session_id": "session-net",
                                    "url": "https://example.test/api",
                                    "method": "POST",
                                    "resource_type": "XHR",
                                    "status": null,
                                    "failed": true,
                                    "failure_reason": "net::ERR_CONNECTION_REFUSED",
                                    "started_at": 10
                                }
                            },
                            {
                                "type": "console_entry",
                                "entry": {
                                    "entry_id": "console-1",
                                    "session_id": "session-net",
                                    "level": "error",
                                    "text": "TypeError: boom",
                                    "timestamp": 11
                                }
                            }
                        ]
                    })
                } else {
                    json!({ "next_seq": 2, "events": [] })
                }
            }
            _ => json!({}),
        })
        .await;
        let engine = ElectronBrowserEngine::new(bridge);
        let mut events = engine.subscribe_events().expect("event subscription");
        let mut network = None;
        let mut console = None;
        tokio::time::timeout(Duration::from_secs(3), async {
            while network.is_none() || console.is_none() {
                match events.recv().await {
                    Ok(EngineEvent::NetworkEntry { entry }) => network = Some(*entry),
                    Ok(EngineEvent::ConsoleEntry(entry)) => console = Some(entry),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        })
        .await
        .expect("network and console events must arrive through the event poll");
        let network = network.expect("network entry");
        assert!(network.failed);
        assert_eq!(network.url, "https://example.test/api");
        assert_eq!(
            network.failure_reason.as_deref(),
            Some("net::ERR_CONNECTION_REFUSED")
        );
        let console = console.expect("console entry");
        assert_eq!(console.text, "TypeError: boom");
        assert_eq!(
            console.level,
            braid_protocol::browser::BrowserConsoleLevel::Error
        );
        handle.abort();
    }
}
