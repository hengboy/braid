//! HTTP coverage for `/api/usage` source and per-agent aggregation across Main Session and Agent
//! Team workers.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::now_ms;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_protocol::domain::{InteractionMode, PermissionMode, TurnUsage};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    _dir: TempDir,
    storage: Storage,
    router: axum::Router,
    thread_id: String,
    project_id: String,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(StorageConfig {
            data_dir: dir.path().to_path_buf(),
            read_timeout: Duration::from_secs(5),
            receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
        })
        .await
        .expect("storage opens");
        let blobs = BlobStore::new(dir.path().join("blobs"));
        let provider = Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()));
        let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider]));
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
            .create_project("Usage API", root.to_str().expect("utf8"), "main")
            .await
            .expect("project created");
        let created = runtime
            .submit(CommandEnvelope {
                command_id: "thread-create".to_owned(),
                command: Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: "Usage Thread".to_owned(),
                    provider: "alpha".to_owned(),
                    model: "model-a".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            })
            .await
            .expect("thread create");
        assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
        let thread_id = created.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
        let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
        let identity =
            HostIdentity::load_or_create(&dir.path().join("host.json")).expect("identity");
        let state = ServerState::with_collaborators(
            storage.clone(),
            tokens,
            pairing,
            blobs,
            runtime,
            providers,
            identity,
            ServerConfig::loopback(),
            ServerCollaborators {
                data_dir: dir.path().to_path_buf(),
                ..ServerCollaborators::default()
            },
        );
        let router = build_router(state);
        Self {
            _dir: dir,
            storage,
            router,
            thread_id,
            project_id: project.project_id,
        }
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method("GET")
            .uri(path)
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
                [127, 0, 0, 1],
                51_515,
            ))));
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router responds");
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1024 * 1024)
            .await
            .expect("response body");
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }
}

fn sql_text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn usage(tokens: u64, cost: Option<f64>) -> TurnUsage {
    TurnUsage {
        input_tokens: tokens / 2,
        output_tokens: tokens - tokens / 2,
        total_tokens: tokens,
        cost_usd: cost,
        generation_ms: None,
    }
}

async fn seed_worker(
    rig: &Rig,
    worker_id: &str,
    agent_id: &str,
    provider: &str,
    model: &str,
    total_usage: Option<TurnUsage>,
    created_at: i64,
) {
    let total_usage_json = total_usage
        .map(|usage| sql_text(&serde_json::to_string(&usage).expect("serialize usage")))
        .unwrap_or_else(|| "NULL".to_owned());
    let workspace_id = rig
        .storage
        .get_thread(&rig.thread_id)
        .await
        .expect("thread lookup")
        .expect("thread row")
        .workspace_id;
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_agent_team_workers \
             (worker_id, short_id, parent_thread_id, trigger_source, agent_id, title, provider, \
              model, permission_policy, isolation_mode, workspace_id, task_packet_json, status, \
              total_usage_json, created_at) \
             VALUES ({}, 'short', {}, 'lead_mcp', {}, 'worker', {}, {}, \
              'read_only', 'shared_read', {}, '{{}}', 'completed', {total_usage_json}, {created_at})",
            sql_text(worker_id),
            sql_text(&rig.thread_id),
            sql_text(agent_id),
            sql_text(provider),
            sql_text(model),
            sql_text(&workspace_id),
        ))
        .await
        .expect("insert worker");
}

fn find_group<'a>(body: &'a Value, field: &str, key: &str) -> &'a Value {
    body[field]
        .as_array()
        .unwrap_or_else(|| panic!("{field} must be an array"))
        .iter()
        .find(|group| group["key"] == json!(key))
        .unwrap_or_else(|| panic!("missing {field} group {key}"))
}

#[tokio::test]
async fn usage_route_includes_agent_team_sources_and_by_agent_groups() {
    let rig = Rig::new().await;
    let now = now_ms();
    let main_usage = usage(50, Some(0.5));
    rig.storage
        .execute_write(&format!(
            "INSERT INTO proj_turns \
             (turn_id, thread_id, ordinal, status, provider, model, user_message_json, \
              usage_json, created_at, finished_at) \
             VALUES ('turn-main', {}, 1, 'completed', 'codex', 'model-a', \
              '{{\"text\":\"x\",\"attachments\":[]}}', {}, {now}, {now})",
            sql_text(&rig.thread_id),
            sql_text(&serde_json::to_string(&main_usage).expect("serialize usage")),
        ))
        .await
        .expect("insert main turn");
    seed_worker(
        &rig,
        "worker-impl",
        "implementer",
        "claude",
        "claude-sonnet-4",
        Some(usage(100, Some(1.0))),
        now,
    )
    .await;
    seed_worker(
        &rig,
        "worker-reviewer",
        "reviewer",
        "gemini",
        "gemini-pro",
        Some(usage(25, None)),
        now,
    )
    .await;

    let (status, body) = rig.get("/api/usage?days=30").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["days"], json!(30));
    assert_eq!(body["totals"]["total_tokens"], json!(175));
    assert!(body["totals"]["cost_usd"].is_null());
    assert_eq!(body["cost"]["reported_turns"], json!(2));
    assert_eq!(body["cost"]["missing_turns"], json!(1));

    let sources = body["sources"].as_array().expect("sources");
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[0]["source"], json!("main_session"));
    assert_eq!(sources[0]["usage"]["total_tokens"], json!(50));
    assert_eq!(sources[0]["usage"]["cost_usd"], json!(0.5));
    assert_eq!(sources[1]["source"], json!("agent_team"));
    assert_eq!(sources[1]["usage"]["total_tokens"], json!(125));
    assert!(sources[1]["usage"]["cost_usd"].is_null());
    assert_eq!(sources[1]["cost"]["reported_turns"], json!(1));
    assert_eq!(sources[1]["cost"]["missing_turns"], json!(1));

    let implementer = find_group(&body, "by_agent", "implementer");
    assert_eq!(implementer["usage"]["total_tokens"], json!(100));
    assert_eq!(implementer["usage"]["cost_usd"], json!(1.0));
    let main = find_group(&body, "by_agent", "main_session");
    assert_eq!(main["usage"]["total_tokens"], json!(50));
    let reviewer = find_group(&body, "by_agent", "reviewer");
    assert_eq!(reviewer["usage"]["total_tokens"], json!(25));
    assert_eq!(reviewer["cost"]["missing_turns"], json!(1));
    assert_eq!(
        find_group(&body, "projects", &rig.project_id)["usage"]["total_tokens"],
        json!(175)
    );

    let (status, body) = rig.get("/api/usage?days=not-a-number").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], json!("validation_failed"));
}
