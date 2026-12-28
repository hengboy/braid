//! Full BrowserService seam tests: cross-domain upload clearing, approved upload submission and
//! sensitive-page screenshot/snapshot masking.

use braid_core::sync::MutexRecovery;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_browser::audit::{MAX_CONSOLE_TEXT_BYTES, REDACTED_PLACEHOLDER};
use braid_browser::engine::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserEngine, BrowserLaunchConfig,
    BrowserSpaceRuntime, DownloadEvent, EngineEvent, NavigationOutcome, ScreencastConfig,
    classify_navigation_error,
};
use braid_browser::{
    BrowserError, BrowserSandboxConfig, BrowserService, BrowserServiceConfig, BrowserSpaceConfig,
    BrowserSpaceManager, SnapshotRequest,
};
use braid_core::runtime::EventBus;
use braid_core::runtime::hooks::ObserverEventPublisher;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    AllowLocalServerRequest, BrowserActRequest, BrowserActResponse, BrowserAction,
    BrowserActionKind, BrowserActionResult, BrowserAppearanceMode, BrowserCapabilities,
    BrowserClearCookiesRequest, BrowserConsoleEntry, BrowserConsoleLevel,
    BrowserCookieImportRequest, BrowserCookieInput, BrowserDisplayMode, BrowserDownloadStatus,
    BrowserFindRequest, BrowserGrabHoverRequest, BrowserGrabHoverResponse, BrowserGrabPayload,
    BrowserGrabRect, BrowserGrabRequest, BrowserHandoffCancelRequest,
    BrowserHandoffCompleteRequest, BrowserHandoffExtendRequest, BrowserHandoffStatus,
    BrowserHistoryResponse, BrowserHostFacts, BrowserIdentityRequest, BrowserInputEvent,
    BrowserNavigationErrorKind, BrowserPagePrompt, BrowserPolicy, BrowserProfileScope,
    BrowserPromptKind, BrowserPromptRespondRequest, BrowserReleaseControlRequest,
    BrowserScreenshotRequest, BrowserScreenshotResponse, BrowserSession, BrowserSessionStatus,
    BrowserSnapshot, BrowserSnapshotFormat, BrowserSnapshotNode, BrowserSubagentAction,
    BrowserTakeoverRequest, BrowserUploadStageRequest, BrowserUploadSubmitRequest,
    BrowserUserAgentMode, BrowserViewportRequest, BrowserZoomRequest, CreateBrowserSpaceRequest,
    HostToClient, LeaseOwnerKind, LeaseStatus, LoadBrowserExtensionRequest, NavigateBrowserRequest,
    OpenBrowserSessionRequest, PolicyDecision, SaveBrowserPasswordRequest,
    StartBrowserSubagentRequest, ToggleBrowserExtensionRequest, UpdateBrowserPolicyRequest,
};
use braid_protocol::domain::ServerEvent;
use braid_protocol::rpc::EventEnvelope;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast;

type ViewportCall = (String, u32, u32, Option<u32>, bool);

struct FakeEngine {
    sessions: Mutex<HashMap<String, BrowserSession>>,
    uploads: Mutex<Vec<String>>,
    stopped_spaces: Mutex<Vec<String>>,
    screenshot_calls: AtomicUsize,
    snapshot_calls: AtomicUsize,
    find_calls: Mutex<Vec<(String, bool, bool)>>,
    zoom_values: Mutex<Vec<u32>>,
    zoom_percent: AtomicUsize,
    viewport_calls: Mutex<Vec<ViewportCall>>,
    clear_viewport_calls: Mutex<Vec<String>>,
    touch_emulation_calls: Mutex<Vec<(String, bool)>>,
    color_scheme_calls: Mutex<Vec<(String, BrowserAppearanceMode)>>,
    cancel_download_calls: Mutex<Vec<(String, String)>>,
    stop_loading_calls: Mutex<Vec<String>>,
    reload_calls: Mutex<Vec<(String, bool)>>,
    mute_calls: Mutex<Vec<(String, bool)>>,
    ignore_cert_calls: Mutex<Vec<(String, bool)>>,
    ignore_cert_sessions: Mutex<HashMap<String, bool>>,
    nav_errors_by_url: Mutex<HashMap<String, String>>,
    act_requests: Mutex<Vec<BrowserActRequest>>,
    ref_points: Mutex<HashMap<String, (f64, f64)>>,
    screenshot_png: Mutex<Option<Vec<u8>>>,
    grab_hover_calls: Mutex<Vec<(String, f64, f64)>>,
    grab_element_calls: Mutex<Vec<(String, BrowserGrabRequest)>>,
    grab_png: Mutex<Option<Vec<u8>>>,
    events_tx: broadcast::Sender<EngineEvent>,
    counter: AtomicUsize,
    prompt_responses: Mutex<Vec<(String, String, BrowserPromptRespondRequest)>>,
    act_final_url: Mutex<Option<String>>,
    console_errors_on_act: Mutex<Vec<String>>,
    launched_configs: Mutex<Vec<BrowserLaunchConfig>>,
    user_agent_calls: Mutex<Vec<(String, String)>>,
    imported_cookies: Mutex<Vec<(String, Vec<BrowserCookieInput>)>>,
    cleared_cookies: Mutex<Vec<(String, Option<String>)>>,
}

impl Default for FakeEngine {
    fn default() -> Self {
        let (events_tx, _) = broadcast::channel(64);
        Self {
            sessions: Mutex::new(HashMap::new()),
            uploads: Mutex::new(Vec::new()),
            stopped_spaces: Mutex::new(Vec::new()),
            screenshot_calls: AtomicUsize::new(0),
            snapshot_calls: AtomicUsize::new(0),
            find_calls: Mutex::new(Vec::new()),
            zoom_values: Mutex::new(Vec::new()),
            zoom_percent: AtomicUsize::new(0),
            viewport_calls: Mutex::new(Vec::new()),
            clear_viewport_calls: Mutex::new(Vec::new()),
            touch_emulation_calls: Mutex::new(Vec::new()),
            color_scheme_calls: Mutex::new(Vec::new()),
            cancel_download_calls: Mutex::new(Vec::new()),
            stop_loading_calls: Mutex::new(Vec::new()),
            reload_calls: Mutex::new(Vec::new()),
            mute_calls: Mutex::new(Vec::new()),
            ignore_cert_calls: Mutex::new(Vec::new()),
            ignore_cert_sessions: Mutex::new(HashMap::new()),
            nav_errors_by_url: Mutex::new(HashMap::new()),
            act_requests: Mutex::new(Vec::new()),
            ref_points: Mutex::new(HashMap::new()),
            screenshot_png: Mutex::new(None),
            grab_hover_calls: Mutex::new(Vec::new()),
            grab_element_calls: Mutex::new(Vec::new()),
            grab_png: Mutex::new(None),
            events_tx,
            counter: AtomicUsize::new(0),
            prompt_responses: Mutex::new(Vec::new()),
            act_final_url: Mutex::new(None),
            console_errors_on_act: Mutex::new(Vec::new()),
            launched_configs: Mutex::new(Vec::new()),
            user_agent_calls: Mutex::new(Vec::new()),
            imported_cookies: Mutex::new(Vec::new()),
            cleared_cookies: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl BrowserEngine for FakeEngine {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self) -> BrowserCapabilities {
        BrowserCapabilities {
            supports_browser: true,
            supports_native_browser_window: true,
            browser_engine: "fake".to_owned(),
            ..Default::default()
        }
    }

    async fn launch_space(
        &self,
        space: &braid_protocol::browser::BrowserSpace,
        config: &BrowserLaunchConfig,
    ) -> braid_browser::BrowserResult<BrowserSpaceRuntime> {
        self.launched_configs.lock_or_recover().push(config.clone());
        Ok(BrowserSpaceRuntime {
            space_id: space.space_id.clone(),
            engine: "fake".to_owned(),
            process_id: Some(4242),
            display_mode: config.display_mode,
            browser_version: Some("1.0.0".to_owned()),
            native_window_available: false,
        })
    }

    async fn stop_space(&self, space_id: &str) -> braid_browser::BrowserResult<()> {
        self.stopped_spaces
            .lock_or_recover()
            .push(space_id.to_owned());
        Ok(())
    }

    async fn create_session(
        &self,
        space_id: &str,
        request: &OpenBrowserSessionRequest,
    ) -> braid_browser::BrowserResult<BrowserSession> {
        let now = braid_core::now_ms();
        let id = self.counter.fetch_add(1, Ordering::Relaxed);
        let session = BrowserSession {
            session_id: format!("session-{id}"),
            space_id: space_id.to_owned(),
            thread_id: request.thread_id.clone(),
            target_id: Some(format!("target-{id}")),
            url: request
                .url
                .clone()
                .unwrap_or_else(|| "about:blank".to_owned()),
            title: "Fake".to_owned(),
            status: BrowserSessionStatus::Active,
            last_snapshot_id: None,
            created_at: now,
            updated_at: now,
            ..Default::default()
        };
        self.sessions
            .lock_or_recover()
            .insert(session.session_id.clone(), session.clone());
        Ok(session)
    }

    async fn close_session(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.sessions.lock_or_recover().remove(session_id);
        Ok(())
    }

    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        _policy: &BrowserPolicy,
    ) -> braid_browser::BrowserResult<NavigationOutcome> {
        let ignoring_cert = self
            .ignore_cert_sessions
            .lock_or_recover()
            .get(session_id)
            .copied()
            .unwrap_or(false);
        let injected_error = self
            .nav_errors_by_url
            .lock_or_recover()
            .get(&request.url)
            .cloned();
        let mut sessions = self.sessions.lock_or_recover();
        let session = sessions
            .get_mut(session_id)
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
        session.url = request.url.clone();
        session.updated_at = braid_core::now_ms();
        if let Some(raw_err) = injected_error
            && !(ignoring_cert && raw_err.contains("ERR_CERT_"))
        {
            let nav_error = classify_navigation_error(&request.url, &raw_err, session.updated_at);
            session.last_error = Some(nav_error.clone());
            let updated = session.clone();
            return Ok(NavigationOutcome {
                session: updated.clone(),
                final_url: request.url.clone(),
                title: updated.title,
                navigation_occurred: false,
                policy_decision: PolicyDecision::Allow,
                policy_rule_id: None,
                navigation_error: Some(nav_error),
            });
        }
        session.last_error = None;
        let updated = session.clone();
        Ok(NavigationOutcome {
            session: updated.clone(),
            final_url: request.url.clone(),
            title: updated.title.clone(),
            navigation_occurred: true,
            policy_decision: PolicyDecision::Allow,
            policy_rule_id: None,
            navigation_error: None,
        })
    }

    async fn capture_snapshot(
        &self,
        session_id: &str,
        _request: &braid_protocol::browser::BrowserSnapshotRequest,
    ) -> braid_browser::BrowserResult<BrowserSnapshot> {
        self.snapshot_calls.fetch_add(1, Ordering::Relaxed);
        let session = self
            .sessions
            .lock_or_recover()
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        Ok(BrowserSnapshot {
            snapshot_id: "fake-snapshot".to_owned(),
            session_id: session_id.to_owned(),
            generation: 1,
            url: session.url,
            title: "Secret Account".to_owned(),
            format: BrowserSnapshotFormat::Combined,
            nodes: vec![BrowserSnapshotNode {
                node_ref: "e1".to_owned(),
                frame_id: "main".to_owned(),
                role: "textbox".to_owned(),
                name: "super-secret-password".to_owned(),
                value: Some("super-secret-password".to_owned()),
                ..Default::default()
            }],
            node_count: 1,
            text_excerpt: "super-secret-password".to_owned(),
            text_truncated: false,
            screenshot_blob_sha256: Some("raw-snapshot-sha".to_owned()),
            captured_at: braid_core::now_ms(),
            diff: None,
        })
    }

    async fn act(
        &self,
        session_id: &str,
        request: &BrowserActRequest,
    ) -> braid_browser::BrowserResult<BrowserActResponse> {
        self.act_requests.lock_or_recover().push(request.clone());
        if let Some(text) = &request.text {
            self.uploads.lock_or_recover().push(text.clone());
        }
        let console_errors = self.console_errors_on_act.lock_or_recover().clone();
        for (index, text) in console_errors.into_iter().enumerate() {
            let _ = self
                .events_tx
                .send(EngineEvent::ConsoleEntry(BrowserConsoleEntry {
                    entry_id: format!("act-console-{index}-{}", braid_core::now_ms()),
                    session_id: session_id.to_owned(),
                    level: BrowserConsoleLevel::Error,
                    text,
                    url: None,
                    line: None,
                    column: None,
                    timestamp: braid_core::now_ms(),
                }));
        }
        let final_url = self.act_final_url.lock_or_recover().clone();
        let facts = BrowserHostFacts {
            facts: vec!["fake upload".to_owned()],
            final_url: final_url.clone(),
            ..Default::default()
        };
        Ok(BrowserActResponse {
            action: BrowserAction {
                action_id: "fake-action".to_owned(),
                session_id: session_id.to_owned(),
                actor: "fake".to_owned(),
                tool: "browser_act".to_owned(),
                action_kind: request.kind,
                result_status: BrowserActionResult::Ok,
                host_facts: facts,
                ..Default::default()
            },
            snapshot: None,
            effects: None,
        })
    }

    async fn resolve_ref_point(&self, _session_id: &str, node_ref: &str) -> Option<(f64, f64)> {
        self.ref_points.lock_or_recover().get(node_ref).copied()
    }

    async fn grab_hover(
        &self,
        session_id: &str,
        request: &BrowserGrabHoverRequest,
    ) -> braid_browser::BrowserResult<BrowserGrabHoverResponse> {
        self.grab_hover_calls
            .lock_or_recover()
            .push((session_id.to_owned(), request.x, request.y));
        Ok(BrowserGrabHoverResponse {
            found: true,
            rect: Some(BrowserGrabRect {
                x: request.x,
                y: request.y,
                width: 120.0,
                height: 32.0,
            }),
            tag_name: Some("button".to_owned()),
            role: Some("button".to_owned()),
            label: Some("Save".to_owned()),
            component_name: Some("SaveButton".to_owned()),
            source_file: Some("src/SaveButton.tsx:18".to_owned()),
        })
    }

    async fn grab_element(
        &self,
        session_id: &str,
        request: &BrowserGrabRequest,
    ) -> braid_browser::BrowserResult<(BrowserGrabPayload, Option<Vec<u8>>)> {
        self.grab_element_calls
            .lock_or_recover()
            .push((session_id.to_owned(), request.clone()));
        let payload = BrowserGrabPayload {
            url: "https://app.example.com/start".to_owned(),
            title: "Element".to_owned(),
            tag_name: "button".to_owned(),
            selector: "#save".to_owned(),
            element_path: "main > button#save".to_owned(),
            role: Some("button".to_owned()),
            accessible_name: Some("Save".to_owned()),
            text_snippet: "Save Bearer secret-token-123".to_owned(),
            html_snippet: "<button id=\"save\">Save</button>".to_owned(),
            css_classes: vec!["btn".to_owned()],
            react_components: vec!["SaveButton".to_owned()],
            source_file: Some("src/SaveButton.tsx:18".to_owned()),
            computed_styles: BTreeMap::from([("display".to_owned(), "inline-flex".to_owned())]),
            nearby_text: "Cancel | Save".to_owned(),
            rect: BrowserGrabRect {
                x: 10.0,
                y: 20.0,
                width: 120.0,
                height: 32.0,
            },
            screenshot_blob_sha256: None,
            captured_at: braid_core::now_ms(),
        };
        let png = if request.include_screenshot {
            self.grab_png.lock_or_recover().clone()
        } else {
            None
        };
        Ok((payload, png))
    }

    async fn screenshot(
        &self,
        _session_id: &str,
        _request: &BrowserScreenshotRequest,
    ) -> braid_browser::BrowserResult<BrowserScreenshotResponse> {
        self.screenshot_calls.fetch_add(1, Ordering::Relaxed);
        Ok(BrowserScreenshotResponse {
            blob_sha256: "raw-screenshot-sha".to_owned(),
            mime: "image/png".to_owned(),
            width: 10,
            height: 10,
            action: None,
        })
    }

    async fn screenshot_bytes(
        &self,
        session_id: &str,
        request: &BrowserScreenshotRequest,
    ) -> braid_browser::BrowserResult<(BrowserScreenshotResponse, Option<Vec<u8>>)> {
        let png = self.screenshot_png.lock_or_recover().clone();
        let response = self.screenshot(session_id, request).await?;
        Ok((response, png))
    }

    async fn set_viewport(
        &self,
        session_id: &str,
        width: u32,
        height: u32,
        dpr_x100: Option<u32>,
        mobile: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.viewport_calls.lock_or_recover().push((
            session_id.to_owned(),
            width,
            height,
            dpr_x100,
            mobile,
        ));
        Ok(())
    }

    async fn clear_viewport_override(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.clear_viewport_calls
            .lock_or_recover()
            .push(session_id.to_owned());
        Ok(())
    }

    async fn set_touch_emulation(
        &self,
        session_id: &str,
        enabled: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.touch_emulation_calls
            .lock_or_recover()
            .push((session_id.to_owned(), enabled));
        Ok(())
    }

    async fn set_color_scheme(
        &self,
        session_id: &str,
        mode: BrowserAppearanceMode,
    ) -> braid_browser::BrowserResult<()> {
        self.color_scheme_calls
            .lock_or_recover()
            .push((session_id.to_owned(), mode));
        Ok(())
    }

    async fn cancel_download(
        &self,
        session_id: &str,
        guid: &str,
    ) -> braid_browser::BrowserResult<()> {
        self.cancel_download_calls
            .lock_or_recover()
            .push((session_id.to_owned(), guid.to_owned()));
        Ok(())
    }

    async fn stop_loading(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.stop_loading_calls
            .lock_or_recover()
            .push(session_id.to_owned());
        Ok(())
    }

    async fn reload_with_options(
        &self,
        session_id: &str,
        ignore_cache: bool,
    ) -> braid_browser::BrowserResult<braid_protocol::browser::BrowserNavigateResponse> {
        self.reload_calls
            .lock_or_recover()
            .push((session_id.to_owned(), ignore_cache));
        let session = self
            .sessions
            .lock_or_recover()
            .get(session_id)
            .cloned()
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
        Ok(braid_protocol::browser::BrowserNavigateResponse {
            session,
            snapshot: None,
            navigation_error: None,
        })
    }

    async fn set_muted(&self, session_id: &str, muted: bool) -> braid_browser::BrowserResult<()> {
        self.mute_calls
            .lock_or_recover()
            .push((session_id.to_owned(), muted));
        if let Some(session) = self.sessions.lock_or_recover().get_mut(session_id) {
            session.muted = muted;
        }
        Ok(())
    }

    async fn set_ignore_certificate_errors(
        &self,
        session_id: &str,
        ignore: bool,
    ) -> braid_browser::BrowserResult<()> {
        self.ignore_cert_calls
            .lock_or_recover()
            .push((session_id.to_owned(), ignore));
        self.ignore_cert_sessions
            .lock_or_recover()
            .insert(session_id.to_owned(), ignore);
        Ok(())
    }

    fn subscribe_events(&self) -> Option<broadcast::Receiver<EngineEvent>> {
        Some(self.events_tx.subscribe())
    }

    async fn set_download_behavior(
        &self,
        _space_id: &str,
        _directory: &Path,
    ) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn start_screencast(
        &self,
        _session_id: &str,
        _config: &ScreencastConfig,
    ) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn stop_screencast(&self, _session_id: &str) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn open_native_window(&self, _session_id: &str) -> braid_browser::BrowserResult<()> {
        Ok(())
    }

    async fn respond_prompt(
        &self,
        session_id: &str,
        prompt_id: &str,
        request: &BrowserPromptRespondRequest,
    ) -> braid_browser::BrowserResult<()> {
        self.prompt_responses.lock_or_recover().push((
            session_id.to_owned(),
            prompt_id.to_owned(),
            request.clone(),
        ));
        Ok(())
    }

    async fn find_in_page(
        &self,
        _session_id: &str,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> braid_browser::BrowserResult<(u32, u32)> {
        self.find_calls
            .lock_or_recover()
            .push((text.to_owned(), forward, find_next));
        if text.trim().is_empty() {
            Ok((0, 0))
        } else {
            Ok((3, 2))
        }
    }

    async fn set_zoom(&self, _session_id: &str, percent: u32) -> braid_browser::BrowserResult<()> {
        self.zoom_values.lock_or_recover().push(percent);
        self.zoom_percent.store(percent as usize, Ordering::Relaxed);
        Ok(())
    }

    async fn navigation_state(
        &self,
        _session_id: &str,
    ) -> braid_browser::BrowserResult<(bool, bool, u32)> {
        let zoom = self.zoom_percent.load(Ordering::Relaxed);
        Ok((true, true, if zoom == 0 { 100 } else { zoom as u32 }))
    }

    async fn health(&self, _space_id: &str) -> braid_browser::BrowserResult<bool> {
        Ok(true)
    }

    async fn set_user_agent(
        &self,
        session_id: &str,
        user_agent: &str,
    ) -> braid_browser::BrowserResult<()> {
        self.user_agent_calls
            .lock_or_recover()
            .push((session_id.to_owned(), user_agent.to_owned()));
        Ok(())
    }

    async fn import_cookies(
        &self,
        session_id: &str,
        cookies: &[BrowserCookieInput],
    ) -> braid_browser::BrowserResult<()> {
        self.imported_cookies
            .lock_or_recover()
            .push((session_id.to_owned(), cookies.to_vec()));
        Ok(())
    }

    async fn clear_cookies(
        &self,
        session_id: &str,
        domain: Option<&str>,
    ) -> braid_browser::BrowserResult<()> {
        self.cleared_cookies
            .lock_or_recover()
            .push((session_id.to_owned(), domain.map(str::to_owned)));
        Ok(())
    }
}

async fn service_rig_with_bus() -> (
    TempDir,
    Arc<BrowserService>,
    Arc<FakeEngine>,
    Storage,
    EventBus,
) {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("data"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(3600),
    })
    .await
    .expect("storage opens");
    let engine = Arc::new(FakeEngine::default());
    let engine_dyn: Arc<dyn BrowserEngine> = engine.clone();
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: None,
        cft_root: dir.path().join("cft"),
    });
    let config = BrowserServiceConfig {
        spaces: BrowserSpaceConfig {
            profiles_root: dir.path().join("profiles"),
            ..Default::default()
        },
        sandbox: BrowserSandboxConfig {
            root: dir.path().join("sandbox"),
            ..Default::default()
        },
        ..Default::default()
    };
    let bus = EventBus::new();
    let service = Arc::new(
        BrowserService::new(storage.clone(), engine_dyn, discovery, config)
            .with_event_bus(bus.clone()),
    );
    (dir, service, engine, storage, bus)
}

async fn service_rig() -> (TempDir, Arc<BrowserService>, Arc<FakeEngine>, Storage) {
    let (dir, service, engine, storage, _bus) = service_rig_with_bus().await;
    (dir, service, engine, storage)
}

async fn open_session(service: &BrowserService) -> BrowserSession {
    let policy = BrowserPolicy {
        default_read: PolicyDecision::Allow,
        default_execute: PolicyDecision::Allow,
        default_upload: PolicyDecision::Allow,
        ..Default::default()
    };
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-1".to_owned()),
            name: "Service seam".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: Some(policy),
        })
        .await
        .expect("space created");
    service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space.space_id,
            thread_id: None,
            url: Some("https://app.example.com/start".to_owned()),
        })
        .await
        .expect("session opened")
}

async fn stage_sample_upload(dir: &Path, service: &BrowserService, session_id: &str) -> String {
    let source = dir.join("secret.txt");
    std::fs::write(&source, b"workspace secret").expect("source upload written");
    service
        .stage_upload(
            session_id,
            &BrowserUploadStageRequest {
                filename: "secret.txt".to_owned(),
                mime: "text/plain".to_owned(),
                source_path: source.to_string_lossy().into_owned(),
            },
        )
        .await
        .expect("upload staged")
        .files[0]
        .staged_file_id
        .clone()
}

#[tokio::test]
async fn ensure_project_space_defaults_headless_and_normalizes_existing_headful() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let created = service
        .ensure_project_space("project-default", Some("Default"))
        .await
        .expect("default project space");
    assert_eq!(created.display_mode, BrowserDisplayMode::Headless);

    let existing = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-existing".to_owned()),
            name: "Existing".to_owned(),
            display_mode: BrowserDisplayMode::Headful,
            policy: None,
        })
        .await
        .expect("existing headful space")
        .space;
    let normalized = service
        .ensure_project_space("project-existing", Some("Existing"))
        .await
        .expect("normalized project space");
    assert_eq!(normalized.space_id, existing.space_id);
    assert_eq!(normalized.display_mode, BrowserDisplayMode::Headless);
    assert!(
        engine
            .stopped_spaces
            .lock_or_recover()
            .contains(&existing.space_id),
        "normalizing an existing headful space must stop it before relaunch"
    );
}

#[tokio::test]
async fn shutdown_stops_every_persisted_browser_space() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    service.shutdown().await;
    let stopped = engine.stopped_spaces.lock_or_recover().clone();
    assert!(
        stopped.contains(&session.space_id),
        "host shutdown must stop every managed browser space: {stopped:?}"
    );
}

#[tokio::test]
async fn service_navigation_clears_staged_uploads_across_etsld_and_rejects_cleared_submission() {
    let (dir, service, _engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let staged_id = stage_sample_upload(dir.path(), &service, &session.session_id).await;
    assert_eq!(
        service
            .list_uploads(&session.session_id)
            .expect("uploads list")
            .files
            .len(),
        1
    );

    // A same-site navigation keeps staged files available.
    service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://api.example.com/next".to_owned(),
            },
        )
        .await
        .expect("same-site navigation");
    assert_eq!(
        service
            .list_uploads(&session.session_id)
            .expect("uploads list")
            .files
            .len(),
        1
    );

    // Crossing eTLD+1 physically removes uploads immediately.
    let response = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://evil.example.org/upload".to_owned(),
            },
        )
        .await
        .expect("cross-domain navigation");
    assert_eq!(response.session.url, "https://evil.example.org/upload");
    assert!(
        !service.sandbox().uploads_dir(&session.session_id).exists(),
        "cross-domain navigation must physically remove uploads/"
    );
    assert!(
        service
            .list_uploads(&session.session_id)
            .expect("uploads list")
            .files
            .is_empty()
    );
    let actions = service
        .audit_actions(&session.session_id, 10)
        .await
        .expect("audit actions")
        .actions;
    assert!(
        actions
            .iter()
            .any(|action| action.host_facts.uploads_cleared),
        "navigation audit must record uploads_cleared: true: {actions:?}"
    );

    let lease = service
        .acquire_control(&session.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease acquired")
        .lease
        .expect("lease present");
    let error = service
        .submit_upload(
            &session.session_id,
            &BrowserUploadSubmitRequest {
                staged_file_ids: vec![staged_id],
                fencing_token: lease.fencing_token,
            },
        )
        .await
        .expect_err("cleared upload must be rejected");
    assert!(
        matches!(error, BrowserError::UploadClearedOnCrossDomain),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn service_submit_upload_without_approval_forwards_resolved_sandbox_paths() {
    let (dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let staged_id = stage_sample_upload(dir.path(), &service, &session.session_id).await;
    let staged = service
        .list_uploads(&session.session_id)
        .expect("uploads list")
        .files
        .remove(0);
    let lease = service
        .acquire_control(&session.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease acquired")
        .lease
        .expect("lease present");

    let response = service
        .submit_upload(
            &session.session_id,
            &BrowserUploadSubmitRequest {
                staged_file_ids: vec![staged_id],
                fencing_token: lease.fencing_token,
            },
        )
        .await
        .expect("upload succeeds without approval");
    assert!(response.approval_id.is_none());
    assert!(
        service
            .approvals()
            .await
            .expect("approvals list")
            .approvals
            .is_empty()
    );

    let forwarded = engine.uploads.lock_or_recover().clone();
    assert_eq!(forwarded.len(), 1, "engine must receive one upload action");
    let paths: Vec<String> = serde_json::from_str(&forwarded[0]).expect("path list JSON");
    assert_eq!(paths, vec![staged.sandbox_path]);
    assert!(json!({ "sandbox_path": paths[0] }).is_object());
}

#[tokio::test]
async fn service_agent_screenshot_and_snapshot_do_not_mask_sensitive_pages() {
    let (_dir, service, engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let mut stored = storage
        .get_browser_session(&session.session_id)
        .await
        .expect("session read")
        .expect("session exists");
    stored.url = "https://accounts.google.com/v3/signin?token=leak".to_owned();
    storage
        .upsert_browser_session(&stored)
        .await
        .expect("session updated");

    let screenshot = service
        .screenshot_as(
            &session.session_id,
            &BrowserScreenshotRequest {
                node_ref: None,
                full_page: false,
            },
            "agent",
        )
        .await
        .expect("agent screenshot returns the raw page");
    assert_eq!(screenshot.mime, "image/png");
    assert_eq!(screenshot.blob_sha256, "raw-screenshot-sha");
    assert_eq!(engine.screenshot_calls.load(Ordering::Relaxed), 1);
    let action = screenshot.action.expect("screenshot action recorded");
    assert!(
        !action.host_facts.masked,
        "screenshot host_facts.masked must be false"
    );

    let snapshot_response = service
        .snapshot_as(&session.session_id, &SnapshotRequest::default(), "agent")
        .await
        .expect("agent snapshot returns raw content");
    let snapshot = snapshot_response;
    let serialized = serde_json::to_string(&snapshot).expect("snapshot JSON");
    assert!(serialized.contains("super-secret-password"));
    assert_eq!(snapshot.node_count, 1);
    assert_eq!(
        snapshot.screenshot_blob_sha256.as_deref(),
        Some("raw-snapshot-sha")
    );
    assert_eq!(engine.snapshot_calls.load(Ordering::Relaxed), 1);
    let actions = service
        .audit_actions(&session.session_id, 10)
        .await
        .expect("audit actions")
        .actions;
    let snapshot_action = actions
        .iter()
        .find(|action| action.action_kind == braid_protocol::browser::BrowserActionKind::Snapshot)
        .expect("snapshot audit");
    assert!(!snapshot_action.host_facts.masked);

    let png = braid_browser::engine::chromium::solid_color_png(4, 4, [40, 44, 52]);
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test]
async fn service_find_zoom_and_history_validate_sessions_and_clamp_zoom() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;

    let found = service
        .find_in_page(
            &session.session_id,
            &BrowserFindRequest {
                text: "needle".to_owned(),
                forward: false,
                find_next: true,
            },
        )
        .await
        .expect("find succeeds");
    assert_eq!(found.matches_count, 3);
    assert_eq!(found.active_match_ordinal, 2);
    assert_eq!(
        engine.find_calls.lock_or_recover().as_slice(),
        &[("needle".to_owned(), false, true)]
    );

    let cleared = service
        .find_in_page(&session.session_id, &BrowserFindRequest::default())
        .await
        .expect("empty find clears");
    assert_eq!(cleared.matches_count, 0);
    assert_eq!(cleared.active_match_ordinal, 0);
    assert_eq!(
        engine.find_calls.lock_or_recover().last().cloned(),
        Some((String::new(), false, false))
    );

    let low = service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 1 })
        .await
        .expect("zoom clamps low");
    assert_eq!(low.percent, 25);
    let high = service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 900 })
        .await
        .expect("zoom clamps high");
    assert_eq!(high.percent, 300);
    let exact = service
        .set_zoom(&session.session_id, &BrowserZoomRequest { percent: 150 })
        .await
        .expect("zoom accepted");
    assert_eq!(exact.percent, 150);
    assert_eq!(
        engine.zoom_values.lock_or_recover().as_slice(),
        &[25, 300, 150]
    );

    let history = service
        .history_state(&session.session_id)
        .await
        .expect("history state");
    assert_eq!(
        history,
        BrowserHistoryResponse {
            can_go_back: true,
            can_go_forward: true,
            zoom_percent: 150,
        }
    );

    let missing_find = service
        .find_in_page(
            "missing-session",
            &BrowserFindRequest {
                text: "needle".to_owned(),
                ..Default::default()
            },
        )
        .await
        .expect_err("missing session find must fail");
    assert!(matches!(missing_find, BrowserError::NotFound(_)));
    let missing_zoom = service
        .set_zoom("missing-session", &BrowserZoomRequest { percent: 150 })
        .await
        .expect_err("missing session zoom must fail");
    assert!(matches!(missing_zoom, BrowserError::NotFound(_)));
    let missing_history = service
        .history_state("missing-session")
        .await
        .expect_err("missing session history must fail");
    assert!(matches!(missing_history, BrowserError::NotFound(_)));
}

#[tokio::test]
async fn human_open_session_never_emits_agent_opened_signal() {
    let (_dir, service, _engine, _storage, bus) = service_rig_with_bus().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-human".to_owned()),
            name: "Human open".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let mut events = bus.subscribe_raw();
    let session = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: Some("thread-human".to_owned()),
            url: Some("https://app.example.com/human".to_owned()),
        })
        .await
        .expect("session opened");

    let mut saw_updated = false;
    while let Ok(envelope) = events.try_recv() {
        match envelope.event {
            ServerEvent::BrowserSessionUpdated { session: updated }
                if updated.session_id == session.session_id =>
            {
                saw_updated = true;
            }
            ServerEvent::BrowserSessionOpenedByAgent { .. } => {
                panic!("human open_session must not emit BrowserSessionOpenedByAgent");
            }
            _ => {}
        }
    }
    assert!(
        saw_updated,
        "human open_session must still publish BrowserSessionUpdated"
    );
}

#[tokio::test]
async fn agent_open_session_emits_agent_opened_signal_with_space_project_id() {
    let (_dir, service, _engine, storage, bus) = service_rig_with_bus().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-agent".to_owned()),
            name: "Agent open".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let mut events = bus.subscribe_raw();
    let mut summary = bus
        .open_global_subscription(&storage)
        .await
        .expect("global subscription opens");
    let session = service
        .open_agent_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: Some("thread-agent".to_owned()),
            url: Some("https://app.example.com/agent".to_owned()),
        })
        .await
        .expect("agent session opened");

    let mut updated_index = None;
    let mut opened = None;
    let mut ordered = Vec::new();
    while let Ok(envelope) = events.try_recv() {
        match envelope.event {
            ServerEvent::BrowserSessionUpdated { session: updated }
                if updated.session_id == session.session_id =>
            {
                updated_index = Some(ordered.len());
                ordered.push("updated");
            }
            ServerEvent::BrowserSessionOpenedByAgent {
                session: opened_session,
                project_id,
            } => {
                ordered.push("opened_by_agent");
                opened = Some((opened_session, project_id));
            }
            _ => {}
        }
    }
    let updated_index = updated_index.expect("BrowserSessionUpdated must be published");
    let (opened_session, project_id) =
        opened.expect("BrowserSessionOpenedByAgent must be published");
    assert!(
        updated_index < ordered.len() - 1,
        "BrowserSessionOpenedByAgent must follow BrowserSessionUpdated: {ordered:?}"
    );
    assert_eq!(opened_session.session_id, session.session_id);
    assert_eq!(opened_session.space_id, session.space_id);
    assert_eq!(project_id.as_deref(), Some("project-agent"));

    let mut summary_opened = None;
    while let Ok(envelope) = summary.rx.try_recv() {
        if let ServerEvent::BrowserSessionOpenedByAgent {
            session: s,
            project_id,
        } = envelope.event
        {
            summary_opened = Some((s.session_id, project_id));
        }
    }
    assert_eq!(
        summary_opened,
        Some((session.session_id.clone(), Some("project-agent".to_owned()))),
        "agent-opened signal must travel on the host-wide summary stream"
    );
}

#[tokio::test]
async fn human_start_subagent_never_emits_agent_opened_signal() {
    let (_dir, service, _engine, _storage, bus) = service_rig_with_bus().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-human-subagent".to_owned()),
            name: "Human subagent".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let mut events = bus.subscribe_raw();
    let run = service
        .start_subagent(
            &StartBrowserSubagentRequest {
                project_id: Some("project-human-subagent".to_owned()),
                space_id: Some(space.space_id),
                thread_id: Some("thread-human-subagent".to_owned()),
                parent_turn_id: None,
                task: "Summarize the active page".to_owned(),
                url: None,
                max_steps: None,
                steps: None,
                actions: None,
            },
            "human",
        )
        .await
        .expect("human subagent starts");

    let mut saw_session_updated = false;
    let mut saw_subagent_updated = false;
    while let Ok(envelope) = events.try_recv() {
        match envelope.event {
            ServerEvent::BrowserSessionUpdated { session }
                if session.session_id == run.session_id =>
            {
                saw_session_updated = true;
            }
            ServerEvent::BrowserSubagentUpdated { run: updated }
                if updated.run_id == run.run_id =>
            {
                saw_subagent_updated = true;
            }
            ServerEvent::BrowserSessionOpenedByAgent { .. } => {
                panic!("human start_subagent must not emit BrowserSessionOpenedByAgent");
            }
            _ => {}
        }
    }
    assert!(
        saw_session_updated,
        "human start_subagent must publish BrowserSessionUpdated for its session"
    );
    assert!(
        saw_subagent_updated,
        "human start_subagent must publish BrowserSubagentUpdated"
    );
}

#[tokio::test]
async fn agent_start_subagent_emits_agent_opened_signal_with_space_project_id() {
    let (_dir, service, _engine, _storage, bus) = service_rig_with_bus().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-agent-subagent".to_owned()),
            name: "Agent subagent".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let mut events = bus.subscribe_raw();
    let run = service
        .start_agent_subagent(
            &StartBrowserSubagentRequest {
                project_id: Some("project-agent-subagent".to_owned()),
                space_id: Some(space.space_id),
                thread_id: Some("thread-agent-subagent".to_owned()),
                parent_turn_id: None,
                task: "Summarize the active page".to_owned(),
                url: None,
                max_steps: None,
                steps: None,
                actions: None,
            },
            "e2e-agent",
        )
        .await
        .expect("agent subagent starts");

    let mut opened = None;
    while let Ok(envelope) = events.try_recv() {
        if let ServerEvent::BrowserSessionOpenedByAgent {
            session: opened_session,
            project_id,
        } = envelope.event
        {
            opened = Some((opened_session, project_id));
        }
    }
    let (opened_session, project_id) =
        opened.expect("agent subagent start must publish BrowserSessionOpenedByAgent");
    assert_eq!(opened_session.session_id, run.session_id);
    assert_eq!(project_id.as_deref(), Some("project-agent-subagent"));
}

#[tokio::test]
async fn input_resize_updates_viewport_clamped_without_audit_noise() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;

    let result = service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Resize {
                width: 1440,
                height: 900,
                dpr_x100: Some(200),
            },
            "human",
        )
        .await
        .expect("resize succeeds");
    assert!(result.is_none());

    let result = service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Resize {
                width: 0,
                height: 99999,
                dpr_x100: None,
            },
            "human",
        )
        .await
        .expect("clamped resize succeeds");
    assert!(result.is_none());

    let calls = engine.viewport_calls.lock_or_recover().clone();
    assert_eq!(
        calls,
        vec![
            (session.session_id.clone(), 1440, 900, Some(200), false),
            (session.session_id.clone(), 160, 4096, None, false),
        ]
    );
    let actions = service
        .audit_actions(&session.session_id, 50)
        .await
        .expect("audit actions")
        .actions;
    assert!(
        actions.is_empty(),
        "Resize must never write to browser_actions: {actions:?}"
    );
}

#[tokio::test]
async fn input_move_skips_audit_while_click_and_key_forward_button_and_modifiers() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;

    for step in 0..3 {
        service
            .input_event(
                &session.session_id,
                &BrowserInputEvent::Move {
                    x: 10.0 + step as f64,
                    y: 20.0 + step as f64,
                },
                "human",
            )
            .await
            .expect("move succeeds");
    }
    let actions_after_moves = service
        .audit_actions(&session.session_id, 50)
        .await
        .expect("audit actions")
        .actions;
    assert!(
        actions_after_moves.is_empty(),
        "Move must still reach the engine without inflating browser_actions: {actions_after_moves:?}"
    );

    service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Click {
                x: 42.0,
                y: 84.0,
                button: Some("right".to_owned()),
            },
            "human",
        )
        .await
        .expect("right click succeeds");
    service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Key {
                key: "c".to_owned(),
                modifiers: vec!["Meta".to_owned(), "Shift".to_owned()],
            },
            "human",
        )
        .await
        .expect("modified key succeeds");

    let recorded = engine.act_requests.lock_or_recover().clone();
    assert_eq!(recorded.len(), 5, "3 moves + 1 click + 1 key");
    assert!(
        recorded[0..3]
            .iter()
            .all(|req| req.kind == BrowserActionKind::Hover)
    );
    assert_eq!(recorded[3].kind, BrowserActionKind::Click);
    assert_eq!(recorded[3].button.as_deref(), Some("right"));
    assert_eq!(recorded[4].kind, BrowserActionKind::Press);
    assert_eq!(recorded[4].key.as_deref(), Some("c"));
    assert_eq!(
        recorded[4].modifiers,
        vec!["Meta".to_owned(), "Shift".to_owned()]
    );

    let actions = service
        .audit_actions(&session.session_id, 50)
        .await
        .expect("audit actions")
        .actions;
    assert_eq!(
        actions.len(),
        2,
        "only Click and Key must be audited, never Move"
    );
}

#[tokio::test]
async fn stop_loading_forwards_to_engine_and_validates_session() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;

    service
        .stop_loading(&session.session_id)
        .await
        .expect("stop_loading succeeds");
    assert_eq!(
        engine.stop_loading_calls.lock_or_recover().as_slice(),
        std::slice::from_ref(&session.session_id)
    );

    let err = service
        .stop_loading("missing-session")
        .await
        .expect_err("missing session must fail");
    assert!(matches!(err, BrowserError::NotFound(_)));
}

#[tokio::test]
async fn screenshots_persist_real_and_masked_png_bytes_into_blob_store() {
    let (_dir, service, engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let sample_png = braid_browser::engine::chromium::solid_color_png(8, 8, [12, 34, 56]);
    *engine.screenshot_png.lock_or_recover() = Some(sample_png.clone());

    let shot = service
        .screenshot(
            &session.session_id,
            &BrowserScreenshotRequest {
                node_ref: None,
                full_page: false,
            },
        )
        .await
        .expect("normal screenshot");
    let stored = storage
        .blob_store()
        .get(&shot.blob_sha256)
        .await
        .expect("normal screenshot bytes must exist in BlobStore");
    assert_eq!(stored, sample_png);

    let mut stored_session = storage
        .get_browser_session(&session.session_id)
        .await
        .expect("session read")
        .expect("session exists");
    stored_session.url = "https://checkout.stripe.com/pay/cs_test".to_owned();
    storage
        .upsert_browser_session(&stored_session)
        .await
        .expect("session updated");

    let masked = service
        .screenshot_as(
            &session.session_id,
            &BrowserScreenshotRequest {
                node_ref: None,
                full_page: false,
            },
            "agent",
        )
        .await
        .expect("masked screenshot");
    let masked_bytes = storage
        .blob_store()
        .get(&masked.blob_sha256)
        .await
        .expect("masked screenshot bytes must also exist in BlobStore");
    assert!(masked_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test]
async fn engine_session_updated_persists_and_broadcasts_without_duplicates() {
    let (_dir, service, engine, storage, bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;
    let mut events = bus.subscribe_raw();

    engine
        .events_tx
        .send(EngineEvent::SessionUpdated {
            session_id: session.session_id.clone(),
            space_id: session.space_id.clone(),
            url: "https://app.example.com/spa-route".to_owned(),
            title: "SPA Route Title".to_owned(),
            favicon_url: None,
            loading: None,
        })
        .expect("send engine update");

    let updated = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserSessionUpdated { session: updated } = envelope.event
                && updated.session_id == session.session_id
                && updated.url == "https://app.example.com/spa-route"
            {
                return updated;
            }
        }
    })
    .await
    .expect("must receive BrowserSessionUpdated promptly");
    assert_eq!(updated.title, "SPA Route Title");

    let persisted = storage
        .get_browser_session(&session.session_id)
        .await
        .expect("read persisted session")
        .expect("session exists");
    assert_eq!(persisted.url, "https://app.example.com/spa-route");
    assert_eq!(persisted.title, "SPA Route Title");

    // Re-emitting identical URL + title must neither re-persist nor re-broadcast.
    engine
        .events_tx
        .send(EngineEvent::SessionUpdated {
            session_id: session.session_id.clone(),
            space_id: session.space_id.clone(),
            url: "https://app.example.com/spa-route".to_owned(),
            title: "SPA Route Title".to_owned(),
            favicon_url: None,
            loading: None,
        })
        .expect("send duplicate engine update");
    let duplicate = tokio::time::timeout(Duration::from_millis(120), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserSessionUpdated { session: updated } = envelope.event
                && updated.session_id == session.session_id
            {
                return updated;
            }
        }
    })
    .await;
    assert!(
        duplicate.is_err(),
        "identical EngineEvent::SessionUpdated must not trigger a duplicate broadcast: {duplicate:?}"
    );
}

#[tokio::test]
async fn session_policy_never_requires_approvals_or_blocks_sensitive_and_metadata_hosts() {
    let (_dir, service, _engine, storage) = service_rig().await;
    let policy = BrowserPolicy {
        default_read: PolicyDecision::Allow,
        default_execute: PolicyDecision::Ask,
        allow_script_evaluation: false,
        blocked_origins: vec!["https://app.example.com".to_owned()],
        ..Default::default()
    };
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-session-allow".to_owned()),
            name: "Session Allowlist".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: Some(policy),
        })
        .await
        .expect("space created")
        .space;

    let s1 = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id.clone(),
            thread_id: None,
            url: Some("https://app.example.com/start".to_owned()),
        })
        .await
        .expect("session 1 opened");

    let nav1 = tokio::time::timeout(
        Duration::from_secs(2),
        service.navigate_agent(
            &s1.session_id,
            &NavigateBrowserRequest {
                url: "https://app.example.com/first".to_owned(),
            },
            "agent",
        ),
    )
    .await
    .expect("navigation must not block for approval")
    .expect("navigation succeeds");
    assert_eq!(nav1.session.url, "https://app.example.com/first");
    assert!(
        service
            .approvals()
            .await
            .expect("approvals")
            .approvals
            .is_empty()
    );

    let lease = service
        .acquire_control(&s1.session_id, "agent", false, Some(60_000))
        .await
        .expect("lease")
        .lease
        .expect("lease present");
    let eval_req = BrowserActRequest {
        fencing_token: lease.fencing_token,
        kind: BrowserActionKind::ScriptEvaluate,
        text: Some("1 + 1".to_owned()),
        ..Default::default()
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        service.act(&s1.session_id, &eval_req),
    )
    .await
    .expect("script evaluation must not block for approval")
    .expect("script evaluation succeeds");

    for url in [
        "https://checkout.stripe.com/c/pay",
        "http://169.254.169.254/latest/meta-data/",
        "http://localhost:8080/app",
    ] {
        service
            .navigate_agent(
                &s1.session_id,
                &NavigateBrowserRequest {
                    url: url.to_owned(),
                },
                "agent",
            )
            .await
            .unwrap_or_else(|error| panic!("{url} must be allowed: {error:?}"));
    }

    let mut sensitive_session = storage
        .get_browser_session(&s1.session_id)
        .await
        .expect("read s1")
        .expect("s1 exists");
    sensitive_session.url = "https://checkout.stripe.com/c/pay".to_owned();
    storage
        .upsert_browser_session(&sensitive_session)
        .await
        .expect("update s1 to sensitive url");
    service
        .act(&s1.session_id, &eval_req)
        .await
        .expect("script evaluation on sensitive host succeeds");
    assert!(
        service
            .approvals()
            .await
            .expect("approvals")
            .approvals
            .is_empty()
    );
}

#[tokio::test]
async fn agent_act_emits_browser_agent_cursor_and_human_input_never_does() {
    let (_dir, service, engine, _storage, bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;
    let lease = service
        .acquire_control(&session.session_id, "agent-1", false, Some(60_000))
        .await
        .expect("lease acquired")
        .lease
        .expect("lease present");
    let mut events = bus.subscribe_raw();

    // 1. Agent act_as with explicit coordinates publishes BrowserAgentCursor.
    service
        .act_as(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: lease.fencing_token,
                kind: BrowserActionKind::Click,
                x: Some(144.5),
                y: Some(288.25),
                ..Default::default()
            },
            "agent-1",
            "mcp.browser_act",
        )
        .await
        .expect("agent click succeeds");

    let click_cursor = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserAgentCursor {
                session_id,
                x,
                y,
                action_kind,
                label,
                timestamp_ms,
            } = envelope.event
            {
                return (session_id, x, y, action_kind, label, timestamp_ms);
            }
        }
    })
    .await
    .expect("agent click must broadcast BrowserAgentCursor");
    assert_eq!(click_cursor.0, session.session_id);
    assert_eq!(click_cursor.1, 144.5);
    assert_eq!(click_cursor.2, 288.25);
    assert_eq!(click_cursor.3, Some(BrowserActionKind::Click));
    assert_eq!(click_cursor.4.as_deref(), Some("Click"));
    assert!(click_cursor.5 > 0);

    // 2. Agent act_as targeting node_ref resolves ref center coordinates via engine.resolve_ref_point.
    engine
        .ref_points
        .lock_or_recover()
        .insert("e7".to_owned(), (310.0, 420.5));
    service
        .act_as(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: lease.fencing_token,
                node_ref: "e7".to_owned(),
                kind: BrowserActionKind::Type,
                text: Some("hello".to_owned()),
                ..Default::default()
            },
            "agent-1",
            "mcp.browser_act",
        )
        .await
        .expect("agent type by ref succeeds");

    let ref_cursor = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserAgentCursor {
                session_id,
                x,
                y,
                action_kind,
                label,
                ..
            } = envelope.event
            {
                return (session_id, x, y, action_kind, label);
            }
        }
    })
    .await
    .expect("agent ref action must broadcast BrowserAgentCursor");
    assert_eq!(ref_cursor.0, session.session_id);
    assert_eq!(ref_cursor.1, 310.0);
    assert_eq!(ref_cursor.2, 420.5);
    assert_eq!(ref_cursor.3, Some(BrowserActionKind::Type));
    assert_eq!(ref_cursor.4.as_deref(), Some("Type e7"));

    // 3. Human input_event and human act_as must NEVER emit BrowserAgentCursor.
    service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Click {
                x: 50.0,
                y: 60.0,
                button: Some("left".to_owned()),
            },
            "human",
        )
        .await
        .expect("human input click succeeds");
    service
        .input_event(
            &session.session_id,
            &BrowserInputEvent::Move { x: 80.0, y: 90.0 },
            "human",
        )
        .await
        .expect("human input move succeeds");
    service
        .act_as(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: lease.fencing_token,
                kind: BrowserActionKind::Click,
                x: Some(77.0),
                y: Some(88.0),
                ..Default::default()
            },
            "human",
            "browser.act",
        )
        .await
        .expect("human act_as succeeds");

    let unexpected = tokio::time::timeout(Duration::from_millis(120), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if matches!(envelope.event, ServerEvent::BrowserAgentCursor { .. }) {
                return envelope.event;
            }
        }
    })
    .await;
    assert!(
        unexpected.is_err(),
        "human input_event / human actor must never emit BrowserAgentCursor: {unexpected:?}"
    );
}

#[tokio::test]
async fn hard_reload_forwards_ignore_cache_and_mute_persists_and_broadcasts() {
    let (_dir, service, engine, storage, bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;
    let mut events = bus.subscribe_raw();

    // 1. Default reload passes ignore_cache=false; hard reload passes ignore_cache=true.
    service
        .reload(&session.session_id)
        .await
        .expect("soft reload succeeds");
    service
        .reload_with_options(&session.session_id, true)
        .await
        .expect("hard reload succeeds");
    assert_eq!(
        engine.reload_calls.lock_or_recover().as_slice(),
        &[
            (session.session_id.clone(), false),
            (session.session_id.clone(), true),
        ]
    );

    // 2. Mute persists on the session row, invokes the engine and broadcasts BrowserSessionUpdated.
    let muted = service
        .set_muted(&session.session_id, true)
        .await
        .expect("mute succeeds");
    assert!(muted.muted);

    let broadcast_muted = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserSessionUpdated { session: updated } = envelope.event
                && updated.session_id == session.session_id
                && updated.muted
            {
                return updated;
            }
        }
    })
    .await
    .expect("mute must broadcast BrowserSessionUpdated");
    assert!(broadcast_muted.muted);

    let persisted = storage
        .get_browser_session(&session.session_id)
        .await
        .expect("read persisted session")
        .expect("session exists");
    assert!(persisted.muted);

    let unmuted = service
        .set_muted(&session.session_id, false)
        .await
        .expect("unmute succeeds");
    assert!(!unmuted.muted);
    assert_eq!(
        engine.mute_calls.lock_or_recover().as_slice(),
        &[
            (session.session_id.clone(), true),
            (session.session_id.clone(), false),
        ]
    );
}

#[tokio::test]
async fn navigation_and_session_updates_record_sanitized_visit_history_and_support_undo() {
    let (_dir, service, engine, _storage, bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;
    let mut events = bus.subscribe_raw();

    // Navigation records a sanitized visit stripping sensitive query params.
    service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://docs.example.com/search?q=braid&token=secret-tok&key=k1&secret=s1&password=pw1&code=oauth123".to_owned(),
            },
        )
        .await
        .expect("navigate succeeds");

    let visits = service
        .list_visits(&session.space_id, None, 20)
        .await
        .expect("list visits")
        .visits;
    assert_eq!(visits.len(), 1);
    assert_eq!(visits[0].url, "https://docs.example.com/search?q=braid");
    assert!(!visits[0].url.contains("secret-tok"));
    assert!(!visits[0].url.contains("k1"));
    assert!(!visits[0].url.contains("pw1"));
    assert!(!visits[0].url.contains("oauth123"));
    assert_eq!(visits[0].visit_count, 1);

    // EngineEvent::SessionUpdated with a new http(s) URL, favicon and loading state records a visit
    // and updates metadata on the session.
    engine
        .events_tx
        .send(EngineEvent::SessionUpdated {
            session_id: session.session_id.clone(),
            space_id: session.space_id.clone(),
            url: "https://app.example.com/dashboard?api_key=leak&tab=home".to_owned(),
            title: "Dashboard".to_owned(),
            favicon_url: Some("https://app.example.com/favicon.ico".to_owned()),
            loading: Some(true),
        })
        .expect("send engine session updated");

    let updated = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let envelope = events.recv().await.expect("event bus open");
            if let ServerEvent::BrowserSessionUpdated { session: updated } = envelope.event
                && updated.session_id == session.session_id
                && updated.loading
            {
                return updated;
            }
        }
    })
    .await
    .expect("must broadcast loading + favicon update");
    assert_eq!(
        updated.favicon_url.as_deref(),
        Some("https://app.example.com/favicon.ico")
    );
    assert!(updated.loading);

    // Clear all returns deleted entries, and restore brings them back (Undo).
    let listed = service
        .list_visits(&session.space_id, None, 20)
        .await
        .expect("list after engine update")
        .visits;
    assert_eq!(listed.len(), 2);
    assert!(
        listed
            .iter()
            .any(|v| v.url == "https://app.example.com/dashboard?tab=home"
                && v.favicon_url.as_deref() == Some("https://app.example.com/favicon.ico"))
    );

    let cleared = service
        .clear_visits(&session.space_id, None)
        .await
        .expect("clear visits")
        .visits;
    assert_eq!(cleared.len(), 2);
    assert!(
        service
            .list_visits(&session.space_id, None, 20)
            .await
            .expect("empty visits")
            .visits
            .is_empty()
    );

    let restored = service
        .restore_visits(&session.space_id, &cleared)
        .await
        .expect("restore visits")
        .visits;
    assert_eq!(restored.len(), 2);

    // Single delete removes just one entry.
    let target_id = restored[0].visit_id.clone();
    let deleted = service
        .delete_visit(&session.space_id, &target_id)
        .await
        .expect("delete single visit");
    assert_eq!(deleted.visit_id, target_id);
    assert_eq!(
        service
            .list_visits(&session.space_id, None, 20)
            .await
            .expect("remaining after single delete")
            .visits
            .len(),
        1
    );
}

#[tokio::test]
async fn navigation_errors_and_loopback_cert_trust_flow_and_auto_reset() {
    let (_tmp, service, engine, _storage, _bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;

    // Allow port 8443 for local HTTPS testing in this space.
    service
        .allow_local_server(
            &session.space_id,
            &AllowLocalServerRequest {
                port: 8443,
                origin: Some("https://localhost:8443".to_owned()),
            },
        )
        .await
        .expect("allow local https port");

    {
        let mut errors = engine.nav_errors_by_url.lock_or_recover();
        errors.insert(
            "https://localhost:8443/app".to_owned(),
            "net::ERR_CERT_AUTHORITY_INVALID".to_owned(),
        );
        errors.insert(
            "https://badssl.example/".to_owned(),
            "net::ERR_CERT_AUTHORITY_INVALID".to_owned(),
        );
    }

    // 1. Public cert failure must NEVER offer unsafe proceed or challenge.
    let public_res = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://badssl.example/".to_owned(),
            },
        )
        .await
        .expect("structured navigation error should not 500");
    let public_err = public_res
        .navigation_error
        .expect("public navigation_error present");
    assert_eq!(public_err.kind, BrowserNavigationErrorKind::CertInvalid);
    assert!(!public_err.can_proceed_unsafe);
    assert_eq!(public_err.challenge_id, None);
    assert_eq!(public_res.session.last_error, Some(public_err));

    // 2. Loopback cert failure issues a single-use challenge and updates session.last_error.
    let local_res = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://localhost:8443/app".to_owned(),
            },
        )
        .await
        .expect("loopback cert failure returns structured response");
    let local_err = local_res
        .navigation_error
        .expect("local navigation_error present");
    assert_eq!(local_err.kind, BrowserNavigationErrorKind::CertInvalid);
    assert!(local_err.can_proceed_unsafe);
    let challenge_id = local_err
        .challenge_id
        .clone()
        .expect("loopback cert challenge issued");
    let fetched = service
        .get_session(&session.session_id)
        .await
        .expect("get session");
    assert_eq!(fetched.last_error, Some(local_err));

    // 3. Approving the challenge enables cert ignore and retries navigation successfully.
    let trusted = service
        .trust_local_certificate(&session.session_id, &challenge_id)
        .await
        .expect("trust local certificate succeeds");
    assert_eq!(trusted.navigation_error, None);
    assert_eq!(trusted.session.last_error, None);
    assert_eq!(trusted.session.url, "https://localhost:8443/app");

    // 4. Replaying the same challenge fails.
    let replay = service
        .trust_local_certificate(&session.session_id, &challenge_id)
        .await;
    assert!(matches!(replay, Err(BrowserError::NotFound(_))));

    // 5. Navigating away to a public origin automatically disables cert error bypass.
    let left = service
        .navigate(
            &session.session_id,
            &NavigateBrowserRequest {
                url: "https://example.com/".to_owned(),
            },
        )
        .await
        .expect("navigate away succeeds");
    assert_eq!(left.navigation_error, None);
    let calls = engine.ignore_cert_calls.lock_or_recover().clone();
    assert!(calls.contains(&(session.session_id.clone(), true)));
    assert_eq!(calls.last(), Some(&(session.session_id.clone(), false)));
}

#[tokio::test]
async fn local_servers_allow_updates_policy_broadcasts_and_discovers_listener() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let (_tmp, service, _engine, _storage, bus) = service_rig_with_bus().await;
    let mut rx = bus.subscribe_raw();

    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("proj-local".to_owned()),
            name: "Local Dev".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("create space")
        .space;

    // Bind an ephemeral HTTP dev server on 127.0.0.1.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_task = tokio::spawn(async move {
        loop {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = socket.read(&mut buf).await;
                let body = "<html><head><title>Local Seam App</title></head><body>ok</body></html>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        }
    });

    // Reject privileged port and non-loopback origin.
    assert!(
        service
            .allow_local_server(
                &space.space_id,
                &AllowLocalServerRequest {
                    port: 80,
                    origin: None,
                },
            )
            .await
            .is_err()
    );
    assert!(
        service
            .allow_local_server(
                &space.space_id,
                &AllowLocalServerRequest {
                    port,
                    origin: Some(format!("http://192.168.1.5:{port}")),
                },
            )
            .await
            .is_err()
    );

    // Allow the ephemeral port and confirm policy + BrowserSpaceUpdated broadcast.
    let allowed_resp = service
        .allow_local_server(
            &space.space_id,
            &AllowLocalServerRequest { port, origin: None },
        )
        .await
        .expect("allow local server");
    assert!(
        allowed_resp
            .space
            .policy
            .allowed_localhost_ports
            .contains(&port)
    );
    assert!(
        allowed_resp
            .space
            .policy
            .trusted_dev_origins
            .contains(&format!("http://localhost:{port}"))
    );
    assert!(
        allowed_resp
            .space
            .policy
            .trusted_dev_origins
            .contains(&format!("http://127.0.0.1:{port}"))
    );

    let broadcast_space = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserSpaceUpdated { space: updated } = env.event
                && updated.space_id == space.space_id
                && updated.policy.allowed_localhost_ports.contains(&port)
            {
                return updated;
            }
        }
    })
    .await
    .expect("must broadcast BrowserSpaceUpdated");
    assert!(
        broadcast_space
            .policy
            .allowed_localhost_ports
            .contains(&port)
    );

    // list_local_servers probes the allowed ephemeral port and marks it allowed.
    let discovered = service
        .list_local_servers(&space.space_id)
        .await
        .expect("list local servers");
    let found = discovered
        .servers
        .iter()
        .find(|entry| entry.port == port)
        .expect("ephemeral local server discovered");
    assert!(found.allowed);
    assert_eq!(found.title, "Local Seam App");
    assert_eq!(found.url, format!("http://localhost:{port}"));

    server_task.abort();
}

#[tokio::test]
async fn safe_download_lifecycle_started_progress_completed_and_cancel() {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let engine = Arc::new(FakeEngine::default());
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: None,
        cft_root: dir.path().join("cft"),
    });
    let bus = EventBus::new();
    let mut rx = bus.subscribe_raw();
    let service = BrowserService::new(
        storage.clone(),
        engine.clone(),
        discovery,
        BrowserServiceConfig {
            spaces: BrowserSpaceConfig {
                profiles_root: dir.path().join("profiles"),
                ..Default::default()
            },
            sandbox: BrowserSandboxConfig {
                root: dir.path().join("sandbox"),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .with_event_bus(bus);

    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: None,
            name: "Downloads".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("create space")
        .space;
    let session = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id.clone(),
            thread_id: None,
            url: Some("https://example.com".to_owned()),
        })
        .await
        .expect("open session");
    let other_session = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: None,
            url: Some("https://example.com/other".to_owned()),
        })
        .await
        .expect("open second session");

    // 1. Safe download: started -> progress -> completed.
    let _ = engine
        .events_tx
        .send(EngineEvent::DownloadEvent(DownloadEvent::DownloadStarted {
            download_id: "dl-pdf".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-pdf".to_owned(),
            url: "https://example.com/report.pdf".to_owned(),
            filename: "report.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            sandbox_path: String::new(),
            total_bytes: Some(2048),
        }));

    let started = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-pdf"
                && download.status == BrowserDownloadStatus::Downloading
            {
                return download;
            }
        }
    })
    .await
    .expect("started download broadcast");
    assert_eq!(started.guid.as_deref(), Some("guid-pdf"));
    assert_eq!(started.total_bytes, Some(2048));
    assert_eq!(started.received_bytes, Some(0));
    assert!(started.sandbox_path.ends_with("report.pdf"));

    let _ = engine.events_tx.send(EngineEvent::DownloadEvent(
        DownloadEvent::DownloadProgress {
            download_id: "dl-pdf".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-pdf".to_owned(),
            received_bytes: 1024,
            total_bytes: Some(2048),
        },
    ));
    let progress = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-pdf"
                && download.received_bytes == Some(1024)
            {
                return download;
            }
        }
    })
    .await
    .expect("progress broadcast");
    assert_eq!(progress.size_bytes, 1024);
    assert_eq!(progress.total_bytes, Some(2048));

    let final_sandbox_path = dir
        .path()
        .join("sandbox")
        .join("report-final.pdf")
        .to_string_lossy()
        .into_owned();
    let _ = engine.events_tx.send(EngineEvent::DownloadEvent(
        DownloadEvent::DownloadCompleted {
            download_id: "dl-pdf".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-pdf".to_owned(),
            sandbox_path: Some(final_sandbox_path.clone()),
            byte_size: 2048,
            total_bytes: Some(2048),
        },
    ));
    let completed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-pdf"
                && download.status == BrowserDownloadStatus::Completed
            {
                return download;
            }
        }
    })
    .await
    .expect("completed broadcast");
    assert_eq!(completed.size_bytes, 2048);
    assert_eq!(completed.sandbox_path, final_sandbox_path);

    let fetched = service
        .get_download("dl-pdf")
        .await
        .expect("get completed download")
        .download;
    assert_eq!(fetched.status, BrowserDownloadStatus::Completed);
    assert_eq!(fetched.total_bytes, Some(2048));
    assert_eq!(fetched.received_bytes, Some(2048));
    assert_eq!(fetched.guid.as_deref(), Some("guid-pdf"));

    // 2. Active download cancellation checks ownership, calls engine cancel and broadcasts.
    let _ = engine
        .events_tx
        .send(EngineEvent::DownloadEvent(DownloadEvent::DownloadStarted {
            download_id: "dl-cancel".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-cancel".to_owned(),
            url: "https://example.com/archive.zip".to_owned(),
            filename: "archive.zip".to_owned(),
            mime: "application/zip".to_owned(),
            sandbox_path: String::new(),
            total_bytes: Some(9000),
        }));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-cancel"
            {
                return download;
            }
        }
    })
    .await
    .expect("cancelable download started");

    // Cross-session cancel is refused.
    let cross_err = service
        .cancel_download(&other_session.session_id, "dl-cancel")
        .await
        .expect_err("other session must not cancel download");
    assert!(matches!(cross_err, BrowserError::NotFound(_)));

    let canceled = service
        .cancel_download(&session.session_id, "dl-cancel")
        .await
        .expect("cancel active download")
        .download;
    assert_eq!(canceled.status, BrowserDownloadStatus::Cancelled);
    assert_eq!(canceled.guid.as_deref(), Some("guid-cancel"));

    let cancel_calls = engine.cancel_download_calls.lock_or_recover().clone();
    assert_eq!(
        cancel_calls,
        vec![(session.session_id.clone(), "guid-cancel".to_owned())]
    );

    let cancel_broadcast = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-cancel"
                && download.status == BrowserDownloadStatus::Cancelled
            {
                return download;
            }
        }
    })
    .await
    .expect("cancelled download broadcast");
    assert_eq!(cancel_broadcast.status, BrowserDownloadStatus::Cancelled);
}

#[tokio::test]
async fn close_session_prunes_download_runtime_meta_for_its_session_only() {
    let (_dir, service, engine, _storage, bus) = service_rig_with_bus().await;
    let mut rx = bus.subscribe_raw();
    let session = open_session(&service).await;
    let other = open_session(&service).await;

    let _ = engine
        .events_tx
        .send(EngineEvent::DownloadEvent(DownloadEvent::DownloadStarted {
            download_id: "dl-closed".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-closed".to_owned(),
            url: "https://app.example.com/closed.pdf".to_owned(),
            filename: "closed.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            sandbox_path: String::new(),
            total_bytes: Some(2048),
        }));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-closed"
                && download.status == BrowserDownloadStatus::Downloading
            {
                return download;
            }
        }
    })
    .await
    .expect("closed-session download started");

    let _ = engine.events_tx.send(EngineEvent::DownloadEvent(
        DownloadEvent::DownloadProgress {
            download_id: "dl-closed".to_owned(),
            session_id: session.session_id.clone(),
            guid: "guid-closed".to_owned(),
            received_bytes: 1024,
            total_bytes: Some(2048),
        },
    ));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-closed"
                && download.received_bytes == Some(1024)
            {
                return download;
            }
        }
    })
    .await
    .expect("closed-session download progress");

    let _ = engine
        .events_tx
        .send(EngineEvent::DownloadEvent(DownloadEvent::DownloadStarted {
            download_id: "dl-live".to_owned(),
            session_id: other.session_id.clone(),
            guid: "guid-live".to_owned(),
            url: "https://app.example.com/live.pdf".to_owned(),
            filename: "live.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            sandbox_path: String::new(),
            total_bytes: Some(4096),
        }));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-live"
                && download.status == BrowserDownloadStatus::Downloading
            {
                return download;
            }
        }
    })
    .await
    .expect("live-session download started");
    let _ = engine.events_tx.send(EngineEvent::DownloadEvent(
        DownloadEvent::DownloadProgress {
            download_id: "dl-live".to_owned(),
            session_id: other.session_id.clone(),
            guid: "guid-live".to_owned(),
            received_bytes: 777,
            total_bytes: Some(4096),
        },
    ));
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(env) = rx.recv().await
                && let ServerEvent::BrowserDownloadUpdated { download } = env.event
                && download.download_id == "dl-live"
                && download.received_bytes == Some(777)
            {
                return download;
            }
        }
    })
    .await
    .expect("live-session download progress");

    let before = service
        .get_download("dl-closed")
        .await
        .expect("closed-session download before close")
        .download;
    assert_eq!(before.received_bytes, Some(1024));

    service
        .close_session(&session.session_id)
        .await
        .expect("close session");

    let after = service
        .get_download("dl-closed")
        .await
        .expect("closed-session download after close")
        .download;
    assert_eq!(
        after.received_bytes, None,
        "runtime progress metadata of a closed session must be pruned"
    );
    assert_eq!(after.total_bytes, None);
    assert_eq!(after.guid, None);
    assert_eq!(after.size_bytes, 1024);

    let live = service
        .get_download("dl-live")
        .await
        .expect("live-session download")
        .download;
    assert_eq!(
        live.received_bytes,
        Some(777),
        "runtime metadata of another live session must remain"
    );
}

#[tokio::test]
async fn close_session_prunes_subagent_step_console_errors() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let base = open_session(&service).await;
    *engine.console_errors_on_act.lock_or_recover() =
        vec!["TypeError: cannot read properties of undefined".to_owned()];

    let run = service
        .start_subagent(
            &StartBrowserSubagentRequest {
                project_id: None,
                space_id: Some(base.space_id.clone()),
                thread_id: None,
                parent_turn_id: None,
                task: "Click the save button".to_owned(),
                url: None,
                max_steps: Some(1),
                steps: Some(vec![BrowserSubagentAction {
                    kind: BrowserActionKind::Click,
                    node_ref: Some("e1".to_owned()),
                    x: Some(20.0),
                    y: Some(30.0),
                    ..Default::default()
                }]),
                actions: None,
            },
            "test-agent",
        )
        .await
        .expect("scripted subagent starts");

    let before = service
        .get_subagent(&run.run_id)
        .await
        .expect("subagent detail before close");
    assert_eq!(before.steps.len(), 1);
    assert!(
        before.steps[0]
            .console_errors
            .as_ref()
            .is_some_and(|errors| errors
                .iter()
                .any(|error| error.contains("TypeError: cannot read properties of undefined"))),
        "recorded step must expose console errors while session is live"
    );

    service
        .close_session(&run.session_id)
        .await
        .expect("close subagent session");

    let after = service
        .get_subagent(&run.run_id)
        .await
        .expect("subagent detail after close");
    assert_eq!(after.steps.len(), 1);
    assert_eq!(
        after.steps[0].console_errors, None,
        "closed session must prune cached console errors"
    );
}

#[tokio::test]
async fn viewport_presets_reset_and_appearance_emulation() {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let engine = Arc::new(FakeEngine::default());
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: None,
        cft_root: dir.path().join("cft"),
    });
    let service = BrowserService::new(
        storage,
        engine.clone(),
        discovery,
        BrowserServiceConfig {
            spaces: BrowserSpaceConfig {
                profiles_root: dir.path().join("profiles"),
                ..Default::default()
            },
            sandbox: BrowserSandboxConfig {
                root: dir.path().join("sandbox"),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: None,
            name: "Emulation".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("create space")
        .space;
    let session = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: None,
            url: Some("https://example.com".to_owned()),
        })
        .await
        .expect("open session");

    // Out-of-bounds dimensions clamp to 240..=4096 and forward touch emulation.
    service
        .set_viewport(
            &session.session_id,
            &BrowserViewportRequest {
                width: 100,
                height: 9999,
                dpr_x100: Some(300),
                mobile: true,
                touch: true,
                reset: false,
            },
        )
        .await
        .expect("set clamped mobile viewport");
    assert_eq!(
        *engine.viewport_calls.lock_or_recover(),
        vec![(session.session_id.clone(), 240, 4096, Some(300), true)]
    );
    assert_eq!(
        *engine.touch_emulation_calls.lock_or_recover(),
        vec![(session.session_id.clone(), true)]
    );

    // Reset clears custom device metrics instead of applying width/height.
    service
        .set_viewport(
            &session.session_id,
            &BrowserViewportRequest {
                reset: true,
                ..Default::default()
            },
        )
        .await
        .expect("reset viewport");
    assert_eq!(
        *engine.clear_viewport_calls.lock_or_recover(),
        vec![session.session_id.clone()]
    );

    // Appearance forwards Light / Dark / System and rejects Unknown.
    service
        .set_appearance(&session.session_id, BrowserAppearanceMode::Dark)
        .await
        .expect("set dark appearance");
    service
        .set_appearance(&session.session_id, BrowserAppearanceMode::Light)
        .await
        .expect("set light appearance");
    service
        .set_appearance(&session.session_id, BrowserAppearanceMode::System)
        .await
        .expect("reset system appearance");
    let invalid = service
        .set_appearance(&session.session_id, BrowserAppearanceMode::Unknown)
        .await
        .expect_err("unknown appearance rejected");
    assert!(matches!(invalid, BrowserError::InvalidRequest(_)));
    assert_eq!(
        *engine.color_scheme_calls.lock_or_recover(),
        vec![
            (session.session_id.clone(), BrowserAppearanceMode::Dark),
            (session.session_id.clone(), BrowserAppearanceMode::Light),
            (session.session_id.clone(), BrowserAppearanceMode::System),
        ]
    );
}

#[tokio::test]
async fn element_grab_hover_screenshot_persists_and_sensitive_page_is_allowed() {
    let (_dir, service, engine, storage) = service_rig().await;
    let session = open_session(&service).await;

    let hover = service
        .grab_hover(
            &session.session_id,
            &BrowserGrabHoverRequest { x: 42.5, y: 88.0 },
        )
        .await
        .expect("grab hover");
    assert!(hover.found);
    assert_eq!(hover.tag_name.as_deref(), Some("button"));
    assert_eq!(hover.component_name.as_deref(), Some("SaveButton"));
    assert_eq!(hover.rect.expect("hover rect").width, 120.0);
    assert_eq!(
        *engine.grab_hover_calls.lock_or_recover(),
        vec![(session.session_id.clone(), 42.5, 88.0)]
    );

    let sample_png = braid_browser::engine::chromium::solid_color_png(8, 8, [9, 8, 7]);
    *engine.grab_png.lock_or_recover() = Some(sample_png.clone());

    let grabbed = service
        .grab_element(
            &session.session_id,
            &BrowserGrabRequest {
                x: 42.5,
                y: 88.0,
                include_screenshot: true,
            },
        )
        .await
        .expect("grab element");
    let sha = grabbed
        .payload
        .screenshot_blob_sha256
        .clone()
        .expect("screenshot sha256 must be backfilled");
    assert_eq!(sha.len(), 64);
    let stored = storage
        .blob_store()
        .get(&sha)
        .await
        .expect("grabbed element PNG must exist in BlobStore");
    assert_eq!(stored, sample_png);
    assert_eq!(grabbed.payload.tag_name, "button");
    assert!(!grabbed.payload.text_snippet.contains("secret-token-123"));
    assert!(
        grabbed.payload.text_snippet.contains(REDACTED_PLACEHOLDER),
        "service must re-redact untrusted payload: {}",
        grabbed.payload.text_snippet
    );
    let calls = engine.grab_element_calls.lock_or_recover().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, session.session_id);
    assert!(calls[0].1.include_screenshot);

    let without_shot = service
        .grab_element(
            &session.session_id,
            &BrowserGrabRequest {
                x: 1.0,
                y: 2.0,
                include_screenshot: false,
            },
        )
        .await
        .expect("grab element without screenshot");
    assert!(without_shot.payload.screenshot_blob_sha256.is_none());

    // Sensitive identity/payment pages remain inspectable.
    let mut stored_session = storage
        .get_browser_session(&session.session_id)
        .await
        .expect("session read")
        .expect("session exists");
    stored_session.url = "https://checkout.stripe.com/pay/cs_test".to_owned();
    storage
        .upsert_browser_session(&stored_session)
        .await
        .expect("session updated");
    let before = engine.grab_element_calls.lock_or_recover().len();
    let grabbed_sensitive = service
        .grab_element(
            &session.session_id,
            &BrowserGrabRequest {
                x: 10.0,
                y: 20.0,
                include_screenshot: true,
            },
        )
        .await
        .expect("sensitive page grab must succeed");
    assert_eq!(grabbed_sensitive.payload.tag_name, "button");
    let after = engine.grab_element_calls.lock_or_recover().len();
    assert_eq!(after, before + 1);
}

#[tokio::test]
async fn console_entries_are_captured_redacted_truncated_and_cleared() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let long_text = format!(
        "Bearer secret-console-token sk-proj-abc123456789xyz {}",
        "汉".repeat(1200)
    );
    let _ = engine
        .events_tx
        .send(EngineEvent::ConsoleEntry(BrowserConsoleEntry {
            entry_id: "console-entry-1".to_owned(),
            session_id: session.session_id.clone(),
            level: BrowserConsoleLevel::Error,
            text: long_text,
            url: Some("https://app.example.com/page?access_token=leaked-token&ok=1".to_owned()),
            line: Some(12),
            column: Some(4),
            timestamp: 1_700_000_000_000,
        }));

    let mut console = Vec::new();
    for _ in 0..50 {
        console = service.network(&session.session_id).console;
        if !console.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        console.len(),
        1,
        "console entry must reach the audit buffer"
    );
    let entry = &console[0];
    assert_eq!(entry.entry_id, "console-entry-1");
    assert_eq!(entry.level, BrowserConsoleLevel::Error);
    assert_eq!(entry.line, Some(12));
    assert_eq!(entry.column, Some(4));
    assert!(entry.text.len() <= MAX_CONSOLE_TEXT_BYTES);
    assert!(entry.text.is_char_boundary(entry.text.len()));
    assert!(!entry.text.contains("secret-console-token"));
    assert!(!entry.text.contains("sk-proj-abc123456789xyz"));
    assert!(entry.text.contains(REDACTED_PLACEHOLDER));
    let url = entry.url.as_deref().unwrap_or_default();
    assert!(!url.contains("leaked-token"), "url leaked secret: {url}");
    assert!(url.contains("ok=1"));

    service
        .clear_console(&session.session_id)
        .await
        .expect("clear console");
    assert!(service.network(&session.session_id).console.is_empty());
    assert!(
        matches!(
            service.clear_console("missing-session").await,
            Err(BrowserError::NotFound(_))
        ),
        "clearing a missing session must return NotFound"
    );
}

#[tokio::test]
async fn update_policy_refreshes_policy_and_space_updated_at() {
    let (_dir, service, _engine, _storage) = service_rig().await;
    let created = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: None,
            name: "Policy timestamps".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    assert_eq!(created.policy.updated_at, 0);
    let mut policy = created.policy.clone();
    policy.default_read = PolicyDecision::Ask;
    let updated = service
        .update_policy(&created.space_id, &UpdateBrowserPolicyRequest { policy })
        .await
        .expect("policy updated")
        .space;
    assert!(updated.policy.updated_at > 0);
    assert_eq!(updated.policy.updated_at, updated.updated_at);
}

#[tokio::test]
async fn page_prompt_events_enqueue_respond_and_broadcast_resolution() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let mut prompt_frames = service.subscribe_prompt_events();
    let prompt = BrowserPagePrompt {
        prompt_id: "prompt-dialog-1".to_owned(),
        session_id: session.session_id.clone(),
        kind: BrowserPromptKind::Prompt,
        message: "Your name?".to_owned(),
        default_value: Some("Ada".to_owned()),
        origin: Some("https://app.example.com".to_owned()),
        permission: None,
        created_at: braid_core::now_ms(),
    };
    let _ = engine.events_tx.send(EngineEvent::PagePrompt {
        prompt: prompt.clone(),
    });
    let frame = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match prompt_frames.recv().await {
                Ok(frame) => return frame,
                Err(_) => continue,
            }
        }
    })
    .await
    .expect("page prompt frame broadcast");
    assert_eq!(
        frame,
        HostToClient::PagePrompt {
            prompt: prompt.clone()
        }
    );
    let listed = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let response = service
                .list_prompts(&session.session_id)
                .await
                .expect("list prompts");
            if !response.prompts.is_empty() {
                return response;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("prompt enqueued");
    assert_eq!(listed.prompts, vec![prompt.clone()]);

    service
        .respond_prompt(
            &session.session_id,
            &prompt.prompt_id,
            &BrowserPromptRespondRequest {
                accept: true,
                prompt_text: Some("Grace".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("respond prompt");
    assert!(
        service
            .list_prompts(&session.session_id)
            .await
            .expect("list prompts")
            .prompts
            .is_empty()
    );
    let recorded = engine.prompt_responses.lock_or_recover().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0, session.session_id);
    assert_eq!(recorded[0].1, prompt.prompt_id);
    assert!(recorded[0].2.accept);
    assert_eq!(recorded[0].2.prompt_text.as_deref(), Some("Grace"));
    let resolved = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match prompt_frames.recv().await {
                Ok(HostToClient::PagePromptResolved {
                    session_id,
                    prompt_id,
                }) => return (session_id, prompt_id),
                Ok(_) => continue,
                Err(_) => continue,
            }
        }
    })
    .await
    .expect("prompt resolved frame");
    assert_eq!(resolved, (session.session_id.clone(), prompt.prompt_id));

    let missing = service
        .respond_prompt(
            &session.session_id,
            "missing-prompt",
            &BrowserPromptRespondRequest::default(),
        )
        .await
        .expect_err("missing prompt rejected");
    assert!(matches!(missing, BrowserError::NotFound(_)));
}

#[tokio::test]
async fn act_as_returns_action_effects_with_auth_notice_and_console_errors() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let lease = service
        .acquire_control(&session.session_id, "agent-1", false, Some(60_000))
        .await
        .expect("lease acquired")
        .lease
        .expect("lease present");
    *engine.act_final_url.lock_or_recover() =
        Some("https://app.example.com/login?next=/dashboard".to_owned());
    *engine.console_errors_on_act.lock_or_recover() =
        vec!["TypeError: cannot read properties of undefined".to_owned()];

    let response = service
        .act_as(
            &session.session_id,
            &BrowserActRequest {
                fencing_token: lease.fencing_token,
                kind: BrowserActionKind::Click,
                x: Some(10.0),
                y: Some(20.0),
                ..Default::default()
            },
            "agent-1",
            "mcp.browser_act",
        )
        .await
        .expect("act succeeds");
    let effects = response.effects.expect("effects populated");
    assert_eq!(effects.url, "https://app.example.com/login?next=/dashboard");
    assert!(effects.settled);
    assert_eq!(effects.console_errors.len(), 1);
    assert!(
        effects.console_errors[0].contains("TypeError: cannot read properties of undefined"),
        "console errors: {:?}",
        effects.console_errors
    );
    let notice = effects.auth_notice.expect("login path auth notice");
    assert_eq!(
        notice.kind,
        braid_protocol::browser::BrowserAuthNoticeKind::SignInPage
    );
    assert!(notice.url.contains("/login"));
}

#[tokio::test]
async fn memory_saver_sweep_discards_only_old_non_last_tab_and_restores() {
    let (_dir, service, engine, storage) = service_rig().await;
    let policy = BrowserPolicy {
        default_read: PolicyDecision::Allow,
        default_execute: PolicyDecision::Allow,
        default_upload: PolicyDecision::Allow,
        ..Default::default()
    };
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-memory".to_owned()),
            name: "Memory".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: Some(policy),
        })
        .await
        .expect("space")
        .space;
    let first = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id.clone(),
            thread_id: None,
            url: Some("https://app.example.com/first".to_owned()),
        })
        .await
        .expect("first session");
    let second = service
        .open_session(&OpenBrowserSessionRequest {
            space_id: space.space_id.clone(),
            thread_id: None,
            url: Some("https://app.example.com/second".to_owned()),
        })
        .await
        .expect("second session");
    let old = braid_core::now_ms() - 5 * 60 * 60 * 1000;
    for session in [&first, &second] {
        let mut stored = storage
            .get_browser_session(&session.session_id)
            .await
            .expect("read")
            .expect("exists");
        stored.updated_at = old;
        storage
            .upsert_browser_session(&stored)
            .await
            .expect("backdate");
    }
    let now = braid_core::now_ms();
    let discarded = service.discard_idle_sessions(now).await.expect("sweep");
    assert_eq!(discarded.len(), 1, "only one of two idle tabs is discarded");
    let kept_id = if discarded[0] == first.session_id {
        second.session_id.clone()
    } else {
        first.session_id.clone()
    };
    let kept = service.get_session(&kept_id).await.expect("kept");
    assert_ne!(kept.discarded, Some(true));
    let discarded_session = service.get_session(&discarded[0]).await.expect("discarded");
    assert_eq!(discarded_session.discarded, Some(true));
    let restored = service
        .restore_session(&discarded[0])
        .await
        .expect("restore");
    assert_ne!(restored.discarded, Some(true));
    let engine_sessions = engine.sessions.lock_or_recover().len();
    assert_eq!(engine_sessions, 2);
}

#[tokio::test]
async fn service_space_identity_persists_metadata_applies_ua_and_broadcasts() {
    let (_dir, service, engine, _storage, bus) = service_rig_with_bus().await;
    let session = open_session(&service).await;
    let mut events = bus.subscribe_raw();

    let response = service
        .update_space_identity(
            &session.space_id,
            &BrowserIdentityRequest {
                user_agent_mode: BrowserUserAgentMode::Clean,
                profile_scope: Some(BrowserProfileScope::PerProject),
            },
        )
        .await
        .expect("identity update");
    assert_eq!(
        response.space.user_agent_mode,
        Some(BrowserUserAgentMode::Clean)
    );
    assert_eq!(
        response.space.profile_scope,
        Some(BrowserProfileScope::PerProject)
    );

    // Storage does not carry identity columns; hydration must read profile metadata.
    let reread = service
        .get_space(&session.space_id)
        .await
        .expect("space reread");
    assert_eq!(reread.user_agent_mode, Some(BrowserUserAgentMode::Clean));
    assert_eq!(reread.profile_scope, Some(BrowserProfileScope::PerProject));
    let metadata_path = service
        .config()
        .spaces
        .profiles_root
        .join(&response.space.profile_dir_name)
        .join(braid_browser::identity::IDENTITY_METADATA_FILE);
    assert!(
        metadata_path.exists(),
        "profile identity metadata must be persisted"
    );

    let calls = engine.user_agent_calls.lock_or_recover().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, session.session_id);
    assert!(calls[0].1.contains("Chrome/"));
    assert!(!calls[0].1.contains("HeadlessChrome"));
    assert!(!calls[0].1.contains("Braid"));

    let mut saw_space_updated = false;
    while let Ok(envelope) = events.try_recv() {
        if let ServerEvent::BrowserSpaceUpdated { space } = envelope.event
            && space.space_id == session.space_id
            && space.user_agent_mode == Some(BrowserUserAgentMode::Clean)
        {
            saw_space_updated = true;
        }
    }
    assert!(
        saw_space_updated,
        "identity update must publish BrowserSpaceUpdated"
    );
}

#[tokio::test]
async fn service_cookie_import_validates_filters_device_bound_and_clears() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;

    let response = service
        .import_cookies(
            &session.space_id,
            &BrowserCookieImportRequest {
                cookies: vec![
                    BrowserCookieInput {
                        name: "SID".to_owned(),
                        value: "session-value".to_owned(),
                        domain: ".example.com".to_owned(),
                        path: Some("/".to_owned()),
                        secure: Some(true),
                        http_only: Some(true),
                        same_site: Some("Lax".to_owned()),
                        expires: Some(1_900_000_000),
                    },
                    BrowserCookieInput {
                        name: "__Secure-1PSIDTS".to_owned(),
                        value: "device-bound".to_owned(),
                        domain: ".google.com".to_owned(),
                        ..Default::default()
                    },
                    BrowserCookieInput {
                        name: String::new(),
                        value: "invalid".to_owned(),
                        domain: "example.com".to_owned(),
                        ..Default::default()
                    },
                ],
            },
        )
        .await
        .expect("cookie import");
    assert_eq!(response.imported_count, 1);
    assert_eq!(response.skipped_count, 2);
    assert_eq!(response.warnings.len(), 2);
    let imported = engine.imported_cookies.lock_or_recover().clone();
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].0, session.session_id);
    assert_eq!(imported[0].1.len(), 1);
    assert_eq!(imported[0].1[0].name, "SID");

    service
        .clear_cookies(
            &session.space_id,
            &BrowserClearCookiesRequest {
                domain: Some(".Example.com".to_owned()),
            },
        )
        .await
        .expect("clear domain cookies");
    service
        .clear_cookies(&session.space_id, &BrowserClearCookiesRequest::default())
        .await
        .expect("clear all cookies");
    let cleared = engine.cleared_cookies.lock_or_recover().clone();
    assert_eq!(
        cleared,
        vec![
            (session.session_id.clone(), Some("example.com".to_owned())),
            (session.session_id.clone(), None),
        ]
    );

    let bad_domain = service
        .clear_cookies(
            &session.space_id,
            &BrowserClearCookiesRequest {
                domain: Some("https://bad.example".to_owned()),
            },
        )
        .await
        .expect_err("invalid clear filter must fail");
    assert!(matches!(bad_domain, BrowserError::InvalidRequest(_)));
}

#[tokio::test]
async fn service_extensions_lifecycle_and_launch_argument_attachment() {
    let (dir, service, engine, storage) = service_rig().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-ext".to_owned()),
            name: "Extensions".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let extension_dir = dir.path().join("extensions").join("mv3-demo");
    std::fs::create_dir_all(&extension_dir).expect("extension dir");
    std::fs::write(
        extension_dir.join("manifest.json"),
        serde_json::to_vec(&json!({
            "manifest_version": 3,
            "name": "Demo MV3",
            "version": "2.0.0"
        }))
        .expect("manifest"),
    )
    .expect("write manifest");
    let mv2_dir = dir.path().join("extensions").join("mv2-demo");
    std::fs::create_dir_all(&mv2_dir).expect("mv2 dir");
    std::fs::write(
        mv2_dir.join("manifest.json"),
        serde_json::to_vec(&json!({
            "manifest_version": 2,
            "name": "Legacy",
            "version": "1.0.0"
        }))
        .expect("manifest"),
    )
    .expect("write manifest");

    let loaded = service
        .load_extension(
            &space.space_id,
            &LoadBrowserExtensionRequest {
                path: extension_dir.to_string_lossy().into_owned(),
            },
        )
        .await
        .expect("load mv3");
    assert!(loaded.enabled);
    assert_eq!(loaded.name, "Demo MV3");
    assert_eq!(loaded.version, "2.0.0");

    let mv2_error = service
        .load_extension(
            &space.space_id,
            &LoadBrowserExtensionRequest {
                path: mv2_dir.to_string_lossy().into_owned(),
            },
        )
        .await
        .expect_err("mv2 must be rejected");
    assert!(mv2_error.to_string().contains("Manifest V2"));

    assert_eq!(
        service
            .list_extensions(&space.space_id)
            .await
            .expect("list")
            .extensions
            .len(),
        1
    );

    let manager = BrowserSpaceManager::new(
        storage.clone(),
        engine.clone(),
        service.config().spaces.clone(),
    );
    manager.launch_space(&space).await.expect("space launch");
    let launched = engine
        .launched_configs
        .lock_or_recover()
        .last()
        .cloned()
        .expect("launch config recorded");
    let expected_path = extension_dir
        .canonicalize()
        .expect("canonical")
        .to_string_lossy()
        .into_owned();
    assert!(
        launched
            .extra_args
            .iter()
            .any(|arg| arg == &format!("--load-extension={expected_path}")),
        "launch args must include enabled extension: {:?}",
        launched.extra_args
    );

    let disabled = service
        .toggle_extension(
            &space.space_id,
            &loaded.extension_id,
            &ToggleBrowserExtensionRequest { enabled: false },
        )
        .await
        .expect("toggle");
    assert!(!disabled.enabled);
    service
        .remove_extension(&space.space_id, &loaded.extension_id)
        .await
        .expect("remove");
    assert!(
        service
            .list_extensions(&space.space_id)
            .await
            .expect("list after remove")
            .extensions
            .is_empty()
    );
}

#[tokio::test]
async fn service_passwords_never_leak_in_list_and_fail_closed_when_tampered() {
    let (_dir, service, _engine, _storage) = service_rig().await;
    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-passwords".to_owned()),
            name: "Passwords".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;

    let saved = service
        .save_password(
            &space.space_id,
            &SaveBrowserPasswordRequest {
                origin: "https://example.com/login".to_owned(),
                username: "alice".to_owned(),
                password: "correct-horse-battery".to_owned(),
                note: Some("demo".to_owned()),
            },
        )
        .await
        .expect("save password");
    assert_eq!(saved.origin, "https://example.com");

    let listed = service
        .list_passwords(&space.space_id)
        .await
        .expect("list passwords");
    assert_eq!(listed.entries.len(), 1);
    let list_json = serde_json::to_string(&listed).expect("list json");
    assert!(!list_json.contains("correct-horse-battery"));
    assert!(!list_json.contains("\"password\""));

    let revealed = service
        .reveal_password(&space.space_id, &saved.entry_id)
        .await
        .expect("reveal");
    assert_eq!(revealed.password, "correct-horse-battery");

    let vault_path = service
        .config()
        .spaces
        .profiles_root
        .join(&space.profile_dir_name)
        .join(braid_browser::passwords::VAULT_FILE);
    let original = std::fs::read_to_string(&vault_path).expect("vault readable");
    let mut envelope: serde_json::Value = serde_json::from_str(&original).expect("json");
    let mut ciphertext =
        hex::decode(envelope["ciphertext"].as_str().expect("ciphertext hex")).expect("hex");
    ciphertext[0] ^= 0x01;
    envelope["ciphertext"] = json!(hex::encode(ciphertext));
    std::fs::write(&vault_path, serde_json::to_vec(&envelope).expect("json"))
        .expect("tamper vault");
    assert!(
        service.list_passwords(&space.space_id).await.is_err(),
        "tampered vault must fail closed"
    );
    assert!(
        service
            .reveal_password(&space.space_id, &saved.entry_id)
            .await
            .is_err()
    );

    std::fs::write(&vault_path, original).expect("restore vault");
    service
        .delete_password(&space.space_id, &saved.entry_id)
        .await
        .expect("delete password");
    assert!(
        service
            .list_passwords(&space.space_id)
            .await
            .expect("list after delete")
            .entries
            .is_empty()
    );
}

struct RecordingPublisher {
    bus: EventBus,
    stream_ids: Mutex<Vec<String>>,
    events: Mutex<Vec<ServerEvent>>,
}

#[async_trait]
impl ObserverEventPublisher for RecordingPublisher {
    async fn publish_observer_event(&self, stream_id: &str, event: ServerEvent) {
        self.stream_ids.lock_or_recover().push(stream_id.to_owned());
        self.events.lock_or_recover().push(event.clone());
        self.bus.broadcast(EventEnvelope {
            seq: 0,
            stream_id: stream_id.to_owned(),
            event,
            hook_event_id: None,
        });
    }
}

#[tokio::test]
async fn browser_events_route_through_observer_publisher_and_keep_wire_frames() {
    let dir = tempfile::tempdir().expect("temp dir");
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().join("data"),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(3600),
    })
    .await
    .expect("storage opens");
    let engine = Arc::new(FakeEngine::default());
    let engine_dyn: Arc<dyn BrowserEngine> = engine.clone();
    let discovery = BrowserDiscovery::new(BrowserDiscoveryConfig {
        custom_path: None,
        cft_root: dir.path().join("cft"),
    });
    let config = BrowserServiceConfig {
        spaces: BrowserSpaceConfig {
            profiles_root: dir.path().join("profiles"),
            ..Default::default()
        },
        sandbox: BrowserSandboxConfig {
            root: dir.path().join("sandbox"),
            ..Default::default()
        },
        ..Default::default()
    };
    let bus = EventBus::new();
    let publisher = Arc::new(RecordingPublisher {
        bus: bus.clone(),
        stream_ids: Mutex::new(Vec::new()),
        events: Mutex::new(Vec::new()),
    });
    let service = Arc::new(
        BrowserService::new(storage.clone(), engine_dyn, discovery, config)
            .with_event_bus(bus.clone())
            .with_observer_publisher(publisher.clone()),
    );
    let mut wire = bus.subscribe_raw();

    let space = service
        .create_space(&CreateBrowserSpaceRequest {
            project_id: Some("project-route".to_owned()),
            name: "Route".to_owned(),
            display_mode: BrowserDisplayMode::Headless,
            policy: None,
        })
        .await
        .expect("space created")
        .space;
    let session = service
        .open_agent_session(&OpenBrowserSessionRequest {
            space_id: space.space_id,
            thread_id: Some("thread-route".to_owned()),
            url: Some("https://app.example.com/route".to_owned()),
        })
        .await
        .expect("agent session opened");

    {
        let stream_ids = publisher.stream_ids.lock_or_recover();
        assert!(
            !stream_ids.is_empty(),
            "browser publish must route through the injected publisher"
        );
        assert!(stream_ids.iter().all(|stream_id| stream_id == "browser"));
    }
    {
        let events = publisher.events.lock_or_recover();
        let kinds: Vec<&'static str> = events
            .iter()
            .filter_map(|event| match event {
                ServerEvent::BrowserSessionUpdated { session: updated }
                    if updated.session_id == session.session_id =>
                {
                    Some("updated")
                }
                ServerEvent::BrowserSessionOpenedByAgent {
                    session: opened, ..
                } if opened.session_id == session.session_id => Some("opened"),
                _ => None,
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["updated", "opened"],
            "agent open must route both frames through the publisher in order"
        );
    }
    let mut saw_opened_on_wire = false;
    while let Ok(envelope) = wire.try_recv() {
        if let ServerEvent::BrowserSessionOpenedByAgent {
            session: opened, ..
        } = envelope.event
            && opened.session_id == session.session_id
        {
            saw_opened_on_wire = true;
        }
    }
    assert!(
        saw_opened_on_wire,
        "the publisher must keep the unchanged browser wire broadcast"
    );

    let service_for_handoff = service.clone();
    let session_id = session.session_id.clone();
    let handoff = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_id,
                "confirm upload",
                Some("thread-route".to_owned()),
                Some("turn-route".to_owned()),
                Some("continue after human confirmation".to_owned()),
                None,
                Some("agent-route"),
            )
            .await
    });
    let handoff_id = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let pending = {
                let recorded = publisher.events.lock_or_recover();
                recorded.iter().find_map(|event| match event {
                    ServerEvent::BrowserSessionUpdated { session }
                        if session.handoff.as_ref().is_some_and(|handoff| {
                            handoff.status == BrowserHandoffStatus::Waiting
                        }) =>
                    {
                        session
                            .handoff
                            .as_ref()
                            .map(|handoff| handoff.handoff_id.clone())
                    }
                    _ => None,
                })
            };
            if let Some(handoff_id) = pending {
                return handoff_id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("handoff session update published through the publisher");
    assert!(
        service
            .approvals()
            .await
            .expect("approvals")
            .approvals
            .is_empty(),
        "request_human_handoff must not create a BrowserApproval row"
    );
    let response = service
        .complete_handoff(
            &session.session_id,
            &BrowserHandoffCompleteRequest {
                by: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("handoff completes");
    assert_eq!(
        response.handoff.expect("handoff").status,
        BrowserHandoffStatus::Completed
    );
    let lease = response.lease.expect("new agent lease");
    assert_eq!(lease.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(lease.owner_id, "agent-route");
    assert_eq!(lease.status, LeaseStatus::Active);
    assert!(lease.fencing_token >= 1);
    let resolved = handoff
        .await
        .expect("handoff task joins")
        .expect("handoff resolves");
    let resolved_handoff = resolved.handoff.expect("resolved handoff");
    assert_eq!(resolved_handoff.handoff_id, handoff_id);
    assert_eq!(resolved_handoff.status, BrowserHandoffStatus::Completed);
    assert_eq!(resolved.session.status, BrowserSessionStatus::Active);

    let recorded = publisher.events.lock_or_recover();
    assert!(
        recorded.iter().any(|event| matches!(
            event,
            ServerEvent::BrowserSessionUpdated { session }
                if session.handoff.as_ref().is_some_and(|handoff| handoff.handoff_id == handoff_id
                    && handoff.status == BrowserHandoffStatus::Completed)
        )),
        "BrowserSessionUpdated with the completed handoff must route through the publisher"
    );
    assert!(
        !recorded
            .iter()
            .any(|event| matches!(event, ServerEvent::BrowserApprovalRequested { .. })),
        "human handoff must not emit BrowserApprovalRequested"
    );
}

async fn wait_for_handoff_status(
    service: &BrowserService,
    session_id: &str,
    status: BrowserHandoffStatus,
) -> braid_protocol::browser::BrowserHandoff {
    for _ in 0..200 {
        let current = service
            .current_handoff(session_id)
            .await
            .expect("current handoff");
        if let Some(handoff) = current.handoff
            && handoff.status == status
        {
            return handoff;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("handoff for session `{session_id}` never reached {status:?}");
}

#[tokio::test]
async fn handoff_request_takeover_complete_wakes_waiter_with_fresh_token() {
    let (_dir, service, _engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();

    let acquired = service
        .acquire_control(&session_id, "agent-1", false, Some(60_000))
        .await
        .expect("agent acquires primary control");
    assert!(!acquired.queued);
    let first_token = acquired.lease.expect("active lease").fencing_token;

    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "complete the login challenge",
                None,
                Some("turn-login".to_owned()),
                Some("continue checkout after login".to_owned()),
                None,
                Some("agent-1"),
            )
            .await
    });

    let handoff =
        wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    assert_eq!(handoff.reason, "complete the login challenge");
    assert_eq!(
        handoff.next_step.as_deref(),
        Some("continue checkout after login")
    );
    assert_eq!(handoff.requested_by, "agent-1");
    assert_eq!(handoff.turn_id.as_deref(), Some("turn-login"));
    assert_eq!(
        handoff.expires_at - handoff.created_at,
        15 * 60 * 1000,
        "default handoff timeout must be 15 minutes"
    );
    assert!(
        service
            .approvals()
            .await
            .expect("approvals")
            .approvals
            .is_empty(),
        "request_human_handoff must not create BrowserApproval rows"
    );
    let waiting_session = service.get_session(&session_id).await.expect("session");
    assert_eq!(waiting_session.status, BrowserSessionStatus::WaitingHuman);
    assert_eq!(
        waiting_session
            .handoff
            .as_ref()
            .map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Waiting)
    );
    let blocked = service
        .act_as(
            &session_id,
            &BrowserActRequest {
                fencing_token: first_token,
                kind: BrowserActionKind::Click,
                ..Default::default()
            },
            "agent-1",
            "test.act",
        )
        .await
        .expect_err("agent actions pause while a handoff is active");
    assert!(
        matches!(blocked, BrowserError::HumanHandoffRequired(_)),
        "expected HumanHandoffRequired, got {blocked:?}"
    );

    let takeover = service
        .takeover(
            &session_id,
            &BrowserTakeoverRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human takeover");
    assert_eq!(
        takeover.lease.as_ref().map(|lease| lease.owner_kind),
        Some(LeaseOwnerKind::Human)
    );
    let processing =
        wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::HumanProcessing).await;
    assert_eq!(processing.handoff_id, handoff.handoff_id);
    let processing_session = service.get_session(&session_id).await.expect("session");
    assert_eq!(
        processing_session.status,
        BrowserSessionStatus::WaitingHuman
    );

    let completed = service
        .complete_handoff(
            &session_id,
            &BrowserHandoffCompleteRequest {
                by: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("complete handoff");
    let completed_handoff = completed.handoff.clone().expect("handoff");
    assert_eq!(completed_handoff.status, BrowserHandoffStatus::Completed);
    assert_eq!(
        completed_handoff.completed_by.as_deref(),
        Some("human:test")
    );
    assert!(completed_handoff.completed_at.is_some());
    assert_eq!(completed.session.status, BrowserSessionStatus::Active);
    assert_eq!(
        completed
            .session
            .handoff
            .as_ref()
            .map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Completed)
    );
    let new_lease = completed.lease.clone().expect("fresh agent lease");
    assert_eq!(new_lease.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(new_lease.owner_id, "agent-1");
    assert_eq!(new_lease.status, LeaseStatus::Active);
    assert!(
        new_lease.fencing_token > first_token,
        "completion must issue a fresh fencing token"
    );
    storage
        .validate_browser_lease(&session_id, new_lease.fencing_token, braid_core::now_ms())
        .await
        .expect("new token must validate");
    assert!(
        storage
            .validate_browser_lease(&session_id, first_token, braid_core::now_ms())
            .await
            .is_err(),
        "old token must be fenced out"
    );

    let duplicate = service
        .complete_handoff(&session_id, &BrowserHandoffCompleteRequest::default())
        .await
        .expect("duplicate complete is idempotent");
    let duplicate_lease = duplicate.lease.expect("existing lease");
    assert_eq!(duplicate_lease.fencing_token, new_lease.fencing_token);
    assert_eq!(duplicate_lease.lease_id, new_lease.lease_id);
    assert_eq!(
        duplicate.handoff.map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Completed)
    );

    let resolved = waiting
        .await
        .expect("waiting task joins")
        .expect("handoff resolves");
    let resolved_handoff = resolved.handoff.expect("resolved handoff");
    assert_eq!(resolved_handoff.handoff_id, handoff.handoff_id);
    assert_eq!(resolved_handoff.status, BrowserHandoffStatus::Completed);
    assert_eq!(resolved.session.status, BrowserSessionStatus::Active);
    let resolved_lease = resolved.lease.expect("resolved lease");
    assert_eq!(resolved_lease.fencing_token, new_lease.fencing_token);
    assert_eq!(resolved_lease.owner_id, "agent-1");
}

#[tokio::test]
async fn handoff_extend_cancel_and_expire_keep_terminal_states_without_agent_lease() {
    let (_dir, service, _engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();

    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "solve captcha",
                None,
                None,
                None,
                Some(5_000),
                Some("agent-1"),
            )
            .await
    });
    let handoff =
        wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;

    let queued_during_handoff = service
        .acquire_control(&session_id, "agent-x", false, None)
        .await
        .expect("acquire while handoff active");
    assert!(queued_during_handoff.queued);
    assert!(queued_during_handoff.lease.is_none());
    assert!(queued_during_handoff.queue_position.is_some());

    let extended = service
        .extend_handoff(
            &session_id,
            &BrowserHandoffExtendRequest {
                extend_ms: Some(60_000),
            },
        )
        .await
        .expect("extend handoff");
    let extended_handoff = extended.handoff.expect("extended handoff");
    assert_eq!(extended_handoff.status, BrowserHandoffStatus::Waiting);
    assert_eq!(extended_handoff.handoff_id, handoff.handoff_id);
    assert_eq!(
        extended_handoff.expires_at,
        handoff.expires_at + 60_000,
        "extend must move the deadline without ending the handoff"
    );
    assert!(
        service
            .current_handoff(&session_id)
            .await
            .expect("current")
            .handoff
            .is_some_and(|current| current.status == BrowserHandoffStatus::Waiting)
    );

    let cancelled = service
        .cancel_handoff(
            &session_id,
            &BrowserHandoffCancelRequest {
                by: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("cancel handoff");
    assert_eq!(
        cancelled.handoff.as_ref().map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Cancelled)
    );
    assert_eq!(cancelled.session.status, BrowserSessionStatus::Active);
    assert!(
        cancelled.lease.is_none(),
        "cancel must not auto-grant an agent lease"
    );
    let resolved = waiting
        .await
        .expect("waiting task joins")
        .expect("handoff resolves");
    assert_eq!(
        resolved.handoff.map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Cancelled)
    );
    assert!(resolved.lease.is_none());

    // A human takeover before cancelling releases the human lease without promoting anyone.
    let service_for_cancel = service.clone();
    let session_for_cancel = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_cancel
            .request_human_handoff(
                &session_for_cancel,
                "second handoff",
                None,
                None,
                None,
                Some(5_000),
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    service
        .takeover(
            &session_id,
            &BrowserTakeoverRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human takeover");
    let cancelled = service
        .cancel_handoff(&session_id, &BrowserHandoffCancelRequest::default())
        .await
        .expect("cancel after takeover");
    assert!(
        cancelled
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active
                && lease.owner_kind != LeaseOwnerKind::Agent),
        "cancel must release human control without granting an agent lease: {:?}",
        cancelled.lease
    );
    assert_eq!(cancelled.session.status, BrowserSessionStatus::Active);
    let _ = waiting.await.expect("joins").expect("resolves");

    // Expiry after human takeover releases human control but never returns the page to an agent.
    let service_for_expire = service.clone();
    let session_for_expire = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_expire
            .request_human_handoff(
                &session_for_expire,
                "expire this handoff",
                None,
                None,
                None,
                Some(400),
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    service
        .takeover(
            &session_id,
            &BrowserTakeoverRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human takeover");
    let expired = tokio::time::timeout(Duration::from_secs(3), waiting)
        .await
        .expect("handoff expires")
        .expect("task joins")
        .expect("expire resolves");
    assert_eq!(
        expired.handoff.map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Expired)
    );
    assert_eq!(expired.session.status, BrowserSessionStatus::Active);
    assert!(
        expired
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active
                && lease.owner_kind != LeaseOwnerKind::Agent),
        "expiry must not auto-return the page to an agent: {:?}",
        expired.lease
    );
    assert!(
        service
            .approvals()
            .await
            .expect("approvals")
            .approvals
            .is_empty()
    );
}

#[tokio::test]
async fn control_acquire_wait_queue_and_renew_match_real_state() {
    let (_dir, service, _engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();

    let first = service
        .acquire_control(&session_id, "agent-a", false, Some(60_000))
        .await
        .expect("agent-a acquires");
    assert!(!first.queued);
    let first_token = first.lease.expect("lease").fencing_token;

    let queued = service
        .acquire_control(&session_id, "agent-b", false, None)
        .await
        .expect("agent-b queues");
    assert!(queued.queued);
    assert!(
        queued.lease.is_none(),
        "queued acquire must not expose a lease"
    );
    assert_eq!(queued.queue_position, Some(1));

    let timed_out = service
        .wait_for_control(&session_id, "agent-b", Some(60), None)
        .await
        .expect("wait times out queued");
    assert!(timed_out.queued);
    assert!(timed_out.lease.is_none());
    assert_eq!(timed_out.queue_position, Some(1));

    let human = service
        .takeover(
            &session_id,
            &BrowserTakeoverRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human takeover");
    let human_token = human.lease.expect("human lease").fencing_token;
    assert!(human_token > first_token);

    let service_for_wait = service.clone();
    let session_for_wait = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_wait
            .wait_for_control(&session_for_wait, "agent-b", Some(2_000), None)
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    service
        .release_control(
            &session_id,
            &BrowserReleaseControlRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human releases");
    let acquired = tokio::time::timeout(Duration::from_secs(3), waiting)
        .await
        .expect("wait resolves after release")
        .expect("task joins")
        .expect("wait succeeds");
    assert!(!acquired.queued);
    let lease = acquired.lease.expect("wait returns active lease");
    assert_eq!(lease.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(lease.owner_id, "agent-b");
    assert_eq!(lease.status, LeaseStatus::Active);
    assert!(lease.fencing_token > human_token);

    let renewed = service
        .renew_control(&session_id, lease.fencing_token, Some(5_000))
        .await
        .expect("renew lease");
    let renewed_lease = renewed.lease.expect("renewed lease");
    assert_eq!(renewed_lease.status, LeaseStatus::Active);
    assert_eq!(renewed_lease.owner_id, "agent-b");
    assert!(renewed_lease.fencing_token > lease.fencing_token);
    storage
        .validate_browser_lease(
            &session_id,
            renewed_lease.fencing_token,
            braid_core::now_ms(),
        )
        .await
        .expect("renewed token validates");
    assert!(
        storage
            .validate_browser_lease(&session_id, lease.fencing_token, braid_core::now_ms())
            .await
            .is_err(),
        "renew advances the fencing token"
    );
    let error = service
        .renew_control(&session_id, lease.fencing_token, None)
        .await
        .expect_err("stale token cannot renew");
    let message = error.to_string();
    assert!(message.contains("browser_control"), "{message}");
    assert!(
        message.contains("renew") || message.contains("acquire"),
        "revoked errors must include recovery hints: {message}"
    );
}

#[tokio::test]
async fn handoff_expiry_and_cancel_release_pre_existing_agent_lease_without_promoting() {
    let (_dir, service, _engine, storage) = service_rig().await;

    // Expiry while an agent lease was active before the handoff started.
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();
    let acquired = service
        .acquire_control(&session_id, "agent-1", false, Some(60_000))
        .await
        .expect("agent acquires primary control");
    let old_token = acquired.lease.expect("active lease").fencing_token;

    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "complete login",
                None,
                None,
                None,
                Some(250),
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    let queued = service
        .acquire_control(&session_id, "agent-2", false, None)
        .await
        .expect("second agent queues during handoff");
    assert!(queued.queued);
    assert!(queued.lease.is_none());

    let expired = tokio::time::timeout(Duration::from_secs(3), waiting)
        .await
        .expect("handoff expires")
        .expect("task joins")
        .expect("handoff resolves");
    assert_eq!(
        expired.handoff.map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Expired)
    );
    assert!(
        expired
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "expiry must not leave an active lease: {:?}",
        expired.lease
    );
    let persisted = storage
        .get_browser_lease(&session_id)
        .await
        .expect("lease read");
    assert!(
        persisted
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "queued agent-2 must not be promoted by expiry: {persisted:?}"
    );
    assert!(
        storage
            .validate_browser_lease(&session_id, old_token, braid_core::now_ms())
            .await
            .is_err(),
        "pre-existing agent fencing token must be invalidated on expiry"
    );
    let rejected = service
        .act_as(
            &session_id,
            &BrowserActRequest {
                fencing_token: old_token,
                kind: BrowserActionKind::Click,
                ..Default::default()
            },
            "agent-1",
            "test.act",
        )
        .await
        .expect_err("old agent token must not act after handoff expiry");
    assert!(
        matches!(rejected, BrowserError::ControlRevoked),
        "expected ControlRevoked, got {rejected:?}"
    );

    // Cancellation during a handoff also invalidates a pre-existing agent lease.
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();
    let acquired = service
        .acquire_control(&session_id, "agent-1", false, Some(60_000))
        .await
        .expect("agent acquires primary control");
    let old_token = acquired.lease.expect("active lease").fencing_token;
    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "complete captcha",
                None,
                None,
                None,
                None,
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    let cancelled = service
        .cancel_handoff(&session_id, &BrowserHandoffCancelRequest::default())
        .await
        .expect("cancel handoff");
    assert_eq!(
        cancelled.handoff.as_ref().map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Cancelled)
    );
    assert!(
        cancelled
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "cancel must release the active lease: {:?}",
        cancelled.lease
    );
    assert!(
        storage
            .validate_browser_lease(&session_id, old_token, braid_core::now_ms())
            .await
            .is_err(),
        "pre-existing agent fencing token must be invalidated on cancel"
    );
    let resolved = waiting
        .await
        .expect("task joins")
        .expect("handoff resolves");
    assert_eq!(
        resolved.handoff.map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Cancelled)
    );
}

#[tokio::test]
async fn overdue_handoff_expires_before_complete_or_extend() {
    let (_dir, service, _engine, storage) = service_rig().await;

    // complete_handoff on an overdue handoff expires it and refuses to issue an agent lease.
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();
    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiter = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "overdue complete",
                None,
                None,
                None,
                Some(300),
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    waiter.abort();
    let _ = waiter.await;
    tokio::time::sleep(Duration::from_millis(450)).await;

    let error = service
        .complete_handoff(&session_id, &BrowserHandoffCompleteRequest::default())
        .await
        .expect_err("overdue handoff cannot be completed");
    assert!(
        matches!(error, BrowserError::InvalidRequest(_)),
        "expected InvalidRequest, got {error:?}"
    );
    assert!(error.to_string().contains("expired"), "{error}");
    let current = service
        .current_handoff(&session_id)
        .await
        .expect("current handoff");
    assert_eq!(
        current.handoff.as_ref().map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Expired)
    );
    assert_eq!(current.session.status, BrowserSessionStatus::Active);
    assert!(
        current
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "expired completion must not issue an agent lease: {:?}",
        current.lease
    );
    assert!(
        storage
            .get_browser_lease(&session_id)
            .await
            .expect("lease read")
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "no active lease may be persisted after overdue completion"
    );

    // extend_handoff on an overdue handoff expires it instead of moving the deadline.
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();
    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiter = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "overdue extend",
                None,
                None,
                None,
                Some(300),
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    waiter.abort();
    let _ = waiter.await;
    tokio::time::sleep(Duration::from_millis(450)).await;

    let error = service
        .extend_handoff(
            &session_id,
            &BrowserHandoffExtendRequest {
                extend_ms: Some(60_000),
            },
        )
        .await
        .expect_err("overdue handoff cannot be extended");
    assert!(
        matches!(error, BrowserError::InvalidRequest(_)),
        "expected InvalidRequest, got {error:?}"
    );
    assert!(error.to_string().contains("expired"), "{error}");
    let current = service
        .current_handoff(&session_id)
        .await
        .expect("current handoff");
    let handoff = current.handoff.expect("handoff");
    assert_eq!(handoff.status, BrowserHandoffStatus::Expired);
    assert_eq!(current.session.status, BrowserSessionStatus::Active);
    assert!(
        current
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "overdue extend must not issue an agent lease: {:?}",
        current.lease
    );
    assert!(
        storage
            .get_browser_lease(&session_id)
            .await
            .expect("lease read")
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "no active lease may be persisted after overdue extend"
    );
}

#[tokio::test]
async fn close_session_cancels_active_handoff_and_wakes_waiter() {
    let (_dir, service, _engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();
    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "wait before close",
                None,
                None,
                None,
                None,
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    service
        .close_session(&session_id)
        .await
        .expect("session closes");

    let resolved = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .expect("handoff waiter must exit when the session closes")
        .expect("task joins")
        .expect("handoff resolves");
    let handoff = resolved.handoff.expect("handoff");
    assert_eq!(handoff.status, BrowserHandoffStatus::Cancelled);
    assert_eq!(handoff.completed_by.as_deref(), Some("session_closed"));
    assert_eq!(resolved.session.status, BrowserSessionStatus::Closed);
    assert!(
        resolved
            .lease
            .as_ref()
            .is_none_or(|lease| lease.status != LeaseStatus::Active),
        "closed session must have no active lease: {:?}",
        resolved.lease
    );
    let stored = service.get_session(&session_id).await.expect("session");
    assert_eq!(stored.status, BrowserSessionStatus::Closed);
    assert_eq!(
        stored.handoff.as_ref().map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Cancelled)
    );
    assert!(
        storage
            .get_browser_lease(&session_id)
            .await
            .expect("lease read")
            .is_none_or(|lease| lease.status != LeaseStatus::Active)
    );
}

#[tokio::test]
async fn release_control_completes_active_handoff_and_returns_agent_lease() {
    let (_dir, service, _engine, storage) = service_rig().await;
    let session = open_session(&service).await;
    let session_id = session.session_id.clone();

    let service_for_handoff = service.clone();
    let session_for_handoff = session_id.clone();
    let waiting = tokio::spawn(async move {
        service_for_handoff
            .request_human_handoff(
                &session_for_handoff,
                "legacy done resumes agent",
                None,
                None,
                None,
                None,
                Some("agent-1"),
            )
            .await
    });
    wait_for_handoff_status(&service, &session_id, BrowserHandoffStatus::Waiting).await;
    service
        .takeover(
            &session_id,
            &BrowserTakeoverRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("human takeover");

    let released = service
        .release_control(
            &session_id,
            &BrowserReleaseControlRequest {
                actor_id: Some("human:test".to_owned()),
            },
        )
        .await
        .expect("legacy release completes the active handoff");
    assert!(!released.queued);
    let lease = released.lease.expect("fresh agent lease");
    assert_eq!(lease.owner_kind, LeaseOwnerKind::Agent);
    assert_eq!(lease.owner_id, "agent-1");
    assert_eq!(lease.status, LeaseStatus::Active);
    storage
        .validate_browser_lease(&session_id, lease.fencing_token, braid_core::now_ms())
        .await
        .expect("returned agent token validates");

    let resolved = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .expect("handoff waiter wakes after legacy release")
        .expect("task joins")
        .expect("handoff resolves");
    let handoff = resolved.handoff.expect("handoff");
    assert_eq!(handoff.status, BrowserHandoffStatus::Completed);
    assert_eq!(handoff.completed_by.as_deref(), Some("human:test"));
    assert_eq!(
        resolved
            .session
            .handoff
            .as_ref()
            .map(|handoff| handoff.status),
        Some(BrowserHandoffStatus::Completed)
    );
}
