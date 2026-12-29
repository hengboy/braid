//! Behavior coverage for the authenticated sidebar read routes.
//! Traceability: REQ-003/AC-004, REQ-003/AC-005, REQ-010/AC-013, REQ-011/AC-014, REQ-012/AC-015.

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::now_ms;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_git::GitForgeReadService;
use braid_protocol::domain::TurnUsage;
use braid_protocol::host::HostKind;
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    _dir: TempDir,
    storage: Storage,
    router: axum::Router,
    project_id: String,
}

fn config(dir: &Path) -> StorageConfig {
    StorageConfig {
        data_dir: dir.to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    }
}

async fn rig(gh: Option<PathBuf>) -> Rig {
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
        Arc::new(MockRegistry::new(vec![provider]));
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
    let project = storage
        .create_project("Demo", root.to_str().expect("utf8"), "main")
        .await
        .expect("project created");
    let mut ports = RuntimePorts::default();
    if let Some(gh) = gh {
        ports.forge = Arc::new(GitForgeReadService::with_gh_executable(gh));
    }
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
        _dir: dir,
        storage,
        router: build_router(state),
        project_id: project.project_id,
    }
}

fn request(method: &str, path: &str, authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if authenticated {
        builder = builder.header("authorization", format!("Bearer {TOKEN}"));
    }
    builder.body(Body::empty()).expect("request")
}

async fn get(rig: &Rig, path: &str) -> (StatusCode, Value) {
    let mut req = request("GET", path, true);
    req.extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    let response = rig
        .router
        .clone()
        .oneshot(req)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

async fn thread_count(rig: &Rig) -> usize {
    let mut total = 0;
    for project in rig.storage.list_projects().await.expect("projects") {
        total += rig
            .storage
            .list_threads(&project.project_id)
            .await
            .expect("threads")
            .len();
    }
    total
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

async fn seed_thread(storage: &Storage, thread_id: &str, title: &str, ordinal: i64) {
    let now = now_ms() - ordinal * 1000;
    storage
        .execute_write(&format!(
            "INSERT INTO proj_threads \
             (thread_id, project_id, workspace_id, title, status, provider, model, \
              permission_mode, interaction_mode, queue_held, last_event_seq, updated_at) \
             VALUES ({}, {}, 'ws-seed', {}, 'completed', 'codex', 'model-a', 'supervised', \
             'normal', 0, 0, {now})",
            sql_text(thread_id),
            sql_text("p-seed"),
            sql_text(title)
        ))
        .await
        .expect("insert thread");
}

async fn seed_global_project(storage: &Storage) {
    let now = now_ms();
    storage
        .execute_write(&format!(
            "INSERT INTO proj_projects \
             (project_id, name, root_path, default_branch, created_at, updated_at) \
             VALUES ('p-seed', 'Seed', '/repos/seed', 'main', {now}, {now})"
        ))
        .await
        .expect("insert project");
    storage
        .execute_write(&format!(
            "INSERT INTO proj_workspaces \
             (workspace_id, project_id, kind, status, branch_name, worktree_path, created_at, updated_at) \
             VALUES ('ws-seed', 'p-seed', 'main', 'active', 'main', '/repos/seed', {now}, {now})"
        ))
        .await
        .expect("insert workspace");
}

#[tokio::test]
async fn sidebar_read_routes_require_authentication() {
    let rig = rig(None).await;
    let paths = [
        "/api/threads/search?q=needle",
        "/api/agent-team-workers",
        "/api/usage?days=7",
        &format!("/api/projects/{}/pull-requests", rig.project_id),
        &format!("/api/projects/{}/issues", rig.project_id),
    ];
    for path in paths {
        let mut req = request("GET", path, false);
        req.extensions_mut()
            .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
                [127, 0, 0, 1],
                51_515,
            ))));
        let response = rig
            .router
            .clone()
            .oneshot(req)
            .await
            .expect("router responds");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn agent_team_workers_route_lists_every_thread_and_status() {
    use braid_protocol::agent_team::{
        AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamTaskPacket,
        AgentTeamTriggerSource, AgentTeamWorkerStatus, AgentTeamWorkerSummary,
        AgentTeamWorktreeMergeState,
    };

    let rig = rig(None).await;
    seed_global_project(&rig.storage).await;
    seed_thread(&rig.storage, "t-workers-a", "a", 1).await;
    seed_thread(&rig.storage, "t-workers-b", "b", 2).await;

    let worker = |worker_id: &str,
                  parent_thread_id: &str,
                  status: AgentTeamWorkerStatus,
                  created_at: i64| AgentTeamWorkerSummary {
        worker_id: worker_id.to_owned(),
        short_id: worker_id.to_owned(),
        parent_thread_id: parent_thread_id.to_owned(),
        parent_turn_id: None,
        trigger_source: AgentTeamTriggerSource::LeadMcp,
        agent_id: Some("scout".to_owned()),
        title: format!("Worker {worker_id}"),
        provider: "codex".to_owned(),
        provider_session_id: None,
        model: "gpt-5".to_owned(),
        reasoning_effort: None,
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        isolation_mode: AgentTeamIsolationMode::SharedRead,
        workspace_id: "ws-seed".to_owned(),
        worktree_branch: None,
        worktree_merge_state: AgentTeamWorktreeMergeState::None,
        merge_conflict: None,
        task_packet: AgentTeamTaskPacket {
            goal: "inspect".to_owned(),
            ..Default::default()
        },
        status,
        verdict: None,
        reported_verdict: None,
        result_summary: None,
        error_code: None,
        error_message: None,
        usage: None,
        total_usage: None,
        changed_files: Vec::new(),
        verification_results: Vec::new(),
        tool_execution: Default::default(),
        routing_note: None,
        review_round: 0,
        summarized_to_lead: false,
        consumed_by_wait: false,
        item_count: 0,
        turn_count: 0,
        last_sequence: 0,
        created_at,
        started_at: None,
        finished_at: None,
        parent_worker_id: None,
        depth: 1,
        auto_feedback: true,
        playbook_run_id: None,
        direction: None,
        stage_id: None,
        latest_progress: None,
        latest_progress_percent: None,
        progress_updated_at: None,
        pending_decision: None,
    };

    for row in [
        worker(
            "w-a-running",
            "t-workers-a",
            AgentTeamWorkerStatus::Running,
            10,
        ),
        worker(
            "w-a-done",
            "t-workers-a",
            AgentTeamWorkerStatus::Completed,
            20,
        ),
        worker(
            "w-b-failed",
            "t-workers-b",
            AgentTeamWorkerStatus::Failed,
            30,
        ),
    ] {
        rig.storage
            .insert_agent_team_worker(&row)
            .await
            .expect("worker inserts");
    }

    let (status, body) = get(&rig, "/api/agent-team-workers").await;
    assert_eq!(status, StatusCode::OK);
    let workers = body["workers"].as_array().expect("workers array");
    let ids: Vec<&str> = workers
        .iter()
        .map(|row| row["worker_id"].as_str().expect("worker_id"))
        .collect();
    assert_eq!(ids, vec!["w-a-running", "w-a-done", "w-b-failed"]);
    let statuses: Vec<&str> = workers
        .iter()
        .map(|row| row["status"].as_str().expect("status"))
        .collect();
    assert_eq!(statuses, vec!["running", "completed", "failed"]);
}

#[tokio::test]
async fn search_route_clamps_parameters_and_keeps_like_characters_literal() {
    let rig = rig(None).await;
    seed_global_project(&rig.storage).await;
    for index in 0..60 {
        seed_thread(
            &rig.storage,
            &format!("t-{index:02}"),
            &format!("needle {index:02}"),
            index,
        )
        .await;
    }
    seed_thread(&rig.storage, "t-percent", "100% complete", 100).await;
    seed_thread(&rig.storage, "t-blank", "alpha", 101).await;

    let (status, body) = get(&rig, "/api/threads/search?q=%20needle%20&limit=999").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"].as_array().expect("results").len(), 50);
    let (_, limited) = get(&rig, "/api/threads/search?q=needle&limit=0").await;
    assert_eq!(limited["results"].as_array().expect("results").len(), 1);
    let (_, blank) = get(&rig, "/api/threads/search?q=%20%20%20").await;
    assert!(blank["results"].as_array().expect("results").is_empty());
    let (_, percent) = get(&rig, "/api/threads/search?q=%25").await;
    let ids: Vec<&str> = percent["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|row| row["thread_id"].as_str().expect("thread_id"))
        .collect();
    assert_eq!(ids, vec!["t-percent"]);
}

#[tokio::test]
async fn turns_route_pages_with_before_ordinal_and_limit_and_defaults_full() {
    let rig = rig(None).await;
    seed_global_project(&rig.storage).await;
    seed_thread(&rig.storage, "t-turns", "turns", 1).await;
    rig.storage
        .execute_write(
            "WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value + 1 FROM n WHERE value < 30) \
             INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort, \
              user_message_json, created_at, started_at, finished_at, assistant_message, \
              tool_calls_json, items_json) \
             SELECT 'turn-' || value, 't-turns', value, 'completed', 'codex', 'model-a', 'medium', \
              '{\"text\":\"seed\",\"attachments\":[]}', value, value, value, 'reply', '[]', '[]' \
             FROM n",
        )
        .await
        .expect("seed turns");

    let ordinals = |body: &Value| -> Vec<i64> {
        body["turns"]
            .as_array()
            .expect("turns")
            .iter()
            .map(|turn| turn["ordinal"].as_i64().expect("ordinal"))
            .collect()
    };

    let (status, full) = get(&rig, "/api/threads/t-turns/turns").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ordinals(&full), (1..=30).collect::<Vec<_>>());

    let (status, newest) = get(&rig, "/api/threads/t-turns/turns?limit=10").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ordinals(&newest), (21..=30).collect::<Vec<_>>());

    let (status, older) = get(
        &rig,
        "/api/threads/t-turns/turns?before_ordinal=21&limit=10",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ordinals(&older), (11..=20).collect::<Vec<_>>());

    let (status, rest) = get(&rig, "/api/threads/t-turns/turns?before_ordinal=11").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ordinals(&rest), (1..=10).collect::<Vec<_>>());

    let (status, clamped) = get(&rig, "/api/threads/t-turns/turns?limit=9999").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ordinals(&clamped), (1..=30).collect::<Vec<_>>());

    let (status, _) = get(&rig, "/api/threads/t-turns/turns?limit=abc").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn usage_route_clamps_days_and_omits_cost_for_a_mixed_group() {
    let rig = rig(None).await;
    seed_global_project(&rig.storage).await;
    seed_thread(&rig.storage, "t-usage", "usage", 1).await;
    let now = now_ms();
    let day = 86_400_000_i64;
    for (turn, tokens, cost, at) in [
        ("u-cost", 10, Some(0.25), now),
        ("u-free", 20, None, now - 3 * day),
        ("u-old", 40, Some(0.4), now - 100 * day),
    ] {
        let usage = TurnUsage {
            input_tokens: tokens / 2,
            output_tokens: tokens - tokens / 2,
            total_tokens: tokens,
            cost_usd: cost,
            generation_ms: None,
        };
        rig.storage
            .execute_write(&format!(
                "INSERT INTO proj_turns \
                 (turn_id, thread_id, ordinal, status, provider, model, user_message_json, usage_json, created_at, finished_at) \
                 VALUES ({}, 't-usage', 1, 'completed', 'codex', 'model-a', '{{}}', {}, {at}, {at})",
                sql_text(turn),
                sql_text(&serde_json::to_string(&usage).expect("usage"))
            ))
            .await
            .expect("insert turn");
    }

    let (status, body) = get(&rig, "/api/usage?days=9999").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["days"], json!(365));
    assert_eq!(body["totals"]["total_tokens"], json!(70));
    assert!(body["totals"]["cost_usd"].is_null());
    assert_eq!(body["daily"].as_array().expect("daily").len(), 365);
    assert!(!body["weekly"].as_array().expect("weekly").is_empty());
    let reported = body["cost"]["reported_usd"]
        .as_f64()
        .expect("reported cost");
    assert!(
        (reported - 0.65).abs() < 1e-9,
        "reported cost must sum 0.25 + 0.4, got {reported}"
    );
    assert_eq!(body["cost"]["missing_turns"], json!(1));
    assert_eq!(body["cost"]["reported_turns"], json!(2));
    let (_, clamped) = get(&rig, "/api/usage?days=-3").await;
    assert_eq!(clamped["days"], json!(1));
    assert_eq!(clamped["totals"]["total_tokens"], json!(10));
    assert_eq!(clamped["daily"].as_array().expect("daily").len(), 1);
    assert_eq!(clamped["cost"]["reported_usd"], json!(0.25));
    assert_eq!(clamped["cost"]["missing_turns"], json!(0));
    assert_eq!(clamped["cost"]["reported_turns"], json!(1));
    assert!(!body.to_string().contains("NaN"));
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git must exist");
    assert!(status.success(), "git {args:?} failed");
}

fn executable_gh(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("fake-gh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write fake gh");
    let mut permissions = std::fs::metadata(&path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).expect("executable");
    path
}

#[tokio::test]
async fn forge_routes_isolate_one_failing_project_and_never_create_threads() {
    let dir = TempDir::new().expect("temp dir");
    let gh = executable_gh(
        dir.path(),
        "case \"$PWD\" in *broken*) exit 1;; esac\nprintf '%s\\n' '[{\"number\":7,\"title\":\"Ready\",\"state\":\"OPEN\",\"headRefName\":\"feat\",\"baseRefName\":\"main\",\"url\":\"https://github.com/o/r/pull/7\"}]'",
    );
    let mut rig = rig(Some(gh)).await;
    let good_root = dir.path().join("good");
    let bad_root = dir.path().join("broken");
    for (name, root) in [("Good", &good_root), ("Bad", &bad_root)] {
        std::fs::create_dir_all(root).expect("project root");
        git(root, &["init", "-q"]);
        git(
            root,
            &["remote", "add", "origin", "https://github.com/o/r.git"],
        );
        let project = rig
            .storage
            .create_project(name, root.to_str().expect("utf8"), "main")
            .await
            .expect("project");
        if name == "Good" {
            rig.project_id = project.project_id;
        }
    }
    let bad_id = rig
        .storage
        .list_projects()
        .await
        .expect("projects")
        .into_iter()
        .find(|project| project.name == "Bad")
        .expect("bad project")
        .project_id;
    let before = thread_count(&rig).await;

    let (status, prs) = get(
        &rig,
        &format!("/api/projects/{}/pull-requests", rig.project_id),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(prs["unavailable"], json!(false));
    assert_eq!(prs["pull_requests"][0]["number"], json!(7));
    let (status, broken) = get(&rig, &format!("/api/projects/{bad_id}/pull-requests")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(broken["unavailable"], json!(true));

    for project_id in [&rig.project_id, &bad_id] {
        let (status, body) = get(&rig, &format!("/api/projects/{project_id}/issues")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.get("issues").is_some());
        assert!(body.get("unavailable").is_some());
    }

    let after = thread_count(&rig).await;
    assert_eq!(before, after, "read routes must never create a thread");
}
