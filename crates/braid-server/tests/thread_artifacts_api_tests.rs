//! HTTP coverage for generic persisted thread artifact endpoints and their plugin boundary.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::ports::ProviderRegistry;
use braid_core::runtime::{Runtime, RuntimeConfig};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_plugins::{PluginService, PluginServiceConfig};
use braid_protocol::domain::{InteractionMode, PermissionMode};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Rig {
    _dir: TempDir,
    router: axum::Router,
    thread_id: String,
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
            .create_project("Artifacts API", root.to_str().expect("utf8"), "main")
            .await
            .expect("project created");
        let created = runtime
            .submit(CommandEnvelope {
                command_id: "thread-create".to_owned(),
                command: Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id.clone(),
                    title: "Artifact Thread".to_owned(),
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
        let plugin_service = PluginService::new(
            PluginServiceConfig::new(dir.path())
                .without_catalog_source()
                .with_bootstrap_official(false),
        )
        .await
        .expect("plugin service starts without a catalog");
        let state = ServerState::with_collaborators(
            storage,
            tokens,
            pairing,
            blobs,
            runtime,
            providers,
            identity,
            ServerConfig::loopback(),
            ServerCollaborators {
                data_dir: dir.path().to_path_buf(),
                plugin_service: Some(plugin_service),
                ..ServerCollaborators::default()
            },
        );
        let router = build_router(state.clone());
        Self {
            _dir: dir,
            router,
            thread_id,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {TOKEN}"));
        if body.is_some() {
            builder = builder.header("content-type", "application/json");
        }
        let body = body
            .map(|value| Body::from(value.to_string()))
            .unwrap_or_else(Body::empty);
        let mut request = builder.body(body).expect("request");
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
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, value)
    }
}

#[tokio::test]
async fn thread_artifact_and_core_agent_team_routes_round_trip() {
    let rig = Rig::new().await;

    let (status, body) = rig
        .request(Method::GET, "/api/agent_team/agents", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["agents"]
            .as_array()
            .is_some_and(|agents| agents.len() >= 4),
        "{body}"
    );
    let (status, body) = rig
        .request(Method::GET, "/api/agent_team/playbooks", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["playbooks"]
            .as_array()
            .is_some_and(|playbooks| playbooks.len() >= 3),
        "{body}"
    );

    let artifacts_path = format!("/api/threads/{}/artifacts", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &artifacts_path, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["artifacts"], json!([]));

    let (status, created) = rig
        .request(
            Method::POST,
            &artifacts_path,
            Some(json!({
                "path": "docs/spec.md",
                "title": "Feature Spec",
                "kind": "spec",
                "source": "workspace",
                "pinned": true
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let artifact_id = created["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned();
    assert_eq!(created["thread_id"], json!(rig.thread_id));
    assert_eq!(created["path"], json!("docs/spec.md"));
    assert_eq!(created["title"], json!("Feature Spec"));
    assert_eq!(created["kind"], json!("spec"));
    assert_eq!(created["source"], json!("workspace"));
    assert_eq!(created["pinned"], json!(true));
    assert!(created["source_worker_id"].is_null());
    assert!(created["created_at"].is_i64());
    assert!(created["updated_at"].is_i64());

    let (status, listed) = rig.request(Method::GET, &artifacts_path, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["artifacts"].as_array().expect("artifacts").len(), 1);

    let (status, updated) = rig
        .request(
            Method::POST,
            &artifacts_path,
            Some(json!({
                "path": "docs/spec.md",
                "title": "Feature Spec v2",
                "kind": "doc",
                "source": "main_session",
                "pinned": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["artifact_id"], json!(artifact_id));
    assert_eq!(updated["title"], json!("Feature Spec v2"));
    assert_eq!(updated["kind"], json!("doc"));
    assert_eq!(updated["source"], json!("main_session"));
    assert_eq!(updated["pinned"], json!(false));

    let artifact_path = format!("/api/threads/{}/artifacts/{artifact_id}", rig.thread_id);
    let (status, pinned) = rig
        .request(
            Method::PATCH,
            &artifact_path,
            Some(json!({ "pinned": true })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    assert_eq!(pinned["artifact_id"], json!(artifact_id));
    assert_eq!(pinned["pinned"], json!(true));

    let (status, listed) = rig.request(Method::GET, &artifacts_path, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["artifacts"][0]["pinned"], json!(true));

    let (status, body) = rig.request(Method::DELETE, &artifact_path, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, listed) = rig.request(Method::GET, &artifacts_path, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["artifacts"], json!([]));

    let (status, body) = rig.request(Method::DELETE, &artifact_path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], json!("not_found"));

    let missing_thread = "/api/threads/missing-thread/artifacts";
    let (status, body) = rig.request(Method::GET, missing_thread, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

fn encode_path(path: &Path) -> String {
    path.to_string_lossy()
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

async fn upsert_artifact(rig: &Rig, path: &str) -> String {
    let artifacts_path = format!("/api/threads/{}/artifacts", rig.thread_id);
    let (status, created) = rig
        .request(
            Method::POST,
            &artifacts_path,
            Some(json!({
                "path": path,
                "title": path,
                "kind": "doc",
                "source": "workspace",
                "pinned": false
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    created["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned()
}

#[tokio::test]
async fn thread_artifact_content_reads_confined_and_managed_plan_files_only() {
    let rig = Rig::new().await;
    let data_dir = rig._dir.path();
    let repo = data_dir.join("repo");

    // A workspace-relative regular file is served with its artifact metadata.
    std::fs::create_dir_all(repo.join("docs")).expect("docs dir");
    std::fs::write(repo.join("docs/spec.md"), "# Spec body").expect("write spec");
    let artifact_id = upsert_artifact(&rig, "docs/spec.md").await;
    let content_path = format!("/api/threads/{}/artifacts/{artifact_id}", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &content_path, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["artifact"]["artifact_id"], json!(artifact_id));
    assert_eq!(body["content"], json!("# Spec body"));

    // A missing artifact id is a 404.
    let missing_path = format!("/api/threads/{}/artifacts/missing-artifact", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &missing_path, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // A workspace-relative path escaping the workspace is refused without leaking content.
    std::fs::write(data_dir.join("secret.md"), "TOP SECRET").expect("write secret");
    let escape_id = upsert_artifact(&rig, "../secret.md").await;
    let escape_path = format!("/api/threads/{}/artifacts/{escape_id}", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &escape_path, None).await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::FORBIDDEN,
        "{status} {body}"
    );
    assert!(!body.to_string().contains("TOP SECRET"), "{body}");

    // An absolute path outside the managed plan directory is refused without leaking content.
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside = outside_dir.path().join("outside.md");
    std::fs::write(&outside, "OUTSIDE SECRET").expect("write outside file");
    let outside_id = upsert_artifact(&rig, outside.to_str().expect("utf8")).await;
    let outside_path = format!("/api/threads/{}/artifacts/{outside_id}", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &outside_path, None).await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::FORBIDDEN,
        "{status} {body}"
    );
    assert!(!body.to_string().contains("OUTSIDE SECRET"), "{body}");

    // A host-managed Agent Team plan file is readable through both routes.
    let plan_file = data_dir
        .join(braid_core::storage::artifacts::AGENT_TEAM_PLAN_DIRECTORY)
        .join(&rig.thread_id)
        .join("run-1.md");
    std::fs::create_dir_all(plan_file.parent().expect("plan parent")).expect("plan dir");
    std::fs::write(&plan_file, "# Plan body").expect("write plan");
    let plan_id = upsert_artifact(&rig, plan_file.to_str().expect("utf8")).await;
    let plan_path = format!("/api/threads/{}/artifacts/{plan_id}", rig.thread_id);
    let (status, body) = rig.request(Method::GET, &plan_path, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"], json!("# Plan body"));

    let fs_query = format!("/api/fs/file?path={}", encode_path(&plan_file));
    let (status, body) = rig.request(Method::GET, &fs_query, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Other host data directory files stay unreadable through `/api/fs/file`.
    let secret_file = data_dir.join("secret.md");
    let secret_query = format!("/api/fs/file?path={}", encode_path(&secret_file));
    let (status, body) = rig.request(Method::GET, &secret_query, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}
