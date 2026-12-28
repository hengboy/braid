//! Scriptable `braid` CLI commands backed by a running host over HTTP and `/ws/rpc`.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{CliError, HostEndpoint, Http, RpcSession, segment};
use crate::skills::{self, SkillsAction};

#[derive(Debug, clap::Subcommand)]
pub enum ClientAction {
    /// Inspect registered projects.
    Project {
        #[command(subcommand)]
        action: ProjectAction,
    },
    /// Create, inspect, message or wait for threads.
    Thread {
        #[command(subcommand)]
        action: ThreadAction,
    },
    /// List or remove isolated worktrees.
    Worktree {
        #[command(subcommand)]
        action: WorktreeAction,
    },
    /// Read one thread's workspace diff.
    Diff {
        #[command(subcommand)]
        action: DiffAction,
    },
    /// List thread checkpoints.
    Checkpoint {
        #[command(subcommand)]
        action: CheckpointAction,
    },
    /// Inspect or install the Braid agent skill.
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Manage Agent Team agents, playbooks and workers on a running-host thread.
    AgentTeam {
        #[command(subcommand)]
        action: AgentTeamAction,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum ProjectAction {
    /// List registered projects.
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum ThreadAction {
    /// Create a thread and optionally send its first prompt.
    Create {
        #[arg(long)]
        project: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long, default_value = "supervised")]
        permission_mode: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        isolate: bool,
        #[arg(long)]
        base_branch: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// List threads, optionally scoped to one project.
    List {
        #[arg(long)]
        project: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long)]
        json: bool,
    },
    /// Show a thread snapshot.
    Show {
        thread_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Read a thread's persisted turns and snapshot.
    Read {
        thread_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Send a user message to a thread.
    Send {
        thread_id: String,
        #[arg(long)]
        text: String,
        #[arg(long)]
        wait: bool,
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// Wait until a thread becomes idle or the timeout expires.
    Wait {
        thread_id: String,
        #[arg(long, default_value = "idle")]
        until: String,
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        #[arg(long)]
        json: bool,
    },
    /// Cancel the active or oldest queued turn of a thread.
    Cancel {
        thread_id: String,
        #[arg(long)]
        turn: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum WorktreeAction {
    /// List workspaces of one project.
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        json: bool,
    },
    /// Remove one isolated worktree through the host clean command.
    Rm {
        workspace_id: String,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum DiffAction {
    /// Show the workspace diff for a thread.
    Show {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        checkpoint: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum CheckpointAction {
    /// List checkpoints of a thread.
    List {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub enum AgentTeamAction {
    /// List effective global Agent Team agents.
    Agents {
        #[arg(long)]
        json: bool,
    },
    /// List built-in and custom Agent Team playbooks.
    Playbooks {
        #[arg(long)]
        json: bool,
    },
    /// Spawn one Agent Worker on a thread.
    Spawn {
        #[arg(long)]
        thread: String,
        #[arg(
            long,
            conflicts_with = "provider",
            required_unless_present = "provider"
        )]
        agent: Option<String>,
        #[arg(long, conflicts_with = "agent", required_unless_present = "agent")]
        provider: Option<String>,
        #[arg(long)]
        goal: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(
            long,
            value_parser = ["read_only", "auto_write", "isolated_write", "full_access"]
        )]
        permission: Option<String>,
        #[arg(
            long,
            value_parser = ["shared_read", "shared_write", "isolated_worktree"]
        )]
        isolation: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show Agent Workers of a thread.
    Workers {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        worker: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Send a live steering message to an Agent Worker.
    Steer {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        worker: String,
        #[arg(long)]
        text: String,
        #[arg(long)]
        json: bool,
    },
    /// Cancel an Agent Worker.
    Cancel {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        worker: String,
        #[arg(long)]
        json: bool,
    },
    /// Merge an isolated Agent Worker worktree.
    Merge {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        worker: String,
        #[arg(long)]
        json: bool,
    },
    /// Discard an isolated Agent Worker worktree.
    Discard {
        #[arg(long)]
        thread: String,
        #[arg(long)]
        worker: String,
        #[arg(long)]
        json: bool,
    },
}

fn wants_json(action: &ClientAction) -> bool {
    match action {
        ClientAction::Project {
            action: ProjectAction::List { json },
        } => *json,
        ClientAction::Thread { action } => match action {
            ThreadAction::Create { json, .. }
            | ThreadAction::List { json, .. }
            | ThreadAction::Show { json, .. }
            | ThreadAction::Read { json, .. }
            | ThreadAction::Send { json, .. }
            | ThreadAction::Wait { json, .. }
            | ThreadAction::Cancel { json, .. } => *json,
        },
        ClientAction::Worktree { action } => match action {
            WorktreeAction::List { json, .. } | WorktreeAction::Rm { json, .. } => *json,
        },
        ClientAction::Diff {
            action: DiffAction::Show { json, .. },
        } => *json,
        ClientAction::Checkpoint {
            action: CheckpointAction::List { json, .. },
        } => *json,
        ClientAction::Skills { action } => skills::wants_json(action),
        ClientAction::AgentTeam { action } => match action {
            AgentTeamAction::Agents { json, .. }
            | AgentTeamAction::Playbooks { json, .. }
            | AgentTeamAction::Spawn { json, .. }
            | AgentTeamAction::Workers { json, .. }
            | AgentTeamAction::Steer { json, .. }
            | AgentTeamAction::Cancel { json, .. }
            | AgentTeamAction::Merge { json, .. }
            | AgentTeamAction::Discard { json, .. } => *json,
        },
    }
}

fn emit(result: Result<Value, CliError>, compact: bool) -> i32 {
    match result {
        Ok(value) => {
            let envelope = json!({ "ok": true, "result": value });
            if compact {
                println!("{}", serde_json::to_string(&envelope).unwrap_or_default());
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&envelope).unwrap_or_default()
                );
            }
            0
        }
        Err(error) => {
            let envelope = json!({
                "ok": false,
                "error": { "code": error.code, "message": error.message },
            });
            if compact {
                println!("{}", serde_json::to_string(&envelope).unwrap_or_default());
            } else {
                eprintln!("error: {}: {}", error.code, error.message);
            }
            1
        }
    }
}

/// Execute one client command and return its process exit code.
pub async fn run(action: ClientAction, data_dir: &Path) -> i32 {
    let compact = wants_json(&action);
    let result = run_inner(action, data_dir).await;
    emit(result, compact)
}

async fn run_inner(action: ClientAction, data_dir: &Path) -> Result<Value, CliError> {
    match action {
        ClientAction::Project {
            action: ProjectAction::List { .. },
        } => {
            let endpoint = HostEndpoint::discover(data_dir)?;
            let http = Http::new(endpoint)?;
            let response = http.get("/api/projects").await?;
            Ok(response.get("projects").cloned().unwrap_or(json!([])))
        }
        ClientAction::Thread { action } => run_thread(action, data_dir).await,
        ClientAction::Worktree { action } => run_worktree(action, data_dir).await,
        ClientAction::Diff {
            action: DiffAction::Show {
                thread, checkpoint, ..
            },
        } => {
            let endpoint = HostEndpoint::discover(data_dir)?;
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let snapshot = rpc.subscribe_snapshot(&thread).await?;
            let project_id = snapshot
                .pointer("/thread/project_id")
                .and_then(Value::as_str)
                .ok_or_else(|| CliError::new("not_found", "thread has no project"))?;
            let workspace_id = snapshot
                .pointer("/thread/workspace_id")
                .and_then(Value::as_str)
                .ok_or_else(|| CliError::new("not_found", "thread has no workspace"))?;
            let http = Http::new(endpoint)?;
            let mut path = format!(
                "/api/projects/{}/diff?workspace_id={}",
                segment(project_id),
                segment(workspace_id)
            );
            if let Some(checkpoint) = checkpoint {
                path.push_str(&format!("&checkpoint_id={}", segment(&checkpoint)));
            }
            http.get(&path).await
        }
        ClientAction::Checkpoint {
            action: CheckpointAction::List { thread, .. },
        } => {
            let endpoint = HostEndpoint::discover(data_dir)?;
            let http = Http::new(endpoint)?;
            let response = http
                .get(&format!("/api/threads/{}/checkpoints", segment(&thread)))
                .await?;
            Ok(response.get("checkpoints").cloned().unwrap_or(json!([])))
        }
        ClientAction::Skills { action } => skills::run(action),
        ClientAction::AgentTeam { action } => run_agent_team(action, data_dir).await,
    }
}

async fn run_thread(action: ThreadAction, data_dir: &Path) -> Result<Value, CliError> {
    let endpoint = HostEndpoint::discover(data_dir)?;
    match action {
        ThreadAction::List { project, limit, .. } => {
            let http = Http::new(endpoint)?;
            if let Some(project) = project {
                let response = http
                    .get(&format!("/api/projects/{}/threads", segment(&project)))
                    .await?;
                return Ok(response.get("threads").cloned().unwrap_or(json!([])));
            }
            let response = http
                .get(&format!("/api/recent-threads?limit={}", limit.clamp(1, 50)))
                .await?;
            Ok(response.get("threads").cloned().unwrap_or(json!([])))
        }
        ThreadAction::Show { thread_id, .. } | ThreadAction::Read { thread_id, .. } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.subscribe_snapshot(&thread_id).await
        }
        ThreadAction::Create {
            project,
            title,
            provider,
            model,
            reasoning_effort,
            permission_mode,
            prompt,
            isolate,
            base_branch,
            wait,
            timeout,
            ..
        } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let (provider, model) =
                resolve_provider_model(rpc.descriptor(), provider.as_deref(), model.as_deref())?;
            let title = title
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| derive_title(prompt.as_deref()));
            let created = rpc
                .request(
                    "thread_create",
                    json!({
                        "project_id": project,
                        "title": title,
                        "provider": provider,
                        "model": model,
                        "reasoning_effort": reasoning_effort,
                        "permission_mode": permission_mode,
                        "interaction_mode": "normal",
                        "workspace_mode": if isolate { "worktree" } else { "auto" },
                        "worktree_base_branch": base_branch,
                    }),
                )
                .await?;
            let thread_id = created
                .get("thread_id")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    CliError::new("invalid_response", "thread_create returned no thread_id")
                })?
                .to_owned();
            let workspace_id = created
                .get("workspace_id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let mut result = json!({
                "thread_id": thread_id,
                "workspace_id": workspace_id,
                "title": created.get("title").cloned().unwrap_or(json!(title)),
                "provider": created.get("provider").cloned().unwrap_or(json!(provider)),
                "model": created.get("model").cloned().unwrap_or(json!(model)),
                "status": created.get("status").cloned().unwrap_or(json!("idle")),
            });
            if let Some(workspace_id) = workspace_id.as_deref()
                && let Ok(Value::Array(workspaces)) = Http::new(endpoint.clone())?
                    .get(&format!("/api/projects/{}/workspaces", segment(&project)))
                    .await
                && let Some(workspace) = workspaces
                    .into_iter()
                    .find(|row| row["workspace_id"].as_str() == Some(workspace_id))
            {
                result["branch_name"] =
                    workspace.get("branch_name").cloned().unwrap_or(Value::Null);
            }
            if let Some(text) = prompt.filter(|value| !value.trim().is_empty()) {
                let submitted = rpc
                    .request(
                        "message_submit",
                        json!({
                            "thread_id": thread_id,
                            "message": { "text": text, "attachments": [] },
                            "dispatch_mode": "start_immediately",
                            "delivery_intent": "auto",
                            "provider": null,
                            "model": null,
                            "reasoning_effort": null,
                            "permission_mode": null,
                            "interaction_mode": null,
                        }),
                    )
                    .await?;
                result["dispatch"] = submitted.get("dispatch").cloned().unwrap_or(Value::Null);
                result["turn_id"] = submitted.get("turn_id").cloned().unwrap_or(Value::Null);
                if wait {
                    let waited = rpc
                        .wait_thread(&thread_id, Duration::from_secs(timeout.clamp(1, 3600)))
                        .await?;
                    result["status"] = waited["status"].clone();
                    result["last_turn"] = waited["last_turn"].clone();
                }
            }
            Ok(result)
        }
        ThreadAction::Send {
            thread_id,
            text,
            wait,
            timeout,
            ..
        } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let submitted = rpc
                .request(
                    "message_submit",
                    json!({
                        "thread_id": thread_id,
                        "message": { "text": text, "attachments": [] },
                        "dispatch_mode": "start_immediately",
                        "delivery_intent": "auto",
                        "provider": null,
                        "model": null,
                        "reasoning_effort": null,
                        "permission_mode": null,
                        "interaction_mode": null,
                    }),
                )
                .await?;
            let mut result = json!({
                "thread_id": thread_id,
                "dispatch": submitted.get("dispatch").cloned().unwrap_or(Value::Null),
                "turn_id": submitted.get("turn_id").cloned().unwrap_or(Value::Null),
                "queued_turn_id": submitted.get("queued_turn_id").cloned().unwrap_or(Value::Null),
            });
            if wait {
                let waited = rpc
                    .wait_thread(&thread_id, Duration::from_secs(timeout.clamp(1, 3600)))
                    .await?;
                result["status"] = waited["status"].clone();
                result["last_turn"] = waited["last_turn"].clone();
            }
            Ok(result)
        }
        ThreadAction::Wait {
            thread_id,
            until,
            timeout,
            ..
        } => {
            if until != "idle" {
                return Err(CliError::new(
                    "validation_failed",
                    format!("unsupported wait condition `{until}`; only `idle` is supported"),
                ));
            }
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.wait_thread(&thread_id, Duration::from_secs(timeout.clamp(1, 3600)))
                .await
        }
        ThreadAction::Cancel {
            thread_id, turn, ..
        } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let mut target = turn;
            let mut queued = false;
            if target.is_none() {
                let snapshot = rpc.subscribe_snapshot(&thread_id).await?;
                if let Some(active) = snapshot
                    .get("turns")
                    .and_then(Value::as_array)
                    .and_then(|turns| {
                        turns.iter().rev().find(|turn| {
                            matches!(
                                turn.get("status").and_then(Value::as_str),
                                Some("preparing" | "running" | "waiting_approval")
                            )
                        })
                    })
                    .and_then(|turn| turn.get("turn_id").and_then(Value::as_str))
                {
                    target = Some(active.to_owned());
                } else if let Some(first_queued) = snapshot
                    .get("queued_turns")
                    .and_then(Value::as_array)
                    .and_then(|turns| turns.first())
                    .and_then(|turn| turn.get("turn_id").and_then(Value::as_str))
                {
                    target = Some(first_queued.to_owned());
                    queued = true;
                }
            }
            let turn_id = target.ok_or_else(|| {
                CliError::new(
                    "no_active_turn",
                    format!("thread `{thread_id}` has no active or queued turn to cancel"),
                )
            })?;
            if queued {
                let result = rpc
                    .request(
                        "queued_turn_cancel",
                        json!({ "thread_id": thread_id, "turn_id": turn_id }),
                    )
                    .await?;
                return Ok(json!({
                    "thread_id": thread_id,
                    "turn_id": turn_id,
                    "status": result.get("status").cloned().unwrap_or(json!("cancelled")),
                }));
            }
            let result = rpc
                .request(
                    "turn_cancel",
                    json!({
                        "thread_id": thread_id,
                        "turn_id": turn_id,
                        "hold_queue": false,
                    }),
                )
                .await?;
            Ok(json!({
                "thread_id": thread_id,
                "turn_id": result.get("turn_id").cloned().unwrap_or(json!(turn_id)),
                "status": result.get("status").cloned().unwrap_or(json!("cancelled")),
            }))
        }
    }
}

async fn run_agent_team(action: AgentTeamAction, data_dir: &Path) -> Result<Value, CliError> {
    let endpoint = HostEndpoint::discover(data_dir)?;
    match action {
        AgentTeamAction::Agents { .. } => {
            let http = Http::new(endpoint)?;
            let response = http.get("/api/agent_team/agents").await?;
            Ok(response.get("agents").cloned().unwrap_or(json!([])))
        }
        AgentTeamAction::Playbooks { .. } => {
            let http = Http::new(endpoint)?;
            let response = http.get("/api/agent_team/playbooks").await?;
            Ok(response.get("playbooks").cloned().unwrap_or(json!([])))
        }
        AgentTeamAction::Spawn {
            thread,
            agent,
            provider,
            goal,
            title,
            model,
            effort,
            permission,
            isolation,
            wait,
            ..
        } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let target = json!({
                "agent_id": agent,
                "provider": provider,
                "model": model,
                "reasoning_effort": effort,
                "permission_policy": permission,
                "isolation_mode": isolation,
                "title": title,
                "task_packet": { "goal": goal },
            });
            let mut result = rpc
                .request(
                    "agent_team_worker_spawn",
                    json!({
                        "thread_id": thread,
                        "parent_turn_id": null,
                        "trigger_source": "user_mention",
                        "targets": [target],
                    }),
                )
                .await?;
            if wait {
                let worker_ids = result
                    .get("workers")
                    .and_then(Value::as_array)
                    .map(|workers| {
                        workers
                            .iter()
                            .filter_map(|worker| worker.get("worker_id").and_then(Value::as_str))
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let waited = wait_agent_team_workers(
                    &mut rpc,
                    &thread,
                    &worker_ids,
                    Duration::from_secs(300),
                )
                .await?;
                result["workers"] = waited;
            }
            Ok(result)
        }
        AgentTeamAction::Workers { thread, worker, .. } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            let snapshot = rpc.subscribe_snapshot(&thread).await?;
            let workers = snapshot
                .get("agent_team_workers")
                .cloned()
                .unwrap_or(json!([]));
            if let Some(worker_id) = worker {
                let selected = workers
                    .as_array()
                    .and_then(|rows| {
                        rows.iter().find(|row| {
                            row.get("worker_id").and_then(Value::as_str) == Some(worker_id.as_str())
                        })
                    })
                    .cloned()
                    .ok_or_else(|| {
                        CliError::new(
                            "not_found",
                            format!(
                                "agent_team worker `{worker_id}` was not found on thread `{thread}`"
                            ),
                        )
                    })?;
                Ok(selected)
            } else {
                Ok(json!({ "thread_id": thread, "workers": workers }))
            }
        }
        AgentTeamAction::Steer {
            thread,
            worker,
            text,
            ..
        } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.request(
                "agent_team_worker_steer",
                json!({ "thread_id": thread, "worker_id": worker, "text": text }),
            )
            .await
        }
        AgentTeamAction::Cancel { thread, worker, .. } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.request(
                "agent_team_worker_cancel",
                json!({ "thread_id": thread, "worker_id": worker }),
            )
            .await
        }
        AgentTeamAction::Merge { thread, worker, .. } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.request(
                "agent_team_worktree_merge",
                json!({ "thread_id": thread, "worker_id": worker }),
            )
            .await
        }
        AgentTeamAction::Discard { thread, worker, .. } => {
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.request(
                "agent_team_worktree_discard",
                json!({ "thread_id": thread, "worker_id": worker }),
            )
            .await
        }
    }
}

async fn wait_agent_team_workers(
    rpc: &mut RpcSession,
    thread_id: &str,
    worker_ids: &[String],
    timeout: Duration,
) -> Result<Value, CliError> {
    if worker_ids.is_empty() {
        return Ok(json!([]));
    }
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = rpc.subscribe_snapshot(thread_id).await?;
        let rows = snapshot
            .get("agent_team_workers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let selected = worker_ids
            .iter()
            .filter_map(|worker_id| {
                rows.iter()
                    .find(|row| {
                        row.get("worker_id").and_then(Value::as_str) == Some(worker_id.as_str())
                    })
                    .cloned()
            })
            .collect::<Vec<_>>();
        let all_terminal = selected.len() == worker_ids.len()
            && selected.iter().all(|row| {
                matches!(
                    row.get("status").and_then(Value::as_str),
                    Some("completed" | "failed" | "cancelled" | "interrupted")
                )
            });
        if all_terminal {
            return Ok(Value::Array(selected));
        }
        if Instant::now() >= deadline {
            return Err(CliError::new(
                "timeout",
                format!(
                    "Agent Team workers on thread `{thread_id}` did not finish before the timeout"
                ),
            ));
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

async fn run_worktree(action: WorktreeAction, data_dir: &Path) -> Result<Value, CliError> {
    let endpoint = HostEndpoint::discover(data_dir)?;
    match action {
        WorktreeAction::List { project, .. } => {
            let http = Http::new(endpoint)?;
            let response = http
                .get(&format!("/api/projects/{}/workspaces", segment(&project)))
                .await?;
            Ok(response.get("workspaces").cloned().unwrap_or(json!([])))
        }
        WorktreeAction::Rm {
            workspace_id,
            project,
            force,
            ..
        } => {
            let project_id = match project {
                Some(project) => project,
                None => {
                    let http = Http::new(endpoint.clone())?;
                    let projects = http
                        .get("/api/projects")
                        .await?
                        .get("projects")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut found = None;
                    for project in projects {
                        let Some(id) = project.get("project_id").and_then(Value::as_str) else {
                            continue;
                        };
                        let Ok(response) = http
                            .get(&format!("/api/projects/{}/workspaces", segment(id)))
                            .await
                        else {
                            continue;
                        };
                        if response
                            .get("workspaces")
                            .and_then(Value::as_array)
                            .is_some_and(|rows| {
                                rows.iter().any(|row| {
                                    row.get("workspace_id").and_then(Value::as_str)
                                        == Some(workspace_id.as_str())
                                })
                            })
                        {
                            found = Some(id.to_owned());
                            break;
                        }
                    }
                    found.ok_or_else(|| {
                        CliError::new(
                            "not_found",
                            format!("workspace `{workspace_id}` was not found on this host"),
                        )
                    })?
                }
            };
            let mut rpc = RpcSession::connect(&endpoint).await?;
            rpc.request(
                "workspace_clean",
                json!({
                    "project_id": project_id,
                    "workspace_id": workspace_id,
                    "force": force,
                }),
            )
            .await
        }
    }
}

fn resolve_provider_model(
    descriptor: &Value,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<(String, String), CliError> {
    let providers = descriptor
        .get("available_providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    fn health(row: &Value) -> &str {
        row.pointer("/health/status")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
    }
    let chosen = if let Some(provider) = provider {
        providers
            .iter()
            .find(|row| row.get("provider_id").and_then(Value::as_str) == Some(provider))
            .ok_or_else(|| {
                CliError::new(
                    "provider_not_found",
                    format!("provider `{provider}` is not available on this host"),
                )
            })?
    } else {
        providers
            .iter()
            .find(|row| health(row) == "ready" && !models_of(row).is_empty())
            .or_else(|| providers.iter().find(|row| !models_of(row).is_empty()))
            .ok_or_else(|| {
                CliError::new(
                    "no_ready_provider",
                    "no ready provider with a model is available on this host",
                )
            })?
    };
    let provider_id = chosen
        .get("provider_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let model_id = match model {
        Some(model) => model.to_owned(),
        None => models_of(chosen).first().cloned().ok_or_else(|| {
            CliError::new(
                "no_model_available",
                format!("provider `{provider_id}` exposes no model; pass --model"),
            )
        })?,
    };
    Ok((provider_id, model_id))
}

fn models_of(row: &Value) -> Vec<String> {
    row.get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("model_id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn derive_title(prompt: Option<&str>) -> String {
    let line = prompt
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("CLI thread");
    let mut title = String::new();
    for ch in line.chars().take(80) {
        title.push(ch);
    }
    title
}
