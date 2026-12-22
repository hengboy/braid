//! Behavior coverage for archived-session cleanup rules, manual cleanup, retention filtering and
//! provider/worktree side cleanup.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderValue, Request, StatusCode};
use braid_core::auth::{PairingStore, TokenService};
use braid_core::blob_store::BlobStore;
use braid_core::host_identity::HostIdentity;
use braid_core::now_ms;
use braid_core::ports::{ProviderRegistry, ProviderSessionCleanup};
use braid_core::runtime::event_bus::thread_stream_id;
use braid_core::runtime::{Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry};
use braid_git::{
    GitDiffService, GitWorkspace, GitWorkspaceConfig, WorkspaceWatcher, WorkspaceWatcherConfig,
};
use braid_protocol::domain::{ServerEvent, WorkspaceKind, WorkspaceMode, WorkspaceStatus};
use braid_protocol::rpc::{Command, CommandEnvelope, CommandStatus, ThreadCreateParams};
use braid_pty::{PtyManager, PtyManagerConfig};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const DAY_MS: i64 = 86_400_000;

struct Rig {
    _dir: TempDir,
    state: Arc<ServerState>,
    storage: Storage,
    runtime: RuntimeHandle,
    provider: Arc<MockProvider>,
    project_id: String,
    home_dir: PathBuf,
}

fn envelope(id: String, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: id,
        command,
    }
}

async fn create_thread(
    storage: &Storage,
    runtime: &RuntimeHandle,
    project_id: &str,
    title: &str,
    mode: WorkspaceMode,
) -> (String, String) {
    let response = runtime
        .submit(envelope(
            format!("create-{title}-{}", now_ms()),
            Command::ThreadCreate(ThreadCreateParams {
                project_id: project_id.to_owned(),
                title: title.to_owned(),
                provider: "codex".to_owned(),
                model: "model-a".to_owned(),
                reasoning_effort: None,
                permission_mode: braid_protocol::domain::PermissionMode::Supervised,
                interaction_mode: braid_protocol::domain::InteractionMode::Normal,
                workspace_mode: Some(mode),
                worktree_base_branch: None,
            }),
        ))
        .await
        .expect("thread create should be accepted");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let thread_id = response.data["thread_id"]
        .as_str()
        .expect("thread id")
        .to_owned();
    let workspace_id = storage
        .get_thread(&thread_id)
        .await
        .expect("read thread")
        .expect("thread exists")
        .workspace_id;
    (thread_id, workspace_id)
}

async fn new_rig(root: Option<&Path>, provider: Arc<MockProvider>) -> Rig {
    let dir = TempDir::new().expect("temp data dir");
    let repo_root = match root {
        Some(root) => root.to_path_buf(),
        None => {
            let root = dir.path().join("repo");
            std::fs::create_dir_all(&root).expect("project root");
            root
        }
    };
    let storage = Storage::open(StorageConfig {
        data_dir: dir.path().to_path_buf(),
        read_timeout: Duration::from_secs(5),
        receipt_ttl: Duration::from_secs(7 * 24 * 60 * 60),
    })
    .await
    .expect("storage opens");
    let blobs = BlobStore::new(dir.path().join("blobs"));
    let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
    let pairing = PairingStore::new(dir.path().join("pairing_codes.json"));
    let identity =
        HostIdentity::load_or_create(&dir.path().join("host.json")).expect("host identity");
    let providers: Arc<dyn ProviderRegistry> = Arc::new(MockRegistry::new(vec![provider.clone()]));
    let ports = RuntimePorts {
        git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
            worktrees_root: dir.path().join("worktrees"),
            previous_worktrees_roots: Vec::new(),
        })),
        watcher: Arc::new(WorkspaceWatcher::new(WorkspaceWatcherConfig {
            max_watchers: 8,
        })),
        quick_action: Arc::new(PtyManager::new(PtyManagerConfig::default())),
        ..RuntimePorts::default()
    };
    let trust_store_path = dir.path().join("trusted_actions.json");
    let runtime = Runtime::spawn_with_ports(
        storage.clone(),
        providers.clone(),
        blobs.clone(),
        RuntimeConfig {
            trust_store_path: trust_store_path.clone(),
            ..RuntimeConfig::default()
        },
        ports.clone(),
    )
    .await
    .expect("runtime spawns");
    let project_id = storage
        .create_project(
            "Cleanup Rig",
            repo_root.to_str().expect("utf8 root"),
            "main",
        )
        .await
        .expect("project created")
        .project_id;
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).expect("home dir");
    let mut config = ServerConfig::loopback();
    config.bind = "127.0.0.1:0".parse().expect("loopback bind");
    config.allowed_origins = vec!["http://localhost:5173".to_owned()];
    let collaborators = ServerCollaborators {
        diff: GitDiffService::new(),
        ports,
        trust_store_path,
        home_dir: Some(home_dir.clone()),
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
        config,
        collaborators,
    );
    Rig {
        _dir: dir,
        state,
        storage,
        runtime,
        provider,
        project_id,
        home_dir,
    }
}

fn request(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .expect("request")
}

fn json_request(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("request")
}

fn bearer(mut request: Request<Body>, token: &str) -> Request<Body> {
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("bearer header"),
    );
    request
}

async fn http(state: &Arc<ServerState>, request: Request<Body>) -> axum::response::Response<Body> {
    let mut request = request;
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds")
}

async fn response_json(response: axum::response::Response<Body>) -> (StatusCode, Value) {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

async fn archive_at(storage: &Storage, thread_id: &str, archived_at: i64) {
    let affected = storage
        .execute_write(&format!(
            "UPDATE proj_threads SET archived_at = {archived_at} WHERE thread_id = '{thread_id}'"
        ))
        .await
        .expect("archive thread row");
    assert_eq!(affected, 1);
}

async fn set_provider_session(storage: &Storage, thread_id: &str, session_id: &str) {
    let affected = storage
        .execute_write(&format!(
            "UPDATE proj_threads SET provider_session_id = '{session_id}' WHERE thread_id = '{thread_id}'"
        ))
        .await
        .expect("set provider session");
    assert_eq!(affected, 1);
}

fn default_provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::new("codex", Default::default()))
}

#[tokio::test]
async fn cleanup_rules_default_patch_and_validation() {
    let rig = new_rig(None, default_provider()).await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(request("GET", "/api/archived-session-cleanup-rules"), TOKEN),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(true));
    assert_eq!(body["retention_days"], json!(30));

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                json_request(
                    "PATCH",
                    "/api/archived-session-cleanup-rules",
                    json!({ "enabled": false, "retention_days": 7 }),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(false));
    assert_eq!(body["retention_days"], json!(7));
    assert!(body["updated_at"].as_i64().unwrap_or_default() > 0);

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(request("GET", "/api/archived-session-cleanup-rules"), TOKEN),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], json!(false));
    assert_eq!(body["retention_days"], json!(7));

    for retention_days in [0, 3651] {
        let (status, body) = response_json(
            http(
                &rig.state,
                bearer(
                    json_request(
                        "PATCH",
                        "/api/archived-session-cleanup-rules",
                        json!({ "enabled": true, "retention_days": retention_days }),
                    ),
                    TOKEN,
                ),
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], json!("validation_failed"), "{body}");
    }
}

#[tokio::test]
async fn single_cleanup_rejects_unarchived_and_cleans_archived_thread() {
    let rig = new_rig(None, default_provider()).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "main-thread",
        WorkspaceMode::Main,
    )
    .await;

    let missing = response_json(
        http(
            &rig.state,
            bearer(
                request("POST", "/api/archived-sessions/does-not-exist/cleanup"),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND, "{}", missing.1);

    let rejected = response_json(
        http(
            &rig.state,
            bearer(
                request(
                    "POST",
                    &format!("/api/archived-sessions/{thread_id}/cleanup"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(rejected.0, StatusCode::BAD_REQUEST, "{}", rejected.1);
    assert_eq!(rejected.1["code"], json!("validation_failed"));

    archive_at(&rig.storage, &thread_id, now_ms()).await;
    set_provider_session(&rig.storage, &thread_id, "sess-cleanup").await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request(
                    "POST",
                    &format!("/api/archived-sessions/{thread_id}/cleanup"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    assert_eq!(body["failed_threads"], json!(0));
    let item = &body["items"][0];
    assert_eq!(item["thread_id"], json!(thread_id));
    assert_eq!(item["provider"], json!("codex"));
    assert_eq!(item["provider_session_id"], json!("sess-cleanup"));
    assert_eq!(item["provider_status"], json!("deleted"));
    assert_eq!(item["worktree_status"], json!("skipped"));
    assert_eq!(item["thread_deleted"], json!(true));
    assert!(item["error"].is_null());

    assert!(
        rig.storage
            .get_thread(&thread_id)
            .await
            .expect("read thread")
            .is_none(),
        "cleanup must delete the Braid thread"
    );
    let calls = rig.provider.session_cleanup_calls();
    assert_eq!(
        calls,
        vec![(rig.home_dir.clone(), "sess-cleanup".to_owned())],
        "provider cleanup must receive the host home dir and session id"
    );
    let events = rig
        .storage
        .events_after(&thread_stream_id(&thread_id), 0, i64::MAX)
        .await
        .expect("events");
    assert!(
        events.iter().any(|event| matches!(
            &event.event,
            ServerEvent::ThreadDeleted { thread_id: deleted } if deleted == &thread_id
        )),
        "cleanup must commit a ThreadDeleted event: {events:?}"
    );
    let workspace = rig
        .storage
        .get_workspace(&workspace_id)
        .await
        .expect("workspace")
        .expect("main workspace still exists");
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    assert_eq!(workspace.kind, WorkspaceKind::Main);
}

#[tokio::test]
async fn thread_cleanup_command_rejects_unarchived_and_not_yet_expired_threads() {
    let rig = new_rig(None, default_provider()).await;
    let (unarchived, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "unarchived-cleanup",
        WorkspaceMode::Main,
    )
    .await;
    let response = rig
        .runtime
        .submit(envelope(
            format!("cleanup-unarchived-{}", now_ms()),
            Command::ThreadCleanup {
                thread_id: unarchived.clone(),
                archived_before: None,
            },
        ))
        .await
        .expect("runtime responds");
    assert!(response.error.is_some(), "{response:?}");
    assert_eq!(response.status, CommandStatus::Rejected, "{response:?}");
    assert!(
        rig.storage
            .get_thread(&unarchived)
            .await
            .expect("read thread")
            .is_some(),
        "an unarchived thread must survive ThreadCleanup"
    );

    let now = now_ms();
    let (fresh, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "fresh-cleanup",
        WorkspaceMode::Main,
    )
    .await;
    archive_at(&rig.storage, &fresh, now).await;
    let cutoff = now.saturating_sub(DAY_MS);
    let response = rig
        .runtime
        .submit(envelope(
            format!("cleanup-fresh-{}", now_ms()),
            Command::ThreadCleanup {
                thread_id: fresh.clone(),
                archived_before: Some(cutoff),
            },
        ))
        .await
        .expect("runtime responds");
    assert!(response.error.is_some(), "{response:?}");
    assert_eq!(response.status, CommandStatus::Rejected, "{response:?}");
    assert!(
        rig.storage
            .get_thread(&fresh)
            .await
            .expect("read thread")
            .is_some(),
        "a thread archived after the cutoff must survive ThreadCleanup"
    );

    let response = rig
        .runtime
        .submit(envelope(
            format!("cleanup-expired-{}", now_ms()),
            Command::ThreadCleanup {
                thread_id: fresh.clone(),
                archived_before: Some(now.saturating_add(1)),
            },
        ))
        .await
        .expect("runtime responds");
    assert!(response.error.is_none(), "{response:?}");
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    assert!(
        rig.storage
            .get_thread(&fresh)
            .await
            .expect("read thread")
            .is_none(),
        "an archived thread past the cutoff must be deleted by ThreadCleanup"
    );
}

#[tokio::test]
async fn expired_cleanup_filters_by_age_and_manual_ignores_disabled() {
    let rig = new_rig(None, default_provider()).await;
    let now = now_ms();
    let (old_thread, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "old-thread",
        WorkspaceMode::Main,
    )
    .await;
    let (new_thread, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "new-thread",
        WorkspaceMode::Main,
    )
    .await;
    archive_at(&rig.storage, &old_thread, now.saturating_sub(40 * DAY_MS)).await;
    set_provider_session(&rig.storage, &old_thread, "sess-old").await;
    archive_at(&rig.storage, &new_thread, now).await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request("POST", "/api/archived-sessions/cleanup-expired"),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    assert_eq!(body["failed_threads"], json!(0));
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["thread_id"], json!(old_thread));
    assert!(
        rig.storage
            .get_thread(&old_thread)
            .await
            .expect("read old")
            .is_none(),
        "expired archived thread must be deleted"
    );
    assert!(
        rig.storage
            .get_thread(&new_thread)
            .await
            .expect("read new")
            .is_some(),
        "recent archived thread must be retained"
    );

    let patch = response_json(
        http(
            &rig.state,
            bearer(
                json_request(
                    "PATCH",
                    "/api/archived-session-cleanup-rules",
                    json!({ "enabled": false, "retention_days": 30 }),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(patch.0, StatusCode::OK, "{}", patch.1);

    let (manual_thread, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "manual-thread",
        WorkspaceMode::Main,
    )
    .await;
    archive_at(
        &rig.storage,
        &manual_thread,
        now.saturating_sub(40 * DAY_MS),
    )
    .await;
    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request("POST", "/api/archived-sessions/cleanup-expired"),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    assert!(
        rig.storage
            .get_thread(&manual_thread)
            .await
            .expect("read manual")
            .is_none(),
        "manual expired cleanup must ignore the enabled flag"
    );

    let (scheduled_thread, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "scheduled-thread",
        WorkspaceMode::Main,
    )
    .await;
    archive_at(
        &rig.storage,
        &scheduled_thread,
        now.saturating_sub(40 * DAY_MS),
    )
    .await;
    let response = match braid_server::run_archived_session_cleanup_once(&rig.state).await {
        Ok(response) => response,
        Err(_) => panic!("scheduled pass must succeed"),
    };
    assert!(response.items.is_empty(), "{response:?}");
    assert_eq!(response.deleted_threads, 0);
    assert!(
        rig.storage
            .get_thread(&scheduled_thread)
            .await
            .expect("read scheduled")
            .is_some(),
        "automatic cleanup must do nothing while disabled"
    );
}

#[tokio::test]
async fn unsupported_provider_cleanup_still_deletes_thread() {
    let provider = Arc::new(
        MockProvider::new("codex", Default::default())
            .with_session_cleanup(ProviderSessionCleanup::Unsupported),
    );
    let rig = new_rig(None, provider).await;
    let (thread_id, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "unsupported-thread",
        WorkspaceMode::Main,
    )
    .await;
    set_provider_session(&rig.storage, &thread_id, "sess-unsupported").await;
    archive_at(&rig.storage, &thread_id, now_ms()).await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request(
                    "POST",
                    &format!("/api/archived-sessions/{thread_id}/cleanup"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    assert_eq!(body["failed_threads"], json!(1));
    let item = &body["items"][0];
    assert_eq!(item["thread_deleted"], json!(true));
    assert_eq!(item["provider_status"], json!("unsupported"));
    assert!(
        rig.storage
            .get_thread(&thread_id)
            .await
            .expect("read thread")
            .is_none(),
        "an unsupported provider cleanup must not keep the Braid thread"
    );
    assert_eq!(rig.provider.session_cleanup_calls().len(), 1);
}

struct GitRepo {
    _dir: TempDir,
    root: PathBuf,
    home: PathBuf,
}

impl GitRepo {
    fn init() -> Self {
        let dir = TempDir::new().expect("temp git fixture");
        let root = dir.path().join("repo");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&root).expect("repo dir");
        std::fs::create_dir_all(&home).expect("git home");
        let repo = Self {
            _dir: dir,
            root,
            home,
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git(&self, args: &[&str]) -> Output {
        Process::new("git")
            .args([
                "-c",
                "user.name=Braid Test",
                "-c",
                "user.email=test@braid.local",
            ])
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("global.gitconfig"))
            .env("HOME", &self.home)
            .output()
            .expect("spawn git")
    }

    fn git_ok(&self, args: &[&str]) {
        let output = self.git(args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(path, content).expect("write file");
    }

    fn commit(&self, message: &str) {
        self.git_ok(&["add", "-A"]);
        self.git_ok(&["commit", "-q", "-m", message]);
    }
}

#[tokio::test]
async fn cleanup_removes_isolated_worktree_after_deleting_thread() {
    let repo = GitRepo::init();
    repo.write("README.md", "base\n");
    repo.commit("base");
    let rig = new_rig(Some(&repo.root), default_provider()).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "worktree-thread",
        WorkspaceMode::Worktree,
    )
    .await;
    let workspace = rig
        .storage
        .get_workspace(&workspace_id)
        .await
        .expect("workspace")
        .expect("worktree workspace exists");
    assert_eq!(workspace.kind, WorkspaceKind::Worktree);
    assert_eq!(workspace.status, WorkspaceStatus::Active);
    let worktree = PathBuf::from(&workspace.worktree_path);
    assert!(worktree.is_dir(), "worktree must exist on disk");
    archive_at(&rig.storage, &thread_id, now_ms()).await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request(
                    "POST",
                    &format!("/api/archived-sessions/{thread_id}/cleanup"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    assert_eq!(body["failed_threads"], json!(0), "{body}");
    let item = &body["items"][0];
    assert_eq!(item["thread_deleted"], json!(true));
    assert_eq!(item["provider_status"], json!("none"));
    assert_eq!(item["worktree_status"], json!("deleted"), "{body}");
    assert!(
        !worktree.exists(),
        "cleanup must remove the isolated worktree directory"
    );
    let cleaned = rig
        .storage
        .get_workspace(&workspace_id)
        .await
        .expect("workspace")
        .expect("workspace row remains");
    assert_eq!(cleaned.status, WorkspaceStatus::Cleaned);
}

#[tokio::test]
async fn shared_worktree_is_kept_while_another_archived_thread_remains() {
    let repo = GitRepo::init();
    repo.write("README.md", "base\n");
    repo.commit("base");
    let rig = new_rig(Some(&repo.root), default_provider()).await;
    let (thread_id, workspace_id) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "shared-worktree-thread",
        WorkspaceMode::Worktree,
    )
    .await;
    let (sibling_id, _) = create_thread(
        &rig.storage,
        &rig.runtime,
        &rig.project_id,
        "shared-worktree-sibling",
        WorkspaceMode::Main,
    )
    .await;
    let affected = rig
        .storage
        .execute_write(&format!(
            "UPDATE proj_threads SET workspace_id = '{workspace_id}' \
             WHERE thread_id = '{sibling_id}'"
        ))
        .await
        .expect("reroute sibling to shared workspace");
    assert_eq!(affected, 1);
    let workspace = rig
        .storage
        .get_workspace(&workspace_id)
        .await
        .expect("workspace")
        .expect("worktree workspace exists");
    let worktree = PathBuf::from(&workspace.worktree_path);
    assert!(worktree.is_dir(), "worktree must exist on disk");
    let now = now_ms();
    archive_at(&rig.storage, &thread_id, now).await;
    archive_at(&rig.storage, &sibling_id, now).await;

    let (status, body) = response_json(
        http(
            &rig.state,
            bearer(
                request(
                    "POST",
                    &format!("/api/archived-sessions/{thread_id}/cleanup"),
                ),
                TOKEN,
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["deleted_threads"], json!(1));
    let item = &body["items"][0];
    assert_eq!(item["thread_deleted"], json!(true));
    assert_eq!(item["worktree_status"], json!("skipped"), "{body}");
    assert!(
        worktree.exists(),
        "worktree shared with an archived sibling thread must stay on disk"
    );
    assert!(
        rig.storage
            .get_thread(&sibling_id)
            .await
            .expect("read sibling")
            .is_some()
    );
    let remaining = rig
        .storage
        .get_workspace(&workspace_id)
        .await
        .expect("workspace")
        .expect("workspace row remains");
    assert_eq!(remaining.status, WorkspaceStatus::Active);
}
