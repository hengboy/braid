//! Full BrowserService seam tests: cross-domain upload clearing, approved upload submission and
//! sensitive-page screenshot/snapshot masking.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use braid_browser::engine::{
    BrowserDiscovery, BrowserDiscoveryConfig, BrowserEngine, BrowserLaunchConfig,
    BrowserSpaceRuntime, NavigationOutcome, ScreencastConfig,
};
use braid_browser::{
    BrowserError, BrowserSandboxConfig, BrowserService, BrowserServiceConfig, BrowserSpaceConfig,
    SnapshotRequest,
};
use braid_core::runtime::EventBus;
use braid_core::storage::{Storage, StorageConfig};
use braid_protocol::browser::{
    BrowserActRequest, BrowserActResponse, BrowserAction, BrowserActionResult, BrowserCapabilities,
    BrowserDisplayMode, BrowserFindRequest, BrowserHistoryResponse, BrowserHostFacts,
    BrowserPolicy, BrowserScreenshotRequest, BrowserScreenshotResponse, BrowserSession,
    BrowserSessionStatus, BrowserSnapshot, BrowserSnapshotFormat, BrowserSnapshotNode,
    BrowserUploadStageRequest, BrowserUploadSubmitRequest, BrowserZoomRequest,
    CreateBrowserSpaceRequest, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    StartBrowserSubagentRequest,
};
use braid_protocol::domain::ServerEvent;
use serde_json::json;
use tempfile::TempDir;

#[derive(Default)]
struct FakeEngine {
    sessions: Mutex<HashMap<String, BrowserSession>>,
    uploads: Mutex<Vec<String>>,
    stopped_spaces: Mutex<Vec<String>>,
    screenshot_calls: AtomicUsize,
    snapshot_calls: AtomicUsize,
    find_calls: Mutex<Vec<(String, bool, bool)>>,
    zoom_values: Mutex<Vec<u32>>,
    zoom_percent: AtomicUsize,
    counter: AtomicUsize,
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
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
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
        };
        self.sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(session.session_id.clone(), session.clone());
        Ok(session)
    }

    async fn close_session(&self, session_id: &str) -> braid_browser::BrowserResult<()> {
        self.sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(session_id);
        Ok(())
    }

    async fn navigate(
        &self,
        session_id: &str,
        request: &NavigateBrowserRequest,
        _policy: &BrowserPolicy,
    ) -> braid_browser::BrowserResult<NavigationOutcome> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let session = sessions
            .get_mut(session_id)
            .ok_or_else(|| BrowserError::NotFound(format!("browser session `{session_id}`")))?;
        session.url = request.url.clone();
        session.updated_at = braid_core::now_ms();
        let updated = session.clone();
        Ok(NavigationOutcome {
            session: updated.clone(),
            final_url: request.url.clone(),
            title: updated.title.clone(),
            navigation_occurred: true,
            policy_decision: PolicyDecision::Allow,
            policy_rule_id: None,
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
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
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
        if let Some(text) = &request.text {
            self.uploads
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(text.clone());
        }
        Ok(BrowserActResponse {
            action: BrowserAction {
                action_id: "fake-action".to_owned(),
                session_id: session_id.to_owned(),
                actor: "fake".to_owned(),
                tool: "browser_act".to_owned(),
                action_kind: request.kind,
                result_status: BrowserActionResult::Ok,
                host_facts: BrowserHostFacts {
                    facts: vec!["fake upload".to_owned()],
                    ..Default::default()
                },
                ..Default::default()
            },
            snapshot: None,
        })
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

    async fn find_in_page(
        &self,
        _session_id: &str,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> braid_browser::BrowserResult<(u32, u32)> {
        self.find_calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push((text.to_owned(), forward, find_next));
        if text.trim().is_empty() {
            Ok((0, 0))
        } else {
            Ok((3, 2))
        }
    }

    async fn set_zoom(&self, _session_id: &str, percent: u32) -> braid_browser::BrowserResult<()> {
        self.zoom_values
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .push(percent);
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
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .contains(&existing.space_id),
        "normalizing an existing headful space must stop it before relaunch"
    );
}

#[tokio::test]
async fn shutdown_stops_every_persisted_browser_space() {
    let (_dir, service, engine, _storage) = service_rig().await;
    let session = open_session(&service).await;
    service.shutdown().await;
    let stopped = engine
        .stopped_spaces
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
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
async fn service_submit_upload_requires_approval_and_forwards_resolved_sandbox_paths() {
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

    let service_for_responder = service.clone();
    let submit_request = BrowserUploadSubmitRequest {
        staged_file_ids: vec![staged_id],
        fencing_token: lease.fencing_token,
    };
    let submit = service.submit_upload(&session.session_id, &submit_request);
    let responder = async move {
        for _ in 0..200 {
            let pending = service_for_responder
                .approvals()
                .await
                .expect("approvals list")
                .approvals;
            if let Some(approval) = pending.first() {
                service_for_responder
                    .respond_approval(
                        &approval.approval_id,
                        &braid_protocol::browser::BrowserApprovalRespondRequest {
                            approved: true,
                            decided_by: Some("test-human".to_owned()),
                        },
                    )
                    .await
                    .expect("approval resolved");
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("upload approval was not requested");
    };
    let (result, ()) = tokio::join!(submit, responder);
    let response = result.expect("approved upload succeeds");
    assert!(response.approval_id.is_some());

    let forwarded = engine
        .uploads
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    assert_eq!(forwarded.len(), 1, "engine must receive one upload action");
    let paths: Vec<String> = serde_json::from_str(&forwarded[0]).expect("path list JSON");
    assert_eq!(paths, vec![staged.sandbox_path]);
    assert!(json!({ "sandbox_path": paths[0] }).is_object());
}

#[tokio::test]
async fn service_agent_screenshot_and_snapshot_mask_sensitive_pages() {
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
        .expect("agent screenshot returns a masked placeholder");
    assert_eq!(screenshot.mime, "image/png");
    assert_ne!(screenshot.blob_sha256, "raw-screenshot-sha");
    assert_eq!(
        screenshot.blob_sha256,
        braid_browser::engine::chromium::masked_screenshot_response(1280, 800, false).blob_sha256
    );
    assert_eq!(engine.screenshot_calls.load(Ordering::Relaxed), 0);
    let action = screenshot.action.expect("screenshot action recorded");
    assert!(
        action.host_facts.masked,
        "screenshot host_facts.masked must be true"
    );

    let snapshot_response = service
        .snapshot_as(&session.session_id, &SnapshotRequest::default(), "agent")
        .await
        .expect("agent snapshot masked");
    let snapshot = snapshot_response;
    let serialized = serde_json::to_string(&snapshot).expect("snapshot JSON");
    assert!(!serialized.contains("super-secret-password"));
    assert!(!serialized.contains("token=leak"));
    assert_eq!(snapshot.node_count, 0);
    assert!(snapshot.nodes.is_empty());
    assert_eq!(snapshot.screenshot_blob_sha256, None);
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
    assert!(snapshot_action.host_facts.masked);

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
        engine
            .find_calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_slice(),
        &[("needle".to_owned(), false, true)]
    );

    let cleared = service
        .find_in_page(&session.session_id, &BrowserFindRequest::default())
        .await
        .expect("empty find clears");
    assert_eq!(cleared.matches_count, 0);
    assert_eq!(cleared.active_match_ordinal, 0);
    assert_eq!(
        engine
            .find_calls
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .last()
            .cloned(),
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
        engine
            .zoom_values
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_slice(),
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
