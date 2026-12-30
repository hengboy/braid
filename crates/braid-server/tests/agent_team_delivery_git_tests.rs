//! Real-Git integration coverage for the orchestrator-delivery fixes.
//!
//! Both cases drive the public runtime commands and HTTP router against a temporary Git
//! repository with the real `braid_git::GitWorkspace` port: a managed Plan Artifact must stay
//! outside the user's checkout, clean implementer worktrees auto-merge into `main`, and a dirty
//! `main` checkout pauses delivery and wakes the leader with recovery instructions.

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
use braid_core::ports::{NormalizedAgentEvent, ProviderRegistry};
use braid_core::runtime::{
    Runtime, RuntimeConfig, RuntimeHandle, RuntimePorts, SubmitOrchestratorPlanRequest,
};
use braid_core::storage::{Storage, StorageConfig};
use braid_core::testing::{MockProvider, MockRegistry, MockTurnScript};
use braid_git::{GitWorkspace, GitWorkspaceConfig};
use braid_protocol::agent_team::{
    AgentTeamPlaybookRun, AgentTeamPlaybookRunStatus, AgentTeamPlaybookStageStatus,
    AgentTeamWorkerSummary, AgentTeamWorktreeMergeState,
};
use braid_protocol::domain::{InteractionMode, PermissionMode, Turn, TurnOrigin, TurnStatus};
use braid_protocol::host::ProviderCapabilities;
use braid_protocol::http::ThreadArtifactContentResponse;
use braid_protocol::rpc::{
    AgentTeamPlaybookRunAdvanceParams, AgentTeamPlaybookRunStartParams,
    AgentTeamPlaybookRunStartResult, AgentTeamPolicyUpdateParams, AgentTeamWorktreeMergeParams,
    Command, CommandEnvelope, CommandResponse, CommandStatus, ThreadCreateParams,
};
use braid_server::{ServerCollaborators, ServerConfig, ServerState, build_router};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

const PLAN_TEXT: &str = "# Implementation Plan\n\nShip the feature.";

const SCOUT_DONE_REPORT: &str = "Scout mapped the repository\n\n**Status**: done\n**Summary**: mapped the repository\n**Evidence**: `rg --files crates` listed the source files\n**Open items**: none\n\nVERDICT: done";
const IMPLEMENT_DONE_REPORT: &str = "Implemented the change\n\n**Status**: done\n**Summary**: implemented the change\n**Evidence**: ran `cargo test -p braid-core` and inspected `src/feature.rs`\n**Open items**: none\n\nVERDICT: done";
const REVIEW_APPROVED_REPORT: &str = "Reviewed the change\n\n**Status**: approved\n**Summary**: verified the change\n**Evidence**: ran `cargo test -p braid-core` and inspected `src/feature.rs` line 1\n**Open items**: none\n\nVERDICT: approved";

fn provider() -> Arc<MockProvider> {
    Arc::new(MockProvider::new("alpha", ProviderCapabilities::default()))
}

fn worker_report_turn(text: &str) -> MockTurnScript {
    MockTurnScript {
        events: vec![
            NormalizedAgentEvent::TextDelta {
                text: text.to_owned(),
                segment_id: None,
            },
            NormalizedAgentEvent::TurnCompleted { usage: None },
        ],
        ..Default::default()
    }
}

/// A worker report held at its start gate until the test writes into its worktree.
fn gated_worker_report_turn(text: &str) -> MockTurnScript {
    MockTurnScript {
        gate_start: true,
        ..worker_report_turn(text)
    }
}

fn envelope(command_id: &str, command: Command) -> CommandEnvelope {
    CommandEnvelope {
        command_id: command_id.to_owned(),
        command,
    }
}

fn git(repo: &Path, home: &Path, args: &[&str]) -> Output {
    Process::new("git")
        .args([
            "-c",
            "user.name=Braid Test",
            "-c",
            "user.email=test@braid.local",
        ])
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("global.gitconfig"))
        .env("HOME", home)
        .output()
        .expect("spawn git")
}

fn git_ok(repo: &Path, home: &Path, args: &[&str]) {
    let output = git(repo, home, args);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_status_short(repo: &Path, home: &Path) -> String {
    let output = git(repo, home, &["status", "--short"]);
    assert!(
        output.status.success(),
        "git status --short failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8 git output")
        .trim()
        .to_owned()
}

struct Rig {
    _root: TempDir,
    data_dir: PathBuf,
    repo_root: PathBuf,
    home: PathBuf,
    storage: Storage,
    runtime: RuntimeHandle,
    state: Arc<ServerState>,
    provider: Arc<MockProvider>,
    thread_id: String,
}

impl Rig {
    async fn new(provider: Arc<MockProvider>) -> Self {
        let root = TempDir::new().expect("temp root");
        let data_dir = root.path().join("data");
        let repo_root = root.path().join("repo");
        let home = root.path().join("home");
        std::fs::create_dir_all(&repo_root).expect("repo dir");
        std::fs::create_dir_all(&home).expect("git home");
        git_ok(&repo_root, &home, &["init", "-q", "-b", "main"]);
        git_ok(&repo_root, &home, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo_root.join("README.md"), "base\n").expect("write base file");
        git_ok(&repo_root, &home, &["add", "-A"]);
        git_ok(&repo_root, &home, &["commit", "-q", "-m", "base"]);

        let storage = Storage::open(StorageConfig {
            data_dir: data_dir.clone(),
            ..StorageConfig::default()
        })
        .await
        .expect("storage opens");
        let blobs = BlobStore::new(data_dir.join("blobs"));
        let tokens = TokenService::with_memory_token(storage.clone(), TOKEN);
        let pairing = PairingStore::new(data_dir.join("pairing_codes.json"));
        let identity =
            HostIdentity::load_or_create(&data_dir.join("host.json")).expect("host identity");
        let providers: Arc<dyn ProviderRegistry> =
            Arc::new(MockRegistry::new(vec![provider.clone()]));
        let ports = RuntimePorts {
            git: Arc::new(GitWorkspace::new(GitWorkspaceConfig {
                worktrees_root: data_dir.join("worktrees"),
                previous_worktrees_roots: Vec::new(),
            })),
            ..RuntimePorts::default()
        };
        let trust_store_path = data_dir.join("trusted_actions.json");
        let runtime = Runtime::spawn_with_ports(
            storage.clone(),
            providers.clone(),
            blobs.clone(),
            RuntimeConfig {
                data_dir: data_dir.clone(),
                trust_store_path,
                ..RuntimeConfig::default()
            },
            ports,
        )
        .await
        .expect("runtime spawns");

        let project = storage
            .create_project(
                "Delivery Rig",
                repo_root.to_str().expect("utf8 repo root"),
                "main",
            )
            .await
            .expect("project created");
        let created = runtime
            .submit(envelope(
                "thread-create",
                Command::ThreadCreate(ThreadCreateParams {
                    project_id: project.project_id,
                    title: "Delivery Parent".to_owned(),
                    provider: "alpha".to_owned(),
                    model: "m".to_owned(),
                    reasoning_effort: None,
                    permission_mode: PermissionMode::Supervised,
                    interaction_mode: InteractionMode::Normal,
                    workspace_mode: None,
                    worktree_base_branch: None,
                }),
            ))
            .await
            .expect("thread create");
        assert_eq!(created.status, CommandStatus::Accepted, "{created:?}");
        let thread_id = created.data["thread_id"]
            .as_str()
            .expect("thread id")
            .to_owned();
        let policy = runtime
            .submit(envelope(
                "policy-default",
                Command::AgentTeamPolicyUpdate(AgentTeamPolicyUpdateParams {
                    max_concurrency: Some(4),
                    auto_merge_if_clean: None,
                    review_rounds_limit: None,
                    auto_feedback_to_lead: Some(false),
                }),
            ))
            .await
            .expect("policy update");
        assert_eq!(policy.status, CommandStatus::Accepted, "{policy:?}");

        let mut config = ServerConfig::loopback();
        config.allowed_origins = vec!["http://localhost:5173".to_owned()];
        let collaborators = ServerCollaborators {
            data_dir: data_dir.clone(),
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
        Self {
            _root: root,
            data_dir,
            repo_root,
            home,
            storage,
            runtime,
            state,
            provider,
            thread_id,
        }
    }

    async fn submit(&self, command_id: &str, command: Command) -> CommandResponse {
        self.runtime
            .submit(envelope(command_id, command))
            .await
            .expect("command answered")
    }

    async fn wait_run(
        &self,
        run_id: &str,
        predicate: impl Fn(&AgentTeamPlaybookRun) -> bool + Send + Sync,
    ) -> AgentTeamPlaybookRun {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(run) = self
                .storage
                .get_agent_team_playbook_run(run_id)
                .await
                .expect("run lookup")
                && predicate(&run)
            {
                return run;
            }
            if tokio::time::Instant::now() >= deadline {
                let last = self
                    .storage
                    .get_agent_team_playbook_run(run_id)
                    .await
                    .expect("last lookup");
                panic!("playbook run did not reach expected state: {last:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_worker_count(&self, count: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let workers = self
                .storage
                .list_agent_team_workers(&self.thread_id)
                .await
                .expect("workers");
            if workers.len() >= count {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("expected at least {count} playbook workers, got {workers:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_worker_by_agent(&self, agent_id: &str) -> AgentTeamWorkerSummary {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let workers = self
                .storage
                .list_agent_team_workers(&self.thread_id)
                .await
                .expect("workers");
            if let Some(worker) = workers
                .into_iter()
                .find(|worker| worker.agent_id.as_deref() == Some(agent_id))
            {
                return worker;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("expected a `{agent_id}` playbook worker");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn wait_worker_terminal(&self, worker_id: &str) {
        self.runtime
            .wait_agent_team_workers(
                &self.thread_id,
                std::slice::from_ref(&worker_id.to_owned()),
                Duration::from_secs(10),
            )
            .await
            .expect("worker terminal");
    }

    async fn wait_worker_worktree(&self, worker_id: &str) -> PathBuf {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(worker) = self
                .storage
                .get_agent_team_worker(worker_id)
                .await
                .expect("worker lookup")
                && let Some(workspace) = self
                    .storage
                    .get_workspace(&worker.workspace_id)
                    .await
                    .expect("workspace lookup")
            {
                let path = PathBuf::from(&workspace.worktree_path);
                if path.is_dir() {
                    return path;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("worker `{worker_id}` did not get a ready isolated worktree");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn worker(&self, worker_id: &str) -> AgentTeamWorkerSummary {
        self.storage
            .get_agent_team_worker(worker_id)
            .await
            .expect("worker lookup")
            .expect("worker row")
    }

    /// Wait for a completed directed wake turn whose message contains `needle`.
    async fn wait_wake_turn(&self, needle: &str) -> Turn {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let turns = self
                .storage
                .list_turns(&self.thread_id)
                .await
                .expect("turns");
            if let Some(turn) = turns.iter().find(|turn| {
                turn.origin == Some(TurnOrigin::DirectedWake)
                    && turn.user_message.text.contains(needle)
                    && matches!(
                        turn.status,
                        TurnStatus::Completed
                            | TurnStatus::Failed
                            | TurnStatus::Cancelled
                            | TurnStatus::Interrupted
                    )
            }) {
                return turn.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                let messages: Vec<String> = turns
                    .iter()
                    .map(|turn| {
                        format!(
                            "{:?} {:?} {}",
                            turn.origin, turn.status, turn.user_message.text
                        )
                    })
                    .collect();
                panic!("directed wake turn containing `{needle}` did not complete: {messages:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

async fn start_orchestrator_delivery(rig: &Rig) -> AgentTeamPlaybookRun {
    let response = rig
        .submit(
            "start-orchestrator-delivery",
            Command::AgentTeamPlaybookRunStart(AgentTeamPlaybookRunStartParams {
                thread_id: rig.thread_id.clone(),
                playbook_id: "orchestrator-delivery".to_owned(),
                parent_turn_id: None,
                goal: Some("ship the orchestrator delivery flow".to_owned()),
                permission_mode: None,
            }),
        )
        .await;
    assert_eq!(response.status, CommandStatus::Accepted, "{response:?}");
    let started: AgentTeamPlaybookRunStartResult =
        serde_json::from_value(response.data).expect("start result");
    started.run
}

async fn wait_plan_gate(rig: &Rig, run_id: &str, scout_id: &str) {
    rig.wait_worker_terminal(scout_id).await;
    rig.wait_run(run_id, |run| {
        run.status == AgentTeamPlaybookRunStatus::WaitingGate && run.current_stage_index == 1
    })
    .await;
    rig.wait_wake_turn("agent_team_workflow_submit_plan").await;
}

async fn submit_plan(rig: &Rig, run_id: &str) -> Value {
    rig.runtime
        .submit_orchestrator_plan(SubmitOrchestratorPlanRequest {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: Some(run_id.to_owned()),
            artifact_id: None,
            title: Some("Implementation Plan".to_owned()),
            path: None,
            content: Some(PLAN_TEXT.to_owned()),
            directions: Vec::new(),
        })
        .await
        .expect("plan submission accepted")
}

async fn advance_plan(rig: &Rig, run_id: &str) -> CommandResponse {
    rig.submit(
        "advance-playbook",
        Command::AgentTeamPlaybookRunAdvance(AgentTeamPlaybookRunAdvanceParams {
            thread_id: rig.thread_id.clone(),
            playbook_run_id: run_id.to_owned(),
            note: None,
        }),
    )
    .await
}

async fn artifact_get(
    state: &Arc<ServerState>,
    thread_id: &str,
    artifact_id: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("GET")
        .uri(format!("/api/threads/{thread_id}/artifacts/{artifact_id}"))
        .body(Body::empty())
        .expect("artifact request");
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {TOKEN}")).expect("bearer header"),
    );
    request
        .extensions_mut()
        .insert(ConnectInfo::<SocketAddr>(SocketAddr::from((
            [127, 0, 0, 1],
            51_515,
        ))));
    let response = build_router(state.clone())
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("artifact body");
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn orchestrator_delivery_plan_keeps_git_clean_and_auto_merges_into_main() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(gated_worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha).await;

    let started = start_orchestrator_delivery(&rig).await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    wait_plan_gate(&rig, &run_id, &scout_id).await;

    let submitted = submit_plan(&rig, &run_id).await;
    let artifact_id = submitted["artifact"]["artifact_id"]
        .as_str()
        .expect("artifact id")
        .to_owned();
    let artifact_path = submitted["artifact"]["path"]
        .as_str()
        .expect("artifact path")
        .to_owned();

    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "",
        "plan submission must leave the user's checkout untouched"
    );
    assert!(
        !rig.repo_root.join(".braid").exists(),
        "the managed plan must not create `.braid/` inside the repository"
    );
    let expected_plan_path = rig
        .data_dir
        .join("agent-team-plans")
        .join(&rig.thread_id)
        .join(format!("{run_id}.md"));
    assert!(
        Path::new(&artifact_path).is_absolute(),
        "managed plan path must be absolute: {artifact_path}"
    );
    assert_eq!(
        Path::new(&artifact_path),
        expected_plan_path.as_path(),
        "managed plan must live under the host data dir"
    );
    assert_eq!(
        std::fs::read_to_string(&expected_plan_path).expect("plan file written"),
        PLAN_TEXT
    );

    let (status, body) = artifact_get(&rig.state, &rig.thread_id, &artifact_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: ThreadArtifactContentResponse =
        serde_json::from_value(body).expect("artifact content response");
    assert_eq!(parsed.content, PLAN_TEXT);
    assert_eq!(parsed.artifact.artifact_id, artifact_id);

    let advanced = advance_plan(&rig, &run_id).await;
    assert_eq!(
        advanced.status,
        CommandStatus::Accepted,
        "{:?}",
        advanced.error
    );

    rig.wait_worker_count(2).await;
    let implementer = rig.wait_worker_by_agent("implementer").await;
    let implementer_id = implementer.worker_id.clone();
    let worktree_path = rig.wait_worker_worktree(&implementer_id).await;
    assert!(
        worktree_path.is_dir(),
        "the implementer worktree must exist on disk: {}",
        worktree_path.display()
    );
    std::fs::write(worktree_path.join("feature.txt"), "delivered feature\n")
        .expect("write feature file into implementer worktree");
    rig.provider.release_start();

    rig.wait_worker_terminal(&implementer_id).await;
    let reviewer = rig.wait_worker_by_agent("reviewer").await;
    rig.wait_worker_terminal(&reviewer.worker_id).await;
    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(
        run.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );

    assert_eq!(
        std::fs::read_to_string(rig.repo_root.join("feature.txt")).expect("merged feature file"),
        "delivered feature\n"
    );
    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "",
        "auto-merge must leave the main checkout clean"
    );
    let implementer = rig.worker(&implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    let wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(wake.user_message.text.contains("final delivery report"));
    rig.runtime.shutdown().await;
}

#[tokio::test]
async fn orchestrator_delivery_dirty_main_workspace_pauses_and_wakes_leader() {
    let alpha = provider();
    alpha.queue_turn(worker_report_turn(SCOUT_DONE_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    alpha.queue_turn(worker_report_turn(IMPLEMENT_DONE_REPORT));
    alpha.queue_turn(worker_report_turn(REVIEW_APPROVED_REPORT));
    alpha.queue_turn(MockTurnScript::default());
    let rig = Rig::new(alpha).await;

    let started = start_orchestrator_delivery(&rig).await;
    let run_id = started.playbook_run_id.clone();
    let scout_id = started.stages[0].worker_id.clone().expect("scout");
    wait_plan_gate(&rig, &run_id, &scout_id).await;

    submit_plan(&rig, &run_id).await;
    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "",
        "the checkout must be clean before the dirty-file fixture"
    );
    std::fs::write(rig.repo_root.join("dirty.txt"), "not committed\n")
        .expect("write dirty file into main checkout");
    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "?? dirty.txt",
        "the main checkout must report the untracked file"
    );

    let advanced = advance_plan(&rig, &run_id).await;
    assert_eq!(
        advanced.status,
        CommandStatus::Accepted,
        "{:?}",
        advanced.error
    );

    rig.wait_worker_count(2).await;
    let implementer = rig.wait_worker_by_agent("implementer").await;
    let implementer_id = implementer.worker_id.clone();
    rig.wait_worker_terminal(&implementer_id).await;
    let reviewer = rig.wait_worker_by_agent("reviewer").await;
    rig.wait_worker_terminal(&reviewer.worker_id).await;

    let run = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Paused
        })
        .await;
    assert!(run.completed_at.is_none());
    assert_eq!(run.current_stage_index, 4);
    assert_eq!(run.stages[4].status, AgentTeamPlaybookStageStatus::Active);

    let wake = rig.wait_wake_turn("dirty_worktree").await;
    let text = &wake.user_message.text;
    assert!(text.contains("dirty_worktree"), "{text}");
    assert!(
        text.contains("target worktree is dirty"),
        "the wake must report the merge precondition: {text}"
    );
    assert!(
        text.contains("uncommitted changes") && text.contains("retry"),
        "the wake must tell the leader to clean up and retry: {text}"
    );

    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "?? dirty.txt",
        "the paused delivery must leave the main checkout untouched"
    );
    assert!(
        !rig.repo_root.join("feature.txt").exists(),
        "no implementer work must be merged while the target checkout is dirty"
    );
    let implementer = rig.worker(&implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Pending
    );

    // Cleaning the checkout and retrying the pending manual merge resumes the paused deliver stage.
    std::fs::remove_file(rig.repo_root.join("dirty.txt")).expect("remove dirty file");
    let retry = rig
        .submit(
            "manual-deliver-merge",
            Command::AgentTeamWorktreeMerge(AgentTeamWorktreeMergeParams {
                thread_id: rig.thread_id.clone(),
                worker_id: implementer_id.clone(),
            }),
        )
        .await;
    assert_eq!(retry.status, CommandStatus::Accepted, "{:?}", retry.error);
    let completed = rig
        .wait_run(&run_id, |run| {
            run.status == AgentTeamPlaybookRunStatus::Completed
        })
        .await;
    assert_eq!(
        completed.stages[4].status,
        AgentTeamPlaybookStageStatus::Completed
    );
    let implementer = rig.worker(&implementer_id).await;
    assert_eq!(
        implementer.worktree_merge_state,
        AgentTeamWorktreeMergeState::Merged
    );
    assert_eq!(
        git_status_short(&rig.repo_root, &rig.home),
        "",
        "a successful retry merge must leave the checkout clean"
    );
    let final_wake = rig.wait_wake_turn("completed all playbook stages").await;
    assert!(
        final_wake
            .user_message
            .text
            .contains("completed all playbook stages"),
        "{}",
        final_wake.user_message.text
    );
    rig.runtime.shutdown().await;
}
