//! Built-in Agent Team playbook definitions and state-machine helpers.

use braid_protocol::agent_team::{
    AgentTeamPlaybookDefinition, AgentTeamPlaybookGateKind, AgentTeamPlaybookRun,
    AgentTeamPlaybookRunStatus, AgentTeamPlaybookStageDefinition, AgentTeamPlaybookStageState,
    AgentTeamPlaybookStageStatus,
};

/// Built-in feature delivery flow playbook identifier.
pub const BUILTIN_PLAYBOOK_FEATURE_FLOW: &str = "feature-flow";
/// Built-in review gate playbook identifier.
pub const BUILTIN_PLAYBOOK_REVIEW_GATE: &str = "review-gate";
/// Built-in parallel implementation playbook identifier.
pub const BUILTIN_PLAYBOOK_PARALLEL_IMPLEMENT: &str = "parallel-implement";
/// Built-in end-to-end orchestrated delivery workflow playbook identifier.
pub const BUILTIN_PLAYBOOK_ORCHESTRATOR_DELIVERY: &str = "orchestrator-delivery";

/// Ordered list of all built-in Agent Team playbook identifiers.
pub const BUILTIN_PLAYBOOK_IDS: [&str; 4] = [
    BUILTIN_PLAYBOOK_FEATURE_FLOW,
    BUILTIN_PLAYBOOK_REVIEW_GATE,
    BUILTIN_PLAYBOOK_PARALLEL_IMPLEMENT,
    BUILTIN_PLAYBOOK_ORCHESTRATOR_DELIVERY,
];

/// Return whether `playbook_id` identifies one of the built-in playbooks.
pub fn is_builtin_playbook(playbook_id: &str) -> bool {
    BUILTIN_PLAYBOOK_IDS.contains(&playbook_id)
}

/// Return whether `playbook_id` identifies the orchestrator-delivery workflow.
pub fn is_orchestrator_delivery(playbook_id: &str) -> bool {
    playbook_id == BUILTIN_PLAYBOOK_ORCHESTRATOR_DELIVERY
}

fn stage(
    stage_id: &str,
    title: &str,
    description: &str,
    gate: AgentTeamPlaybookGateKind,
    agent_id: Option<&str>,
    expected_verdict: Option<&str>,
) -> AgentTeamPlaybookStageDefinition {
    AgentTeamPlaybookStageDefinition {
        stage_id: stage_id.to_owned(),
        title: title.to_owned(),
        description: Some(description.to_owned()),
        gate,
        agent_id: agent_id.map(str::to_owned),
        expected_verdict: expected_verdict.map(str::to_owned),
    }
}

/// Every built-in playbook definition served by the host.
pub fn builtin_playbook_definitions() -> Vec<AgentTeamPlaybookDefinition> {
    vec![
        AgentTeamPlaybookDefinition {
            playbook_id: BUILTIN_PLAYBOOK_FEATURE_FLOW.to_owned(),
            display_name: "Feature Flow".to_owned(),
            description: "Scout, confirm the plan, implement, review and merge.".to_owned(),
            builtin: true,
            stages: vec![
                stage(
                    "scout",
                    "Scout",
                    "Worker Trace stage: read the plan, entry points, call chains, tests and any spec within the task read scope; return verified facts and gaps without editing.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("scout"),
                    None,
                ),
                stage(
                    "plan",
                    "Confirm Plan",
                    "Plan confirmation gate: require a falsifiable done predicate, non-goals, write scope and verification plan before implementation.",
                    AgentTeamPlaybookGateKind::HumanConfirm,
                    None,
                    None,
                ),
                stage(
                    "implement",
                    "Implement",
                    "Worker Feature/Delegate stage: shape interfaces first, edit only authorized write_scope paths, fix root causes, prove changed surfaces empirically and return the four-field report.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("implementer"),
                    None,
                ),
                stage(
                    "review",
                    "Review",
                    "Worker Review stage: run declared checks, verify spec conformance and adversarial edge cases, and report blocking defects separately from non-blocking open items.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("reviewer"),
                    Some("approved"),
                ),
                stage(
                    "merge",
                    "Merge",
                    "Worker Finish gate: confirm verification evidence is passing, prepare the scoped commit or merge and wait for explicit human confirmation.",
                    AgentTeamPlaybookGateKind::HumanMerge,
                    None,
                    None,
                ),
            ],
        },
        AgentTeamPlaybookDefinition {
            playbook_id: BUILTIN_PLAYBOOK_REVIEW_GATE.to_owned(),
            display_name: "Review Gate".to_owned(),
            description: "Independent read-only review followed by a human merge gate.".to_owned(),
            builtin: true,
            stages: vec![
                stage(
                    "review",
                    "Review",
                    "Worker Review stage: run declared checks, spec conformance and adversarial review over the supplied changes; enforce bounded blocking-only re-review.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("reviewer"),
                    Some("approved"),
                ),
                stage(
                    "merge",
                    "Merge",
                    "Worker Finish gate: confirm blocking findings are resolved and wait for explicit human confirmation before merge.",
                    AgentTeamPlaybookGateKind::HumanMerge,
                    None,
                    None,
                ),
            ],
        },
        AgentTeamPlaybookDefinition {
            playbook_id: BUILTIN_PLAYBOOK_PARALLEL_IMPLEMENT.to_owned(),
            display_name: "Parallel Implement".to_owned(),
            description: "Scout, implement and review one change with a human merge gate."
                .to_owned(),
            builtin: true,
            stages: vec![
                stage(
                    "scout",
                    "Scout",
                    "Worker Trace stage: read the plan, entry points, call chains, tests and any spec within the task read scope; return verified facts and gaps without editing.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("scout"),
                    Some("done"),
                ),
                stage(
                    "implement",
                    "Implement",
                    "Worker Feature/Delegate stage: implement one disjoint write_scope unit per fresh implementer with interface shape, scope freeze and empirical verification.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("implementer"),
                    Some("done"),
                ),
                stage(
                    "review",
                    "Review",
                    "Worker Review stage: run declared checks, verify spec conformance and adversarial edge cases, and report blocking defects separately from non-blocking open items.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("reviewer"),
                    Some("approved"),
                ),
                stage(
                    "merge",
                    "Merge",
                    "Worker Finish gate: confirm verification evidence is passing, prepare the scoped commit or merge and wait for explicit human confirmation.",
                    AgentTeamPlaybookGateKind::HumanMerge,
                    None,
                    None,
                ),
            ],
        },
        AgentTeamPlaybookDefinition {
            playbook_id: BUILTIN_PLAYBOOK_ORCHESTRATOR_DELIVERY.to_owned(),
            display_name: "Orchestrator Delivery".to_owned(),
            description: "Research, confirm plan, implement in isolated worktrees, independent review with automatic rework, then automatic merge and delivery."
                .to_owned(),
            builtin: true,
            stages: vec![
                stage(
                    "research",
                    "Research",
                    "Worker Trace stage: dispatch parallel 1..N read-only scout directions over the plan, entry points, call chains and tests; return verified evidence anchors, risks and gaps without editing.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("scout"),
                    Some("done"),
                ),
                stage(
                    "plan_confirm",
                    "Plan & Confirm",
                    "Leader produces a structured Plan Artifact via agent_team_workflow_submit_plan binding plan_artifact_id and waits at the HumanConfirm gate.",
                    AgentTeamPlaybookGateKind::HumanConfirm,
                    None,
                    None,
                ),
                stage(
                    "implement",
                    "Implement",
                    "Worker Feature/Delegate stage: dispatch parallel 1..N implementer directions, each in an isolated worktree with a frozen write_scope, host verify_commands and a structured done verdict. Implementers call `agent_team_report_progress(worker_nonce, summary, percent?)` to report milestones and `agent_team_request_decision(worker_nonce, question, ...)` for business ambiguity or conflicting requirements instead of guessing.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("implementer"),
                    Some("done"),
                ),
                stage(
                    "review",
                    "Review",
                    "Worker Review stage: dispatch parallel 1..N heterogeneous reviewers mounting implementer worktrees read-only, gate strictly on host-verified verdicts and automatically send changes_requested rework to the original implementer.",
                    AgentTeamPlaybookGateKind::Automatic,
                    Some("reviewer"),
                    Some("approved"),
                ),
                stage(
                    "deliver",
                    "Deliver",
                    "Automatic sequential merge_worktree of completed isolated worktrees, conflict auto-rework, global verification and a final delivery report.",
                    AgentTeamPlaybookGateKind::Automatic,
                    None,
                    None,
                ),
            ],
        },
    ]
}

/// Resolve one playbook definition by identifier.
pub fn find_playbook(playbook_id: &str) -> Option<AgentTeamPlaybookDefinition> {
    builtin_playbook_definitions()
        .into_iter()
        .find(|playbook| playbook.playbook_id == playbook_id)
}

/// Build the initial persisted state of one playbook run at stage `0`.
pub fn initial_playbook_run(
    playbook_run_id: String,
    thread_id: String,
    definition: &AgentTeamPlaybookDefinition,
    review_rounds_limit: u32,
    now: i64,
) -> AgentTeamPlaybookRun {
    let mut stages: Vec<AgentTeamPlaybookStageState> = definition
        .stages
        .iter()
        .map(|stage| AgentTeamPlaybookStageState {
            stage_id: stage.stage_id.clone(),
            status: AgentTeamPlaybookStageStatus::Pending,
            worker_id: None,
            worker_ids: Vec::new(),
            plan_artifact_id: None,
            plan_directions: Vec::new(),
            plan_scope_conflicts: Vec::new(),
            rework_count: 0,
            started_at: None,
            completed_at: None,
        })
        .collect();
    if let Some(first) = stages.first_mut() {
        first.status = AgentTeamPlaybookStageStatus::Active;
        first.started_at = Some(now);
    }
    let empty_stages = stages.is_empty();
    AgentTeamPlaybookRun {
        playbook_run_id,
        thread_id,
        playbook_id: definition.playbook_id.clone(),
        status: if empty_stages {
            AgentTeamPlaybookRunStatus::Completed
        } else {
            AgentTeamPlaybookRunStatus::Running
        },
        current_stage_index: 0,
        stages,
        review_round: 0,
        review_rounds_limit,
        started_at: now,
        updated_at: now,
        completed_at: empty_stages.then_some(now),
    }
}

/// Whether a playbook run is still active.
pub fn is_active_playbook_run(status: AgentTeamPlaybookRunStatus) -> bool {
    matches!(
        status,
        AgentTeamPlaybookRunStatus::Running
            | AgentTeamPlaybookRunStatus::WaitingGate
            | AgentTeamPlaybookRunStatus::Paused
    )
}

/// Whether one stage requires a human gate before the run may advance past it.
pub fn stage_waits_for_human(gate: AgentTeamPlaybookGateKind) -> bool {
    matches!(
        gate,
        AgentTeamPlaybookGateKind::HumanConfirm | AgentTeamPlaybookGateKind::HumanMerge
    )
}

/// Whether a stage consumes one review round of the playbook budget.
pub fn stage_consumes_review_round(stage: &AgentTeamPlaybookStageDefinition) -> bool {
    stage.agent_id.as_deref() == Some("reviewer")
        || stage.expected_verdict.as_deref() == Some("approved")
}
