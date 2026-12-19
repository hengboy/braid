#![cfg(unix)]

//! Authenticated forge analysis, cache and merge route coverage driven by a fake `gh` script.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::LightweightKind;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_git::GitForgeReadService;
use braid_protocol::host::HostKind;
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const PR_VIEW: &str = r#"{"number":7,"title":"Ledger fix","body":"Fixes ledger drift","url":"https://github.com/o/r/pull/7","state":"OPEN","author":{"login":"alice"},"headRefName":"feat/ledger","baseRefName":"main","updatedAt":"2026-12-18T00:00:00Z","additions":12,"deletions":3,"changedFiles":2,"files":[{"path":"src/lib.rs","additions":10,"deletions":1},{"path":"src/app.rs","additions":2,"deletions":2}],"statusCheckRollup":[{"name":"build","status":"COMPLETED","conclusion":"SUCCESS"},{"name":"lint","status":"COMPLETED","conclusion":"FAILURE"}]}"#;

const ISSUE_VIEW: &str = r#"{"number":9,"title":"Fix search","body":"Search returns stale results after a manual refresh, see src/search.rs","url":"https://github.com/o/r/issues/9","state":"OPEN","author":{"login":"bob"},"labels":[{"name":"bug"}],"comments":[{"author":{"login":"carol"},"body":"Reproduced with src/search.rs"}]}"#;

struct Rig {
    dir: TempDir,
    storage: Storage,
    router: axum::Router,
    project_id: String,
    provider: Arc<MockProvider>,
}

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

fn git(dir: &Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git must exist");
    assert!(status.success(), "git {arguments:?} failed");
}

fn fake_gh_script(dir: &Path) -> String {
    format!(
        r#"case "$1 $2" in
  "pr view")
    if [ -f "{dir}/pr-view.json" ]; then cat "{dir}/pr-view.json"; else printf '%s\n' '{pr_view}'; fi
    ;;
  "pr diff")
    printf '%s\n' 'diff --git a/src/lib.rs b/src/lib.rs
+let changed = true;'
    ;;
  "issue view")
    if [ -f "{dir}/issue-view.json" ]; then cat "{dir}/issue-view.json"; else printf '%s\n' '{issue_view}'; fi
    ;;
  "pr merge")
    printf '%s\n' "$@" > "{dir}/merge-args.txt"
    if [ -f "{dir}/merge-failure" ]; then cat "{dir}/merge-failure" >&2; exit 1; fi
    exit 0
    ;;
esac"#,
        dir = dir.display(),
        pr_view = PR_VIEW,
        issue_view = ISSUE_VIEW,
    )
}

fn executable_gh(dir: &Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("fake-gh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake gh");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("executable");
    path
}

async fn open_rig() -> Rig {
    let dir = TempDir::new().expect("temp dir");
    let storage = Storage::open(config(dir.path()))
        .await
        .expect("storage opens");
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let identity = HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
    let provider = Arc::new(MockProvider::new("codex", Default::default()));
    let providers: Arc<dyn braid_core::ports::ProviderRegistry> =
        Arc::new(MockRegistry::new(vec![provider.clone()]));
    let runtime = Runtime::spawn(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig::default(),
    )
    .await
    .expect("runtime spawns");
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).expect("project root");
    git(&root, &["init", "-q"]);
    git(
        &root,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    let project = storage
        .create_project("Demo", root.to_str().expect("utf8"), "main")
        .await
        .expect("project created");
    let gh = executable_gh(dir.path(), &fake_gh_script(dir.path()));
    let ports = RuntimePorts {
        forge: Arc::new(GitForgeReadService::with_gh_executable(gh)),
        ..RuntimePorts::default()
    };
    let collaborators = ServerCollaborators {
        ports,
        data_dir: dir.path().to_path_buf(),
        ..ServerCollaborators::default()
    };
    let state = ServerState::with_collaborators(
        storage.clone(),
        tokens,
        pairing,
        blobs,
        runtime.clone(),
        providers,
        identity,
        ServerConfig {
            bind: "127.0.0.1:0".parse().expect("loopback"),
            web_dist: None,
            allowed_origins: Vec::new(),
            allow_non_loopback: false,
            pairing_required: false,
            host_kind: HostKind::LocalEmbedded,
            ws_delta_coalesce_ms: 10,
        },
        collaborators,
    );
    Rig {
        dir,
        storage,
        router: build_router(state),
        project_id: project.project_id,
        provider,
    }
}

fn request(method: &str, path: &str, body: Option<Value>, authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if authenticated {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    let body = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let mut request = builder.body(body).expect("request");
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    request
}

async fn send(rig: &Rig, request: Request<Body>) -> (StatusCode, Value) {
    let response = rig
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

async fn post(rig: &Rig, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    send(rig, request("POST", path, body, true)).await
}

#[tokio::test]
async fn forge_analysis_and_merge_routes_require_authentication() {
    let rig = open_rig().await;
    let cases = [
        (
            format!("/api/projects/{}/pull-requests/7/prereview", rig.project_id),
            Some(json!({})),
        ),
        (
            format!("/api/projects/{}/issues/9/research", rig.project_id),
            Some(json!({})),
        ),
        (
            format!("/api/projects/{}/pull-requests/7/merge", rig.project_id),
            None,
        ),
    ];
    for (path, body) in cases {
        let (status, _) = send(&rig, request("POST", &path, body, false)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn prereview_returns_local_analysis_and_recomputes_when_context_changes() {
    let rig = open_rig().await;
    let path = format!("/api/projects/{}/pull-requests/7/prereview", rig.project_id);
    let (status, body) = post(&rig, &path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["provider_id"], json!("local"));
    assert_eq!(body["result"]["risk"], json!("low"));
    let summary = body["result"]["summary"].as_str().expect("summary");
    assert!(summary.contains("Ledger fix"), "summary: {summary}");
    assert_eq!(body["result"]["files"], json!(["src/lib.rs", "src/app.rs"]));
    let ci_note = body["result"]["ci_note"].as_str().expect("ci note");
    assert!(ci_note.contains("1 failing (lint)"), "ci note: {ci_note}");
    let focus = body["result"]["focus"].as_array().expect("focus");
    assert!(
        focus.iter().any(|item| item
            .as_str()
            .is_some_and(|text| text.contains("Resolve failing CI check: lint"))),
        "focus must name the failing check: {focus:?}"
    );
    let first_created = body["created_at"].as_i64().expect("created_at");
    assert!(first_created > 0);

    let record = rig
        .storage
        .get_forge_analysis(&rig.project_id, "prereview", 7)
        .await
        .expect("cached row query")
        .expect("cached row exists");
    assert_eq!(record.provider_id, "local");
    assert_eq!(record.updated_at, first_created);
    let first_fingerprint = record.fingerprint.clone();

    tokio::time::sleep(Duration::from_millis(5)).await;
    let changed = PR_VIEW.replace("Ledger fix", "Ledger fix v2");
    std::fs::write(rig.dir.path().join("pr-view.json"), changed).expect("changed context");
    let (status, body) = post(&rig, &path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    let summary = body["result"]["summary"].as_str().expect("summary");
    assert!(summary.contains("Ledger fix v2"), "summary: {summary}");
    let second_created = body["created_at"].as_i64().expect("created_at");
    assert!(second_created > first_created);

    let record = rig
        .storage
        .get_forge_analysis(&rig.project_id, "prereview", 7)
        .await
        .expect("cached row query")
        .expect("cached row exists");
    assert_ne!(record.fingerprint, first_fingerprint);
    assert_eq!(record.updated_at, second_created);
}

#[tokio::test]
async fn prereview_uses_provider_json_and_serves_cache_without_rerun() {
    let rig = open_rig().await;
    rig.provider.queue_lightweight(Ok(
        r#"{"risk":"high","summary":"Provider review","files":["src/lib.rs"],"ci_note":"CI green","focus":["Check edge cases"]}"#
            .to_owned(),
    ));
    let path = format!("/api/projects/{}/pull-requests/7/prereview", rig.project_id);
    let body = json!({
        "runner": {"provider_id": "codex", "model_id": "model-a", "reasoning_effort": "high"}
    });
    let (status, first) = post(&rig, &path, Some(body.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["provider_id"], json!("codex"));
    assert_eq!(first["result"]["risk"], json!("high"));
    assert_eq!(first["result"]["summary"], json!("Provider review"));
    assert_eq!(first["result"]["focus"], json!(["Check edge cases"]));
    let requests = rig.provider.lightweight_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].kind, LightweightKind::Prereview);
    let first_created = first["created_at"].as_i64().expect("created_at");

    tokio::time::sleep(Duration::from_millis(5)).await;
    let (status, second) = post(&rig, &path, Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["provider_id"], json!("codex"));
    assert_eq!(second["result"]["summary"], json!("Provider review"));
    assert_eq!(second["created_at"].as_i64(), Some(first_created));
    assert_eq!(
        rig.provider.lightweight_requests().len(),
        1,
        "a matching fingerprint must serve the cache without calling the provider again"
    );
}

#[tokio::test]
async fn research_returns_local_analysis_and_provider_json_when_available() {
    let local_rig = open_rig().await;
    let local_path = format!("/api/projects/{}/issues/9/research", local_rig.project_id);
    let (status, body) = post(&local_rig, &local_path, Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["provider_id"], json!("local"));
    assert_eq!(body["result"]["feasible"], json!("likely"));
    assert_eq!(body["result"]["estimate"], json!("small"));
    assert!(
        body["result"]["summary"]
            .as_str()
            .expect("summary")
            .contains("Fix search")
    );
    assert!(
        body["result"]["files"]
            .as_array()
            .expect("files")
            .iter()
            .any(|value| value == "src/search.rs")
    );
    assert!(!body["result"]["plan"].as_array().expect("plan").is_empty());
    assert!(
        !body["result"]["split"]
            .as_array()
            .expect("split")
            .is_empty()
    );
    assert!(
        body["result"]["risks"]
            .as_array()
            .expect("risks")
            .iter()
            .any(|value| value
                .as_str()
                .is_some_and(|text| text.contains("regression test")))
    );

    let fallback_rig = open_rig().await;
    fallback_rig
        .provider
        .queue_lightweight(Ok("not a json object".to_owned()));
    let fallback_path = format!(
        "/api/projects/{}/issues/9/research",
        fallback_rig.project_id
    );
    let (status, body) = post(
        &fallback_rig,
        &fallback_path,
        Some(json!({"runner": {"provider_id": "codex"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["provider_id"],
        json!("local"),
        "malformed provider output must degrade honestly to local"
    );

    let provider_rig = open_rig().await;
    provider_rig.provider.queue_lightweight(Ok(
        r#"{"feasible":"likely","summary":"Provider research","files":["src/search.rs"],"plan":["step"],"risks":["risk"],"split":["part"],"estimate":"medium"}"#
            .to_owned(),
    ));
    let provider_path = format!(
        "/api/projects/{}/issues/9/research",
        provider_rig.project_id
    );
    let request_body = json!({"runner": {"provider_id": "codex"}});
    let (status, first) = post(&provider_rig, &provider_path, Some(request_body.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["provider_id"], json!("codex"));
    assert_eq!(first["result"]["summary"], json!("Provider research"));
    assert_eq!(first["result"]["estimate"], json!("medium"));
    assert_eq!(
        provider_rig.provider.lightweight_requests()[0].kind,
        LightweightKind::Research
    );

    let (status, second) = post(&provider_rig, &provider_path, Some(request_body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["provider_id"], json!("codex"));
    assert_eq!(second["created_at"], first["created_at"]);
    assert_eq!(provider_rig.provider.lightweight_requests().len(), 1);
}

#[tokio::test]
async fn forge_analysis_validates_runner_provider_number_and_project() {
    let rig = open_rig().await;
    let path = format!("/api/projects/{}/pull-requests/7/prereview", rig.project_id);
    let (status, body) = post(
        &rig,
        &path,
        Some(json!({"runner": {"provider_id": "missing"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!("validation_failed"));

    let research_path = format!("/api/projects/{}/issues/9/research", rig.project_id);
    let (status, _) = post(
        &rig,
        &research_path,
        Some(json!({"runner": {"provider_id": "missing"}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let bad_number = format!(
        "/api/projects/{}/pull-requests/not-a-number/prereview",
        rig.project_id
    );
    let (status, body) = post(&rig, &bad_number, Some(json!({}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], json!("validation_failed"));

    for path in [
        "/api/projects/no-such/pull-requests/7/prereview".to_owned(),
        "/api/projects/no-such/issues/9/research".to_owned(),
        "/api/projects/no-such/pull-requests/7/merge".to_owned(),
    ] {
        let body = if path.ends_with("/merge") {
            None
        } else {
            Some(json!({}))
        };
        let (status, _) = post(&rig, &path, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn merge_endpoint_runs_squash_merge_and_maps_failures() {
    let rig = open_rig().await;
    let path = format!("/api/projects/{}/pull-requests/7/merge", rig.project_id);
    let (status, body) = post(&rig, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["merged"], json!(true));
    let args = std::fs::read_to_string(rig.dir.path().join("merge-args.txt"))
        .expect("merge arguments recorded");
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args, vec!["pr", "merge", "7", "--squash"]);

    std::fs::write(
        rig.dir.path().join("merge-failure"),
        "GraphQL: Could not resolve to a PullRequest with the number of 7.\n",
    )
    .expect("failure fixture");
    let (status, body) = post(&rig, &path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], json!("not_found"));

    std::fs::write(
        rig.dir.path().join("merge-failure"),
        "Pull request is not mergeable: merge conflict\n",
    )
    .expect("conflict fixture");
    let (status, body) = post(&rig, &path, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!("invalid_state"));
}
