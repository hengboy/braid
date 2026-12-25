//! Isolated browser subagent lifecycle: exclusive tab binding, host-fenced execution, untrusted
//! summary separation and independently aggregated host facts.

use std::time::Instant;

use braid_protocol::browser::{
    BrowserActRequest, BrowserActionKind, BrowserActionPermission, BrowserHostFacts,
    BrowserScreenshotRequest, BrowserSessionStatus, BrowserSpace, BrowserSubagentAction,
    BrowserSubagentDetailResponse, BrowserSubagentMessageRequest, BrowserSubagentRun,
    BrowserSubagentRunsResponse, BrowserSubagentStatus, BrowserSubagentStep, LeaseOwnerKind,
    LeaseStatus, NavigateBrowserRequest, OpenBrowserSessionRequest, PolicyDecision,
    StartBrowserSubagentRequest,
};
use braid_protocol::domain::ServerEvent;
use uuid::Uuid;

use crate::audit::{redact_url, sanitize_host_facts};
use crate::error::{BrowserError, BrowserResult};
use crate::service::{BrowserService, origin_of};
use crate::snapshot::SnapshotRequest;

/// Default action budget for one subagent turn.
const DEFAULT_MAX_STEPS: u32 = 10;
/// Upper bound on actions executed in one subagent turn.
const MAX_STEPS: u32 = 20;
/// Longest untrusted page summary retained on a subagent run.
const SUMMARY_LIMIT_BYTES: usize = 1024;

/// Orchestrates isolated browser subagent runs and their host-authoritative evidence.
pub struct BrowserSubagentManager;

#[derive(Default)]
struct BatchOutcome {
    waiting_human: bool,
    stopped: bool,
    failure: Option<String>,
    masked_seen: bool,
    masked_recorded: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeaseState {
    Owned,
    HumanHeld,
    Lost,
}

impl BrowserSubagentManager {
    /// Start one isolated browser subagent bound to a fresh exclusive tab and lease.
    pub async fn start_subagent(
        service: &BrowserService,
        request: &StartBrowserSubagentRequest,
        actor: &str,
        agent_opened: bool,
    ) -> BrowserResult<BrowserSubagentRun> {
        let task = request.task.trim();
        if task.is_empty() {
            return Err(BrowserError::InvalidRequest(
                "start_subagent requires a non-empty task".to_owned(),
            ));
        }
        let space = resolve_space(service, request).await?;
        let run_id = Uuid::now_v7().to_string();
        let owner = owner_id(&run_id);
        let open_request = OpenBrowserSessionRequest {
            space_id: space.space_id.clone(),
            thread_id: request.thread_id.clone(),
            url: None,
        };
        let session = if agent_opened {
            service.open_agent_session(&open_request).await?
        } else {
            service.open_session(&open_request).await?
        };
        let acquired = service
            .leases()
            .acquire(&session.session_id, &owner, false, None)
            .await?;
        if acquired.queued {
            let _ = service.close_session(&session.session_id).await;
            return Err(BrowserError::Internal(
                "failed to acquire an exclusive lease for the new subagent tab".to_owned(),
            ));
        }
        let now = braid_core::now_ms();
        let mut run = BrowserSubagentRun {
            run_id: run_id.clone(),
            space_id: space.space_id.clone(),
            session_id: session.session_id.clone(),
            project_id: space
                .project_id
                .clone()
                .or_else(|| request.project_id.clone()),
            thread_id: request.thread_id.clone(),
            parent_turn_id: request.parent_turn_id.clone(),
            actor: actor.to_owned(),
            task: request.task.clone(),
            status: BrowserSubagentStatus::Running,
            fencing_token: Some(acquired.lease.fencing_token),
            isolated_tools_only: true,
            step_count: 0,
            final_url: String::new(),
            untrusted_summary: None,
            host_facts: Default::default(),
            screenshot_blob_sha256s: Vec::new(),
            error: None,
            created_at: now,
            updated_at: now,
            finished_at: None,
        };
        service.storage().insert_browser_subagent_run(&run).await?;
        service
            .publish_event(ServerEvent::BrowserSubagentUpdated { run: run.clone() })
            .await;

        let target = target_url(request.url.as_deref(), &request.task);
        let scripted = request
            .steps
            .clone()
            .filter(|actions| !actions.is_empty())
            .or_else(|| {
                request
                    .actions
                    .clone()
                    .filter(|actions| !actions.is_empty())
            });
        let outcome = if let Some(actions) = scripted {
            run_steps(
                service,
                &mut run,
                &space,
                &actions,
                target,
                request.max_steps,
            )
            .await?
        } else if target.is_some() {
            run_batch(service, &mut run, &space, target, request.max_steps, false).await?
        } else {
            BatchOutcome::default()
        };
        finalize_run(service, run, outcome.waiting_human, outcome.failure).await
    }

    /// Wake an idle or waiting subagent and execute another isolated turn on the same tab.
    pub async fn send_message(
        service: &BrowserService,
        run_id: &str,
        request: &BrowserSubagentMessageRequest,
        _actor: &str,
    ) -> BrowserResult<BrowserSubagentRun> {
        let mut run = load_run(service, run_id).await?;
        if !matches!(
            run.status,
            BrowserSubagentStatus::Idle | BrowserSubagentStatus::WaitingHuman
        ) {
            return Err(BrowserError::InvalidRequest(format!(
                "browser subagent `{run_id}` is not idle or waiting for a human"
            )));
        }
        let session = service.get_session(&run.session_id).await?;
        if matches!(
            session.status,
            BrowserSessionStatus::Closed | BrowserSessionStatus::Crashed
        ) {
            return Err(BrowserError::SessionClosed);
        }
        let space = service.get_space(&session.space_id).await?;
        let owner = owner_id(run_id);
        let now = braid_core::now_ms();
        let current = service.leases().get_lease(&run.session_id).await?;
        let active = current
            .as_ref()
            .filter(|lease| lease.status == LeaseStatus::Active && lease.expires_at > now);
        if let Some(lease) = active {
            if lease.owner_kind != LeaseOwnerKind::Agent || lease.owner_id != owner {
                mark_run_waiting(service, &mut run).await?;
                return Err(BrowserError::ControlRevoked);
            }
            let renewed = service
                .leases()
                .renew(&run.session_id, lease.fencing_token, None)
                .await?;
            run.fencing_token = Some(renewed.fencing_token);
        } else {
            let acquired = service
                .leases()
                .acquire(&run.session_id, &owner, false, None)
                .await?;
            if acquired.queued {
                mark_run_waiting(service, &mut run).await?;
                return Err(BrowserError::ControlRevoked);
            }
            run.fencing_token = Some(acquired.lease.fencing_token);
        }
        run.error = None;
        let Some(saved) = service
            .storage()
            .set_browser_subagent_run_running(run_id, run.fencing_token, now)
            .await?
        else {
            if let Some(lease) = service.leases().get_lease(&run.session_id).await?
                && lease.owner_id == owner
                && lease.status == LeaseStatus::Active
            {
                let _ = service
                    .leases()
                    .revoke_for_session_close(&run.session_id)
                    .await;
            }
            return Err(BrowserError::InvalidRequest(format!(
                "browser subagent `{run_id}` is no longer active"
            )));
        };
        run = saved;
        service
            .publish_event(ServerEvent::BrowserSubagentUpdated { run: run.clone() })
            .await;

        let target = target_url(request.url.as_deref(), &request.message);
        let outcome =
            match run_batch(service, &mut run, &space, target, request.max_steps, true).await {
                Ok(outcome) => outcome,
                Err(error) => BatchOutcome {
                    failure: Some(format!("browser subagent batch failed: {error}")),
                    stopped: true,
                    ..Default::default()
                },
            };
        finalize_run(service, run, outcome.waiting_human, outcome.failure).await
    }

    /// Switch every active running subagent bound to a taken-over tab to `WaitingHuman`.
    pub async fn on_human_takeover(
        service: &BrowserService,
        session_id: &str,
    ) -> BrowserResult<()> {
        let runs = service
            .storage()
            .transition_browser_subagent_runs_on_takeover(session_id, braid_core::now_ms())
            .await?;
        for run in runs {
            service
                .publish_event(ServerEvent::BrowserSubagentUpdated { run })
                .await;
        }
        Ok(())
    }

    /// Stop a subagent, revoke only its own exclusive lease and persist `Cancelled`.
    pub async fn stop_subagent(
        service: &BrowserService,
        run_id: &str,
    ) -> BrowserResult<BrowserSubagentRun> {
        let run = load_run(service, run_id).await?;
        if matches!(
            run.status,
            BrowserSubagentStatus::Cancelled
                | BrowserSubagentStatus::Completed
                | BrowserSubagentStatus::Failed
        ) {
            return Ok(run);
        }
        let owner = owner_id(run_id);
        if let Some(lease) = service.leases().get_lease(&run.session_id).await?
            && lease.status == LeaseStatus::Active
            && lease.owner_id == owner
        {
            let _ = service
                .leases()
                .revoke_for_session_close(&run.session_id)
                .await?;
        }
        let saved = match service
            .storage()
            .cancel_browser_subagent_run(run_id, braid_core::now_ms())
            .await?
        {
            Some(saved) => saved,
            None => load_run(service, run_id).await?,
        };
        if saved.status == BrowserSubagentStatus::Cancelled {
            service
                .publish_event(ServerEvent::BrowserSubagentUpdated { run: saved.clone() })
                .await;
        }
        Ok(saved)
    }

    /// Load one subagent run together with its ordered steps.
    pub async fn get_subagent_detail(
        service: &BrowserService,
        run_id: &str,
    ) -> BrowserResult<BrowserSubagentDetailResponse> {
        let run = load_run(service, run_id).await?;
        let mut steps = service
            .storage()
            .list_browser_subagent_steps(run_id)
            .await?;
        for step in &mut steps {
            if step.console_errors.is_none() {
                step.console_errors =
                    service.subagent_step_console_errors(&run.session_id, &step.step_id);
            }
        }
        Ok(BrowserSubagentDetailResponse { run, steps })
    }

    /// List subagent runs, optionally filtered by project, session or thread.
    pub async fn list_subagents(
        service: &BrowserService,
        project_id: Option<&str>,
        session_id: Option<&str>,
        thread_id: Option<&str>,
    ) -> BrowserResult<BrowserSubagentRunsResponse> {
        let runs = service
            .storage()
            .list_browser_subagent_runs(project_id, session_id, thread_id)
            .await?;
        Ok(BrowserSubagentRunsResponse { runs })
    }

    /// Reject any attempt to touch another tab with a subagent bound to its exclusive session.
    pub fn authorize_isolated_session(
        run: &BrowserSubagentRun,
        session_id: &str,
    ) -> BrowserResult<()> {
        if run.session_id == session_id {
            Ok(())
        } else {
            Err(BrowserError::PolicyDenied(
                "browser subagent is bound to its exclusive session".to_owned(),
            ))
        }
    }
}

async fn resolve_space(
    service: &BrowserService,
    request: &StartBrowserSubagentRequest,
) -> BrowserResult<BrowserSpace> {
    match (request.space_id.as_deref(), request.project_id.as_deref()) {
        (Some(space_id), project_id) => {
            let space = service.get_space(space_id).await?;
            if let Some(project_id) = project_id
                && space.project_id.as_deref() != Some(project_id)
            {
                return Err(BrowserError::InvalidRequest(
                    "space belongs to a different project than the request".to_owned(),
                ));
            }
            Ok(space)
        }
        (None, Some(project_id)) => service.ensure_project_space(project_id, None).await,
        (None, None) => Err(BrowserError::InvalidRequest(
            "start_subagent requires `project_id` or `space_id`".to_owned(),
        )),
    }
}

async fn load_run(service: &BrowserService, run_id: &str) -> BrowserResult<BrowserSubagentRun> {
    service
        .storage()
        .get_browser_subagent_run(run_id)
        .await?
        .ok_or_else(|| BrowserError::NotFound(format!("browser subagent `{run_id}`")))
}

fn owner_id(run_id: &str) -> String {
    format!("subagent:{run_id}")
}

fn target_url(explicit: Option<&str>, text: &str) -> Option<String> {
    explicit
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .or_else(|| extract_first_http_url(text))
}

fn extract_first_http_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = [lower.find("https://"), lower.find("http://")]
        .into_iter()
        .flatten()
        .min()?;
    let tail = &text[start..];
    let end = tail
        .char_indices()
        .find(|(_, character)| {
            character.is_whitespace() || matches!(character, '"' | '\'' | '<' | '>' | '`')
        })
        .map(|(index, _)| index)
        .unwrap_or(tail.len());
    let candidate = tail[..end]
        .trim_end_matches(|character: char| {
            matches!(
                character,
                '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
            )
        })
        .trim();
    let parsed = url::Url::parse(candidate).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| candidate.to_owned())
}

fn bounded_summary(text: &str) -> String {
    if text.len() <= SUMMARY_LIMIT_BYTES {
        return text.trim().to_owned();
    }
    let mut end = SUMMARY_LIMIT_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", text[..end].trim_end())
}

async fn run_batch(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    space: &BrowserSpace,
    target: Option<String>,
    max_steps: Option<u32>,
    act_on_current: bool,
) -> BrowserResult<BatchOutcome> {
    let mut outcome = BatchOutcome::default();
    let mut remaining = max_steps.unwrap_or(DEFAULT_MAX_STEPS).clamp(1, MAX_STEPS);
    let owner = owner_id(&run.run_id);
    let mut navigated = false;
    if run.status == BrowserSubagentStatus::Cancelled {
        outcome.stopped = true;
        return Ok(outcome);
    }
    if let Some(url) = target.as_deref() {
        if lease_state(service, &run.session_id, &owner).await? != LeaseState::Owned {
            outcome.waiting_human = true;
            outcome.stopped = true;
        } else if remaining > 0 {
            remaining -= 1;
            execute_navigation(service, run, space, url, &owner, &mut outcome).await?;
            navigated = true;
        }
    }
    if run.status == BrowserSubagentStatus::Cancelled {
        outcome.stopped = true;
        return Ok(outcome);
    }
    let should_act = act_on_current || navigated;
    if !outcome.stopped && outcome.failure.is_none() && remaining > 0 && should_act {
        if lease_state(service, &run.session_id, &owner).await? != LeaseState::Owned {
            outcome.waiting_human = true;
            outcome.stopped = true;
        } else {
            remaining -= 1;
            let _ = execute_snapshot(service, run, &owner, &mut outcome).await?;
        }
    }
    if run.status == BrowserSubagentStatus::Cancelled {
        outcome.stopped = true;
        return Ok(outcome);
    }
    if !outcome.stopped && outcome.failure.is_none() && remaining > 0 && should_act {
        if lease_state(service, &run.session_id, &owner).await? != LeaseState::Owned {
            outcome.waiting_human = true;
        } else {
            execute_screenshot(service, run, &owner, &mut outcome).await?;
        }
    }
    Ok(outcome)
}

fn action_tool_name(kind: BrowserActionKind) -> &'static str {
    match kind {
        BrowserActionKind::Click => "click",
        BrowserActionKind::Type => "type",
        BrowserActionKind::Wait => "wait",
        BrowserActionKind::Navigate => "navigate",
        BrowserActionKind::Snapshot => "snapshot",
        BrowserActionKind::Screenshot => "screenshot",
        _ => "browser_act",
    }
}

async fn run_steps(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    space: &BrowserSpace,
    actions: &[BrowserSubagentAction],
    target: Option<String>,
    max_steps: Option<u32>,
) -> BrowserResult<BatchOutcome> {
    let mut outcome = BatchOutcome::default();
    let limit = max_steps.unwrap_or(DEFAULT_MAX_STEPS).clamp(1, MAX_STEPS) as usize;
    let owner = owner_id(&run.run_id);
    let mut last_snapshot_id: Option<String> = None;
    for action in actions.iter().take(limit) {
        if run.status == BrowserSubagentStatus::Cancelled {
            outcome.stopped = true;
            break;
        }
        if lease_state(service, &run.session_id, &owner).await? != LeaseState::Owned {
            outcome.waiting_human = true;
            outcome.stopped = true;
            break;
        }
        match action.kind {
            BrowserActionKind::Navigate => {
                let url = action
                    .url
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| target.clone());
                if let Some(url) = url {
                    execute_navigation(service, run, space, &url, &owner, &mut outcome).await?;
                } else {
                    let started = Instant::now();
                    let session = service.get_session(&run.session_id).await?;
                    let origin = origin_of(&session.url);
                    record_error_step(
                        service,
                        run,
                        ErrorStepInput {
                            tool: "navigate",
                            origin,
                            attempted_url: None,
                            error: BrowserError::InvalidRequest(
                                "navigate step requires `url`".to_owned(),
                            ),
                            started,
                        },
                        &mut outcome,
                    )
                    .await?;
                }
            }
            BrowserActionKind::Snapshot => {
                last_snapshot_id = execute_snapshot(service, run, &owner, &mut outcome).await?;
            }
            BrowserActionKind::Screenshot => {
                execute_screenshot(service, run, &owner, &mut outcome).await?;
            }
            BrowserActionKind::Click | BrowserActionKind::Type | BrowserActionKind::Wait => {
                execute_scripted_act(
                    service,
                    run,
                    action,
                    &owner,
                    last_snapshot_id.clone(),
                    &mut outcome,
                )
                .await?;
            }
            other => {
                let started = Instant::now();
                let session = service.get_session(&run.session_id).await?;
                let origin = origin_of(&session.url);
                record_error_step(
                    service,
                    run,
                    ErrorStepInput {
                        tool: action_tool_name(other),
                        origin,
                        attempted_url: None,
                        error: BrowserError::InvalidRequest(format!(
                            "subagent action `{}` is not supported in scripted steps",
                            other.as_str()
                        )),
                        started,
                    },
                    &mut outcome,
                )
                .await?;
            }
        }
        if outcome.stopped || outcome.failure.is_some() {
            break;
        }
    }
    Ok(outcome)
}

async fn execute_scripted_act(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    action: &BrowserSubagentAction,
    owner: &str,
    last_snapshot_id: Option<String>,
    outcome: &mut BatchOutcome,
) -> BrowserResult<()> {
    let started = Instant::now();
    let session = service.get_session(&run.session_id).await?;
    let tool = action_tool_name(action.kind);
    let fencing_token = run.fencing_token.unwrap_or_default();
    let snapshot_id = action
        .snapshot_id
        .clone()
        .or(last_snapshot_id)
        .unwrap_or_default();
    let request = BrowserActRequest {
        fencing_token,
        snapshot_id,
        node_ref: action.node_ref.clone().unwrap_or_default(),
        kind: action.kind,
        text: action.text.clone(),
        url: action.url.clone(),
        x: action.x,
        y: action.y,
        key: action.key.clone(),
        select_values: action.select_values.clone(),
        wait_ms: action.wait_ms,
        ..Default::default()
    };
    match service
        .act_as(
            &run.session_id,
            &request,
            owner,
            &format!("mcp.browser_{tool}"),
        )
        .await
    {
        Ok(response) => {
            let effects = response.effects.clone().unwrap_or_default();
            let mut facts = response.action.host_facts.clone();
            let final_url = if effects.url.is_empty() {
                facts
                    .final_url
                    .clone()
                    .unwrap_or_else(|| session.url.clone())
            } else {
                effects.url.clone()
            };
            facts.final_url = if final_url.is_empty() {
                None
            } else {
                Some(final_url.clone())
            };
            if let Some(notice) = &effects.auth_notice {
                facts.facts.push(format!(
                    "auth_notice: {} {}",
                    notice.kind.as_str(),
                    redact_url(&notice.url)
                ));
            }
            if effects.settled {
                facts.facts.push("action effects settled".to_owned());
            }
            let origin = origin_of(&final_url);
            let console_errors =
                (!effects.console_errors.is_empty()).then_some(effects.console_errors.clone());
            record_step(
                service,
                run,
                StepRecordInput {
                    tool,
                    origin: if origin.is_empty() {
                        origin_of(&session.url)
                    } else {
                        origin
                    },
                    status: "ok",
                    summary: format!("{tool} action completed"),
                    console_errors,
                    screenshot_blob_sha256: None,
                    host_facts: facts,
                    started,
                },
                outcome,
            )
            .await
        }
        Err(error) => {
            let origin = origin_of(&session.url);
            record_error_step(
                service,
                run,
                ErrorStepInput {
                    tool,
                    origin,
                    attempted_url: action.url.as_deref(),
                    error,
                    started,
                },
                outcome,
            )
            .await
        }
    }
}

async fn lease_state(
    service: &BrowserService,
    session_id: &str,
    owner: &str,
) -> BrowserResult<LeaseState> {
    let Some(lease) = service.leases().get_lease(session_id).await? else {
        return Ok(LeaseState::Lost);
    };
    if lease.status != LeaseStatus::Active || lease.expires_at <= braid_core::now_ms() {
        return Ok(LeaseState::Lost);
    }
    if lease.owner_kind == LeaseOwnerKind::Human {
        return Ok(LeaseState::HumanHeld);
    }
    if lease.owner_kind == LeaseOwnerKind::Agent && lease.owner_id == owner {
        Ok(LeaseState::Owned)
    } else {
        Ok(LeaseState::Lost)
    }
}

async fn execute_navigation(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    space: &BrowserSpace,
    url: &str,
    owner: &str,
    outcome: &mut BatchOutcome,
) -> BrowserResult<()> {
    let started = Instant::now();
    let origin = origin_of(url);
    let sensitive = service.policy_engine().is_sensitive_host(url);
    let evaluation = service.policy_engine().evaluate_url(
        &space.policy,
        url,
        BrowserActionPermission::ExecuteUrl,
    );
    if sensitive
        || matches!(
            evaluation.decision,
            PolicyDecision::Deny | PolicyDecision::Ask
        )
    {
        let (status, summary, waiting) = if sensitive {
            (
                "waiting_human",
                "sensitive host requires human handoff; navigation blocked".to_owned(),
                true,
            )
        } else if evaluation.decision == PolicyDecision::Deny {
            (
                "blocked",
                evaluation
                    .reason
                    .unwrap_or_else(|| "navigation denied by the browser space policy".to_owned()),
                false,
            )
        } else {
            (
                "waiting_human",
                evaluation
                    .reason
                    .unwrap_or_else(|| "url policy requires human approval".to_owned()),
                true,
            )
        };
        record_blocked_origin(run, &origin);
        outcome.waiting_human |= waiting;
        outcome.stopped = true;
        if waiting {
            mark_session_waiting(service, &run.session_id).await?;
        }
        let facts = BrowserHostFacts {
            facts: vec![summary.clone()],
            final_url: None,
            origin: (!origin.is_empty()).then_some(origin.clone()),
            navigation_hops: vec![url.to_owned()],
            blocked_redirect_count: 1,
            uploads_cleared: false,
            masked: false,
            download_path: None,
            screenshot_blob_sha256: None,
        };
        return record_step(
            service,
            run,
            StepRecordInput {
                tool: "navigate",
                origin,
                status,
                summary,
                console_errors: None,
                screenshot_blob_sha256: None,
                host_facts: facts,
                started,
            },
            outcome,
        )
        .await;
    }

    match service
        .navigate_agent(
            &run.session_id,
            &NavigateBrowserRequest {
                url: url.to_owned(),
            },
            owner,
        )
        .await
    {
        Ok(response) => {
            let mut session = response.session;
            if session.status == BrowserSessionStatus::WaitingHuman
                && !service.policy_engine().is_sensitive_host(&session.url)
            {
                session.status = BrowserSessionStatus::Active;
                session.updated_at = braid_core::now_ms();
                if let Ok(saved) = service.storage().upsert_browser_session(&session).await {
                    service
                        .publish_event(ServerEvent::BrowserSessionUpdated {
                            session: saved.clone(),
                        })
                        .await;
                    session = saved;
                }
            }
            let actual_url = if session.url.is_empty() {
                url.to_owned()
            } else {
                session.url.clone()
            };
            let actual_origin = origin_of(&actual_url);
            let masked = service.policy_engine().is_sensitive_host(&actual_url);
            if masked || session.status == BrowserSessionStatus::WaitingHuman {
                outcome.waiting_human = true;
                if masked {
                    mark_session_waiting(service, &run.session_id).await?;
                }
            }
            let uploads_cleared = service
                .storage()
                .list_browser_actions(&run.session_id, 1)
                .await
                .ok()
                .and_then(|actions| {
                    actions
                        .first()
                        .map(|action| action.host_facts.uploads_cleared)
                })
                .unwrap_or(false);
            let facts = BrowserHostFacts {
                facts: vec!["navigated through the host policy gateway".to_owned()],
                final_url: Some(actual_url.clone()),
                origin: (!actual_origin.is_empty()).then_some(actual_origin.clone()),
                navigation_hops: vec![url.to_owned(), actual_url.clone()],
                blocked_redirect_count: 0,
                uploads_cleared,
                masked,
                download_path: None,
                screenshot_blob_sha256: None,
            };
            record_step(
                service,
                run,
                StepRecordInput {
                    tool: "navigate",
                    origin: actual_origin,
                    status: "ok",
                    summary: format!("navigated to {}", redact_url(&actual_url)),
                    console_errors: None,
                    screenshot_blob_sha256: None,
                    host_facts: facts,
                    started,
                },
                outcome,
            )
            .await
        }
        Err(error) => {
            record_error_step(
                service,
                run,
                ErrorStepInput {
                    tool: "navigate",
                    origin,
                    attempted_url: Some(url),
                    error,
                    started,
                },
                outcome,
            )
            .await
        }
    }
}

async fn execute_snapshot(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    owner: &str,
    outcome: &mut BatchOutcome,
) -> BrowserResult<Option<String>> {
    let started = Instant::now();
    let session = service.get_session(&run.session_id).await?;
    match service
        .snapshot_as(
            &run.session_id,
            &SnapshotRequest {
                include_diff: false,
                include_screenshot: false,
                max_nodes: Some(50),
            },
            owner,
        )
        .await
    {
        Ok(snapshot) => {
            let masked = service.policy_engine().is_sensitive_host(&session.url)
                || service.policy_engine().is_sensitive_host(&snapshot.url);
            let origin = origin_of(&snapshot.url);
            let step_origin = if origin.is_empty() {
                origin_of(&session.url)
            } else {
                origin
            };
            let summary = if masked {
                "sensitive page snapshot masked by host".to_owned()
            } else {
                format!("captured {} snapshot nodes", snapshot.node_count)
            };
            let facts = BrowserHostFacts {
                facts: vec![summary.clone()],
                final_url: (!snapshot.url.is_empty()).then_some(snapshot.url.clone()),
                origin: (!step_origin.is_empty()).then_some(step_origin.clone()),
                navigation_hops: Vec::new(),
                blocked_redirect_count: 0,
                uploads_cleared: false,
                masked,
                download_path: None,
                screenshot_blob_sha256: snapshot.screenshot_blob_sha256.clone(),
            };
            let untrusted =
                bounded_summary(&format!("{} {}", snapshot.title, snapshot.text_excerpt));
            if !untrusted.is_empty() {
                run.untrusted_summary = Some(untrusted);
            }
            if masked {
                outcome.waiting_human = true;
                mark_session_waiting(service, &run.session_id).await?;
            }
            record_step(
                service,
                run,
                StepRecordInput {
                    tool: "snapshot",
                    origin: step_origin,
                    status: "ok",
                    summary,
                    console_errors: None,
                    screenshot_blob_sha256: snapshot.screenshot_blob_sha256.clone(),
                    host_facts: facts,
                    started,
                },
                outcome,
            )
            .await?;
            Ok(Some(snapshot.snapshot_id))
        }
        Err(error) => {
            let origin = origin_of(&session.url);
            record_error_step(
                service,
                run,
                ErrorStepInput {
                    tool: "snapshot",
                    origin,
                    attempted_url: None,
                    error,
                    started,
                },
                outcome,
            )
            .await?;
            Ok(None)
        }
    }
}

async fn execute_screenshot(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    owner: &str,
    outcome: &mut BatchOutcome,
) -> BrowserResult<()> {
    let started = Instant::now();
    let session = service.get_session(&run.session_id).await?;
    match service
        .screenshot_as(
            &run.session_id,
            &BrowserScreenshotRequest {
                node_ref: None,
                full_page: false,
            },
            owner,
        )
        .await
    {
        Ok(response) => {
            let masked = service.policy_engine().is_sensitive_host(&session.url);
            let origin = origin_of(&session.url);
            let summary = if masked {
                "captured a masked screenshot for a sensitive page".to_owned()
            } else {
                "captured a viewport screenshot".to_owned()
            };
            let facts = BrowserHostFacts {
                facts: vec![summary.clone()],
                final_url: (!session.url.is_empty()).then_some(session.url.clone()),
                origin: (!origin.is_empty()).then_some(origin.clone()),
                navigation_hops: Vec::new(),
                blocked_redirect_count: 0,
                uploads_cleared: false,
                masked,
                download_path: None,
                screenshot_blob_sha256: Some(response.blob_sha256.clone()),
            };
            if masked {
                outcome.waiting_human = true;
                mark_session_waiting(service, &run.session_id).await?;
            }
            record_step(
                service,
                run,
                StepRecordInput {
                    tool: "screenshot",
                    origin,
                    status: "ok",
                    summary,
                    console_errors: None,
                    screenshot_blob_sha256: Some(response.blob_sha256),
                    host_facts: facts,
                    started,
                },
                outcome,
            )
            .await
        }
        Err(error) => {
            let origin = origin_of(&session.url);
            record_error_step(
                service,
                run,
                ErrorStepInput {
                    tool: "screenshot",
                    origin,
                    attempted_url: None,
                    error,
                    started,
                },
                outcome,
            )
            .await
        }
    }
}

struct ErrorStepInput<'a> {
    tool: &'a str,
    origin: String,
    attempted_url: Option<&'a str>,
    error: BrowserError,
    started: Instant,
}

struct StepRecordInput<'a> {
    tool: &'a str,
    origin: String,
    status: &'a str,
    summary: String,
    console_errors: Option<Vec<String>>,
    screenshot_blob_sha256: Option<String>,
    host_facts: BrowserHostFacts,
    started: Instant,
}

async fn record_error_step(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    input: ErrorStepInput<'_>,
    outcome: &mut BatchOutcome,
) -> BrowserResult<()> {
    let ErrorStepInput {
        tool,
        origin,
        attempted_url,
        error,
        started,
    } = input;
    let (status, waiting, blocked_policy, failure) = match &error {
        BrowserError::PolicyDenied(_) => ("blocked", false, true, None),
        BrowserError::HumanHandoffRequired(_) | BrowserError::ApprovalRequired(_) => {
            ("waiting_human", true, true, None)
        }
        BrowserError::ControlRevoked | BrowserError::LeaseExpired => {
            ("waiting_human", true, false, None)
        }
        other => (
            "failed",
            false,
            false,
            Some(format!("browser subagent {tool} failed: {other}")),
        ),
    };
    let summary = error.to_string();
    if blocked_policy {
        record_blocked_origin(run, &origin);
    }
    outcome.waiting_human |= waiting;
    outcome.stopped = true;
    if waiting {
        mark_session_waiting(service, &run.session_id).await?;
    }
    if let Some(message) = failure {
        outcome.failure = Some(message);
    }
    let facts = BrowserHostFacts {
        facts: vec![summary.clone()],
        final_url: None,
        origin: (!origin.is_empty()).then_some(origin.clone()),
        navigation_hops: attempted_url
            .map(|url| vec![url.to_owned()])
            .unwrap_or_default(),
        blocked_redirect_count: u32::from(blocked_policy),
        uploads_cleared: false,
        masked: false,
        download_path: None,
        screenshot_blob_sha256: None,
    };
    record_step(
        service,
        run,
        StepRecordInput {
            tool,
            origin,
            status,
            summary,
            console_errors: None,
            screenshot_blob_sha256: None,
            host_facts: facts,
            started,
        },
        outcome,
    )
    .await
}

async fn record_step(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
    input: StepRecordInput<'_>,
    outcome: &mut BatchOutcome,
) -> BrowserResult<()> {
    let StepRecordInput {
        tool,
        origin,
        status,
        summary,
        console_errors,
        screenshot_blob_sha256,
        mut host_facts,
        started,
    } = input;
    if let Some(errors) = &console_errors {
        for error in errors {
            let entry = format!("console_error: {error}");
            if !host_facts.facts.contains(&entry) {
                host_facts.facts.push(entry);
            }
        }
    }
    sanitize_host_facts(&mut host_facts);
    let origin = {
        let normalized = origin_of(&origin);
        if normalized.is_empty() {
            redact_url(&origin)
        } else {
            normalized
        }
    };
    let now = braid_core::now_ms();
    let seq = run.step_count.saturating_add(1);
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let step = BrowserSubagentStep {
        step_id: Uuid::now_v7().to_string(),
        run_id: run.run_id.clone(),
        seq,
        tool: tool.to_owned(),
        origin,
        status: status.to_owned(),
        summary: bounded_summary(&summary),
        console_errors: console_errors.clone().filter(|errors| !errors.is_empty()),
        screenshot_blob_sha256,
        host_facts,
        created_at: now,
        duration_ms,
    };
    if let Some(errors) = &step.console_errors {
        service.set_subagent_step_console_errors(&run.session_id, &step.step_id, errors.clone());
    }
    service
        .storage()
        .insert_browser_subagent_step(&step)
        .await?;
    run.step_count = seq;
    run.updated_at = now;
    aggregate_step(run, &step, outcome);
    let saved = service
        .storage()
        .update_browser_subagent_run_progress(run)
        .await?;
    *run = saved;
    service
        .publish_event(ServerEvent::BrowserSubagentStepRecorded {
            run_id: run.run_id.clone(),
            step,
        })
        .await;
    service
        .publish_event(ServerEvent::BrowserSubagentUpdated { run: run.clone() })
        .await;
    Ok(())
}

fn aggregate_step(
    run: &mut BrowserSubagentRun,
    step: &BrowserSubagentStep,
    outcome: &mut BatchOutcome,
) {
    let facts = &step.host_facts;
    if step.status == "ok"
        && let Some(final_url) = facts
            .final_url
            .as_deref()
            .filter(|url| !url.trim().is_empty() && !url.eq_ignore_ascii_case("about:blank"))
    {
        run.final_url = final_url.to_owned();
        push_unique(&mut run.host_facts.visited_origins, origin_of(final_url));
    }
    if facts.masked {
        outcome.masked_seen = true;
    }
    if facts.uploads_cleared {
        run.host_facts.uploads_cleared = run.host_facts.uploads_cleared.saturating_add(1);
    }
    if let Some(hash) = step
        .screenshot_blob_sha256
        .as_deref()
        .or(facts.screenshot_blob_sha256.as_deref())
        .filter(|hash| !hash.is_empty())
    {
        push_unique(&mut run.screenshot_blob_sha256s, hash.to_owned());
    }
    run.host_facts.action_count = run.host_facts.action_count.saturating_add(1);
    if outcome.masked_seen && !outcome.masked_recorded {
        run.host_facts.masked_pages = run.host_facts.masked_pages.saturating_add(1);
        outcome.masked_recorded = true;
    }
    run.host_facts.final_url = run.final_url.clone();
    run.host_facts.screenshot_blob_sha256s = run.screenshot_blob_sha256s.clone();
}

fn record_blocked_origin(run: &mut BrowserSubagentRun, origin: &str) {
    push_unique(&mut run.host_facts.blocked_origins, origin.to_owned());
    run.host_facts.denied_approvals = run.host_facts.denied_approvals.saturating_add(1);
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.iter().any(|existing| existing == &value) {
        list.push(value);
    }
}

async fn mark_session_waiting(service: &BrowserService, session_id: &str) -> BrowserResult<()> {
    if let Some(mut session) = service.storage().get_browser_session(session_id).await?
        && session.status != BrowserSessionStatus::WaitingHuman
    {
        session.status = BrowserSessionStatus::WaitingHuman;
        session.updated_at = braid_core::now_ms();
        let saved = service.storage().upsert_browser_session(&session).await?;
        service
            .publish_event(ServerEvent::BrowserSessionUpdated { session: saved })
            .await;
    }
    Ok(())
}

async fn mark_run_waiting(
    service: &BrowserService,
    run: &mut BrowserSubagentRun,
) -> BrowserResult<()> {
    if let Some(saved) = service
        .storage()
        .set_browser_subagent_run_waiting(&run.run_id, braid_core::now_ms())
        .await?
    {
        *run = saved;
        service
            .publish_event(ServerEvent::BrowserSubagentUpdated { run: run.clone() })
            .await;
    } else {
        *run = load_run(service, &run.run_id).await?;
    }
    Ok(())
}

async fn finalize_run(
    service: &BrowserService,
    run: BrowserSubagentRun,
    waiting_human: bool,
    failure: Option<String>,
) -> BrowserResult<BrowserSubagentRun> {
    let now = braid_core::now_ms();
    let (status, error, finished_at) = if let Some(error) = failure {
        (BrowserSubagentStatus::Failed, Some(error), Some(now))
    } else if waiting_human {
        (BrowserSubagentStatus::WaitingHuman, None, None)
    } else {
        (BrowserSubagentStatus::Idle, None, None)
    };
    if let Some(saved) = service
        .storage()
        .finalize_browser_subagent_run(&run.run_id, status, error.as_deref(), finished_at, now)
        .await?
    {
        service
            .publish_event(ServerEvent::BrowserSubagentUpdated { run: saved.clone() })
            .await;
        return Ok(saved);
    }
    load_run(service, &run.run_id).await
}
