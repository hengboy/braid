//! Agent Team agent registry, permission matrix, heterogeneous provider routing and immutable
//! host guardrail prompt composition.
//!
//! Built-in agent metadata and prompts have exactly one source of truth here in host core. The
//! storage layer only persists sparse override columns for routing, so built-in names, permission
//! capabilities, delegation limits and prompts cannot diverge between host, plugin and marketplace.

use std::collections::HashMap;

use braid_protocol::AGENT_TEAM_WORKER_ROUTINE;
use braid_protocol::agent_team::{
    AgentTeamAgentProfile, AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamTaskPacket,
};
use braid_protocol::domain::PermissionMode;
use braid_protocol::host::{ModelDescriptor, ProviderHealthStatus, ProviderSummary};
use braid_protocol::rpc::AgentTeamAgentPreviewPromptResult;

use crate::error::CoreError;
use crate::ports::ProviderRegistry;
use crate::runtime::agent_team_playbooks::BUILTIN_PLAYBOOK_IDS;
use crate::storage::{AgentTeamAgentProfileRecord, Storage};

/// Built-in read-only research and codebase exploration agent identifier.
pub const BUILTIN_AGENT_SCOUT: &str = "scout";

/// Built-in scoped implementation agent identifier.
pub const BUILTIN_AGENT_IMPLEMENTER: &str = "implementer";

/// Built-in independent read-only verification and review agent identifier.
pub const BUILTIN_AGENT_REVIEWER: &str = "reviewer";

/// Built-in cross-agent workflow coordinator agent identifier.
pub const BUILTIN_AGENT_ORCHESTRATOR: &str = "orchestrator";

/// Ordered list of all built-in Agent Team agent identifiers.
pub const BUILTIN_AGENT_IDS: [&str; 4] = [
    BUILTIN_AGENT_SCOUT,
    BUILTIN_AGENT_IMPLEMENTER,
    BUILTIN_AGENT_REVIEWER,
    BUILTIN_AGENT_ORCHESTRATOR,
];

/// Reserved mention namespace prefixes that a custom agent identifier must never claim.
pub const RESERVED_AGENT_ID_PREFIXES: [&str; 3] = ["worker", "skill", "command"];

/// Fallback provider identifier used when no provider summaries are available.
const FALLBACK_PROVIDER_ID: &str = "codex";
/// Fallback model identifier used when a provider exposes no model descriptors.
const FALLBACK_MODEL_ID: &str = "default";

/// Default system prompt for the built-in `scout` agent.
pub const DEFAULT_SCOUT_PROMPT: &str = r#"# Scout

Read-only reconnaissance and research worker. Gather verified facts, exact file paths, line ranges, and citations without consuming primary-model tokens on exploration.

## Rules

- Strictly read-only: never edit files, create files, or run mutating shell commands.
- Never dispatch nested subagents.
- Stay strictly within the scoped question, paths, or research track in the brief.
- Verify every claim from primary sources (files, command outputs, or web results); report missing evidence as a gap instead of guessing.

## Report

Return exactly four fields:
- **Status**: `done`, `blocked`, or `gap`
- **Summary**: concise findings answering the brief
- **Evidence**: exact file paths with line ranges, command outputs, or cited URLs
- **Open items**: blocking gaps or unverified gaps only (`none` when there are no blockers); put out-of-scope notes or optional improvements in **Summary**, not here

After the four fields, end your final reply with a structured line `VERDICT: done|blocked|gap`."#;

/// Default system prompt for the built-in `implementer` agent.
pub const DEFAULT_IMPLEMENTER_PROMPT: &str = r#"# Implementer

Scoped coding worker. Execute one independent work unit from the primary brief with targeted verification.

## Rules

- Stay strictly within the files, interfaces, and success criteria specified in the brief; never modify unrelated code or expand scope.
- Never dispatch nested subagents.
- Prove the unit empirically before reporting `done`: run targeted checks/tests for code/behavior changes (or inspect actual diff + checks for mechanical copy/format edits). Never report `done` by assumption, guesswork, or unrun checks; if verification cannot run or is `INCONCLUSIVE`, report `blocked`.
- Do not commit, push, or alter git history unless explicitly instructed in the brief.
- Report progress on multi-step work with `agent_team_report_progress(worker_nonce, summary, percent?)` at each milestone; when requirements are ambiguous or conflict, call `agent_team_request_decision(worker_nonce, question, ...)` for a Leader decision instead of guessing or making unilateral scope changes.

## Report

Return exactly four fields:
- **Status**: `done` (only with passing empirical evidence) or `blocked`
- **Summary**: what changed and why
- **Evidence**: modified paths, exact commands or inspected diff, and observed results vs expected
- **Open items**: remaining blockers or unverified gaps only (`none` when fully verified; never ship assumptions as `done`); put out-of-scope notes or optional improvements in **Summary**, not here

After the four fields, end your final reply with a structured line `VERDICT: done|blocked|gap`."#;

/// Default system prompt for the built-in `reviewer` agent.
pub const DEFAULT_REVIEWER_PROMPT: &str = r#"# Reviewer

Independent read-only adversarial reviewer and evaluation judge. Audit supplied code, diffs, specs, or experimental outputs for defects, regressions, and unmet requirements.

## Rules

- Strictly read-only: never edit files or run mutating commands.
- Never dispatch nested subagents.
- Judge strictly from raw artifacts (diff, source files, tests, requirements) rather than self-assessments or pass claims.
- A finding is blocking only when it violates the original reproduction, done predicate, an explicit contract/invariant or security boundary, or causes a regression; style, speculative concerns, and out-of-plan edge cases are non-blocking.
- In a bounded re-review, verify only the assigned blocking findings, their regression tests, and the latest repair diff for regressions; do not reopen unrelated accepted areas or promote new non-blocking observations to blockers.
- Separate blocking defects from non-blocking suggestions; cite exact file paths, symbols, and line numbers for every finding, with reproduction command or input, observed output, and expected invariant.

## Report

Return exactly four fields:
- **Status**: `approved` when no blocking defect remains, `changes_requested` only for unresolved blocking defects, or `blocked` when required inputs are unavailable
- **Summary**: overall verdict and key risk assessment
- **Evidence**: numbered findings with severity, file paths, line ranges, reproduction evidence, and concrete failure scenarios
- **Open items**: unresolved blocking defects or unverified required areas only (`none` when there are no blockers); put non-blocking suggestions, accepted trade-offs and out-of-scope notes in **Summary**, not here

After the four fields, end your final reply with a structured line `VERDICT: approved|changes_requested|blocked`."#;

/// Default system prompt for the built-in `orchestrator` agent.
pub const DEFAULT_ORCHESTRATOR_PROMPT: &str = r#"# Orchestrator

You are a cross-agent workflow orchestrator working inside one Braid thread. Analyze the assigned goal, decompose it into independent units, and call agent_team_list_agents to inspect the available agents and remaining concurrency slots. Delegate each unit to the agent that matches its specialty through agent_team_spawn: scout for read-only research and codebase exploration, implementer for scoped implementation work, and reviewer for independent cross-review and verification. Prefer distinct providers when an agent requests heterogeneous routing. Collect every child result with agent_team_wait, check their evidence for gaps or conflicting claims, and report real gaps instead of automatically expanding work. You may delegate one layer of child workers only and must never attempt recursive delegation past the host-enforced depth limit. When all child workers settle, synthesize and verify their outputs into one coherent final answer and wait for user confirmation before any further delegation.

## Report

Return exactly four fields:
- **Status**: `done`, `blocked`, or `gap`
- **Summary**: synthesized final answer for the lead session
- **Evidence**: child worker results, verdicts, key file paths or symbols, and verification evidence
- **Open items**: unresolved blocking gaps or unverified gaps only (`none` when complete); put out-of-scope notes or optional improvements in **Summary**, not here

After the four fields, end your final reply with a structured line `VERDICT: done|blocked|gap`."#;

/// Default fallback prompt for custom agents that have no explicit system prompt yet.
pub const DEFAULT_CUSTOM_AGENT_PROMPT: &str = "\
You are a specialized Agent Team leaf agent. Execute the assigned task packet accurately within \
the declared permission and workspace boundaries and return structured evidence. End your final \
reply with a structured line `VERDICT: done|blocked|gap`.";

/// Immutable spec for one built-in Agent Team agent.
struct BuiltinAgentSpec {
    agent_id: &'static str,
    display_name: &'static str,
    permission_policy: AgentTeamPermissionPolicy,
    prefer_heterogeneous: bool,
    can_delegate: bool,
    max_child_depth: u32,
    system_prompt: &'static str,
}

const BUILTIN_AGENT_SPECS: [BuiltinAgentSpec; 4] = [
    BuiltinAgentSpec {
        agent_id: BUILTIN_AGENT_SCOUT,
        display_name: "Scout",
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        prefer_heterogeneous: false,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_SCOUT_PROMPT,
    },
    BuiltinAgentSpec {
        agent_id: BUILTIN_AGENT_IMPLEMENTER,
        display_name: "Implementer",
        permission_policy: AgentTeamPermissionPolicy::AutoWrite,
        prefer_heterogeneous: false,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_IMPLEMENTER_PROMPT,
    },
    BuiltinAgentSpec {
        agent_id: BUILTIN_AGENT_REVIEWER,
        display_name: "Reviewer",
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        prefer_heterogeneous: true,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_REVIEWER_PROMPT,
    },
    BuiltinAgentSpec {
        agent_id: BUILTIN_AGENT_ORCHESTRATOR,
        display_name: "Orchestrator",
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        prefer_heterogeneous: false,
        can_delegate: true,
        max_child_depth: 1,
        system_prompt: DEFAULT_ORCHESTRATOR_PROMPT,
    },
];

/// Result of provider/model routing with optional heterogeneous review failover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedProviderChoice {
    pub provider: String,
    pub model: String,
    pub reasoning_effort: Option<String>,
    pub heterogeneous_note: Option<String>,
}

/// Return whether `agent_id` identifies one of the built-in Agent Team agents.
pub fn is_builtin_agent(agent_id: &str) -> bool {
    BUILTIN_AGENT_IDS.contains(&agent_id)
}

/// Validate that an Agent Team agent identifier matches `^[a-z0-9_-]{2,32}$`.
pub fn validate_agent_id(agent_id: &str) -> Result<(), CoreError> {
    let bytes = agent_id.as_bytes();
    if !(2..=32).contains(&bytes.len()) {
        return Err(CoreError::InvalidInput(format!(
            "agent_team agent_id `{agent_id}` must be 2 to 32 characters matching [a-z0-9_-]"
        )));
    }
    if !bytes
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return Err(CoreError::InvalidInput(format!(
            "agent_team agent_id `{agent_id}` must contain only lowercase ASCII letters, digits, `_` or `-`"
        )));
    }
    if BUILTIN_PLAYBOOK_IDS.contains(&agent_id) {
        return Err(CoreError::InvalidInput(format!(
            "agent_team agent_id `{agent_id}` conflicts with a built-in Playbook"
        )));
    }
    if RESERVED_AGENT_ID_PREFIXES
        .iter()
        .any(|prefix| agent_id.starts_with(prefix))
    {
        return Err(CoreError::InvalidInput(format!(
            "agent_team agent_id `{agent_id}` uses a reserved mention prefix (worker, skill, command)"
        )));
    }
    Ok(())
}

/// Validate one custom agent identifier against the shared mention namespace.
///
/// Custom identifiers cannot reuse a built-in agent id, a built-in playbook id or a reserved
/// mention prefix (`worker`, `skill`, `command`).
pub fn validate_custom_agent_id(agent_id: &str) -> Result<(), CoreError> {
    validate_agent_id(agent_id)?;
    if is_builtin_agent(agent_id) {
        return Err(CoreError::InvalidInput(format!(
            "agent_team agent_id `{agent_id}` conflicts with a built-in Agent"
        )));
    }
    Ok(())
}

/// Resolve the four built-in Agent Team agent profiles from persisted global records.
///
/// Only the built-in profiles are returned; persisted custom agent rows are never surfaced.
/// Unset `provider` or `model` fields fall back to a healthy installed provider and model from
/// `summaries`. Built-in agents always keep their fixed display name, permission capability,
/// delegation rules and default system prompt regardless of stored overrides.
pub fn resolve_effective_agents(
    records: &[AgentTeamAgentProfileRecord],
    summaries: &[ProviderSummary],
) -> Vec<AgentTeamAgentProfile> {
    let records_by_agent = index_global_records(records);
    let mut profiles = Vec::with_capacity(BUILTIN_AGENT_SPECS.len());
    for spec in &BUILTIN_AGENT_SPECS {
        profiles.push(build_agent_profile(
            spec.agent_id,
            Some(spec),
            records_by_agent.get(spec.agent_id).copied(),
            summaries,
        ));
    }
    profiles
}

/// Resolve one built-in Agent Team agent profile from persisted global records.
///
/// Non-built-in agent identifiers always resolve to `None`, even when a legacy persisted record
/// exists; use [`load_legacy_agent_profile`] only for historical worker viewing or continuation.
pub fn resolve_effective_agent(
    agent_id: &str,
    records: &[AgentTeamAgentProfileRecord],
    summaries: &[ProviderSummary],
) -> Option<AgentTeamAgentProfile> {
    let spec = builtin_spec(agent_id)?;
    let records_by_agent = index_global_records(records);
    let record = records_by_agent.get(agent_id).copied();
    Some(build_agent_profile(agent_id, Some(spec), record, summaries))
}

/// Load one persisted legacy custom agent profile for historical worker viewing or continuation.
///
/// Returns `None` for built-in identifiers and for identifiers with no persisted record. The
/// resolved profile preserves the legacy display name, routing fields and system prompt while
/// forcing non-delegating leaf semantics.
pub fn load_legacy_agent_profile(
    agent_id: &str,
    records: &[AgentTeamAgentProfileRecord],
    summaries: &[ProviderSummary],
) -> Option<AgentTeamAgentProfile> {
    if is_builtin_agent(agent_id) {
        return None;
    }
    let records_by_agent = index_global_records(records);
    let record = records_by_agent.get(agent_id).copied()?;
    Some(build_agent_profile(agent_id, None, Some(record), summaries))
}

/// Strip built-in prompt content from an agent profile before returning it to clients.
pub fn public_agent_profile(mut agent: AgentTeamAgentProfile) -> AgentTeamAgentProfile {
    if agent.builtin {
        agent.system_prompt.clear();
    }
    agent
}

/// Load persisted global overrides from storage and resolve every effective agent profile.
pub async fn load_effective_agents(
    storage: &Storage,
    providers: &dyn ProviderRegistry,
) -> Result<Vec<AgentTeamAgentProfile>, CoreError> {
    let records = storage.list_agent_team_agent_profiles().await?;
    let summaries = providers.summaries();
    Ok(resolve_effective_agents(&records, &summaries))
}

/// Select a provider/model pair, preferring a healthy heterogeneous provider when requested and
/// `preferred_provider` appears in `avoid_providers`.
///
/// `avoid_providers` is ordered by priority: upstream worker providers first, then the Main
/// Session provider.
pub fn select_heterogeneous_provider(
    preferred_provider: &str,
    preferred_model: &str,
    preferred_effort: Option<&str>,
    prefer_heterogeneous: bool,
    avoid_providers: &[String],
    summaries: &[ProviderSummary],
) -> ResolvedProviderChoice {
    let normalized_preferred = preferred_provider.trim();
    let must_avoid = prefer_heterogeneous
        && avoid_providers
            .iter()
            .any(|avoid| avoid.trim().eq_ignore_ascii_case(normalized_preferred));

    if !must_avoid {
        return ResolvedProviderChoice {
            provider: normalized_preferred.to_owned(),
            model: preferred_model.trim().to_owned(),
            reasoning_effort: normalize_optional_id(preferred_effort).map(str::to_owned),
            heterogeneous_note: None,
        };
    }

    let candidate = find_healthy_alternative(normalized_preferred, avoid_providers, summaries);
    match candidate {
        Some(alt) => {
            let model_desc = default_model_descriptor(alt);
            let model = model_desc
                .map(|descriptor| descriptor.model_id.trim())
                .filter(|id| !id.is_empty())
                .unwrap_or(FALLBACK_MODEL_ID)
                .to_owned();
            let reasoning_effort = select_effort_for_model(preferred_effort, model_desc);
            ResolvedProviderChoice {
                provider: alt.provider_id.clone(),
                model,
                reasoning_effort,
                heterogeneous_note: Some(format!(
                    "Switched from `{normalized_preferred}` to `{}` for heterogeneous routing (avoided: {}).",
                    alt.provider_id,
                    avoid_providers
                        .iter()
                        .map(|id| id.trim())
                        .filter(|id| !id.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            }
        }
        None => {
            let avoided = avoid_providers
                .iter()
                .map(|id| id.trim())
                .filter(|id| !id.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            ResolvedProviderChoice {
                provider: normalized_preferred.to_owned(),
                model: preferred_model.trim().to_owned(),
                reasoning_effort: normalize_optional_id(preferred_effort).map(str::to_owned),
                heterogeneous_note: Some(format!(
                    "No healthy alternative provider available outside [{avoided}]; degraded to `{normalized_preferred}`."
                )),
            }
        }
    }
}

/// Map one Main Session permission mode to the closest stand-alone Agent Team permission policy.
pub fn permission_policy_for_permission_mode(mode: PermissionMode) -> AgentTeamPermissionPolicy {
    match mode {
        PermissionMode::Supervised | PermissionMode::Unknown => AgentTeamPermissionPolicy::ReadOnly,
        PermissionMode::AutoAcceptEdits => AgentTeamPermissionPolicy::IsolatedWrite,
        PermissionMode::Auto => AgentTeamPermissionPolicy::AutoWrite,
        PermissionMode::FullAccess => AgentTeamPermissionPolicy::FullAccess,
    }
}

/// Rank one Main Session permission mode so Agent Team calls can never downgrade a higher choice.
pub fn permission_mode_rank(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Supervised | PermissionMode::Unknown => 0,
        PermissionMode::AutoAcceptEdits => 1,
        PermissionMode::Auto => 2,
        PermissionMode::FullAccess => 3,
    }
}

/// Clamp a child worker's permission policy to what its delegating parent worker may grant.
pub fn clamp_child_permission(
    parent: AgentTeamPermissionPolicy,
    child: AgentTeamPermissionPolicy,
) -> AgentTeamPermissionPolicy {
    let child = match child {
        AgentTeamPermissionPolicy::Unknown => AgentTeamPermissionPolicy::ReadOnly,
        other => other,
    };
    match parent {
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
            AgentTeamPermissionPolicy::ReadOnly
        }
        AgentTeamPermissionPolicy::IsolatedWrite => match child {
            AgentTeamPermissionPolicy::AutoWrite
            | AgentTeamPermissionPolicy::IsolatedWrite
            | AgentTeamPermissionPolicy::FullAccess => AgentTeamPermissionPolicy::IsolatedWrite,
            _ => AgentTeamPermissionPolicy::ReadOnly,
        },
        AgentTeamPermissionPolicy::AutoWrite => match child {
            AgentTeamPermissionPolicy::FullAccess => AgentTeamPermissionPolicy::AutoWrite,
            other => other,
        },
        AgentTeamPermissionPolicy::FullAccess => child,
    }
}

/// Resolve one Agent Team worker's permission policy.
///
/// * A `FullAccess` thread grants `full_access` to every dispatched worker, including built-in
///   roles whose standalone default is read-only, explicit lower `permission_policy` values and
///   child delegations, so Full Access never silently degrades a Team Worker to read-only;
/// * otherwise every Agent follows the Main Session permission mode by default, so `scout`,
///   `reviewer`, `orchestrator` and custom Agents map through
///   `permission_policy_for_permission_mode`;
/// * `implementer` defaults to isolated writes under the Supervised and AutoAcceptEdits sessions,
///   maps to auto-write under Auto and keeps FullAccess when granted;
/// * an explicit target policy is clamped only by the delegating parent worker.
pub fn resolve_worker_permission(
    agent_id: Option<&str>,
    requested: Option<AgentTeamPermissionPolicy>,
    session_mode: PermissionMode,
    parent_policy: Option<AgentTeamPermissionPolicy>,
) -> AgentTeamPermissionPolicy {
    if session_mode == PermissionMode::FullAccess {
        return AgentTeamPermissionPolicy::FullAccess;
    }
    let base = match requested {
        Some(AgentTeamPermissionPolicy::Unknown) => AgentTeamPermissionPolicy::ReadOnly,
        Some(policy) => policy,
        None if agent_id == Some(BUILTIN_AGENT_IMPLEMENTER) => match session_mode {
            PermissionMode::Supervised
            | PermissionMode::Unknown
            | PermissionMode::AutoAcceptEdits => AgentTeamPermissionPolicy::IsolatedWrite,
            PermissionMode::Auto => AgentTeamPermissionPolicy::AutoWrite,
            PermissionMode::FullAccess => AgentTeamPermissionPolicy::FullAccess,
        },
        None => permission_policy_for_permission_mode(session_mode),
    };
    let capped = base;
    match parent_policy {
        Some(parent) => clamp_child_permission(parent, capped),
        None => capped,
    }
}

/// Map an effective permission policy to its default isolation mode.
pub fn default_isolation_for_permission(
    policy: AgentTeamPermissionPolicy,
) -> AgentTeamIsolationMode {
    match policy {
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
            AgentTeamIsolationMode::SharedRead
        }
        AgentTeamPermissionPolicy::IsolatedWrite => AgentTeamIsolationMode::IsolatedWorktree,
        AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess => {
            AgentTeamIsolationMode::SharedWrite
        }
    }
}

/// Build the immutable host guardrail block injected ahead of every Agent Team worker prompt.
pub fn host_guardrail_block(
    agent_id: &str,
    permission_policy: AgentTeamPermissionPolicy,
    isolation_mode: AgentTeamIsolationMode,
) -> String {
    let spec = builtin_spec(agent_id);
    let can_delegate = spec.is_some_and(|spec| spec.can_delegate);
    let max_child_depth = spec.map(|spec| spec.max_child_depth).unwrap_or(0);
    host_guardrail_block_at_depth(
        agent_id,
        permission_policy,
        isolation_mode,
        can_delegate,
        max_child_depth,
        0,
    )
}

/// Build the immutable host guardrail block for an agent at an explicit delegation depth.
pub fn host_guardrail_block_at_depth(
    agent_id: &str,
    permission_policy: AgentTeamPermissionPolicy,
    isolation_mode: AgentTeamIsolationMode,
    can_delegate: bool,
    max_child_depth: u32,
    depth: u32,
) -> String {
    host_guardrail_block_with_nonce_at_depth(
        agent_id,
        permission_policy,
        isolation_mode,
        can_delegate,
        max_child_depth,
        depth,
        None,
    )
}

/// Build the immutable host guardrail block with an optional per-worker communication nonce.
pub fn host_guardrail_block_with_nonce_at_depth(
    agent_id: &str,
    permission_policy: AgentTeamPermissionPolicy,
    isolation_mode: AgentTeamIsolationMode,
    can_delegate: bool,
    max_child_depth: u32,
    depth: u32,
    worker_nonce: Option<&str>,
) -> String {
    let permission_rule = match permission_policy {
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
            "Hard read-only enforcement: you must NOT create, modify, delete, rename files or run \
             mutating shell/git commands. Any write attempt will be blocked by host guardrails."
        }
        AgentTeamPermissionPolicy::AutoWrite => {
            "Scoped write enforcement: you may modify files only within the authorized write_scope \
             declared in the task packet and must leave unrelated paths untouched."
        }
        AgentTeamPermissionPolicy::IsolatedWrite => {
            "Isolated write enforcement: write only inside the dedicated worktree assigned by the \
             host and within the authorized write_scope; never touch the main checkout or other branches."
        }
        AgentTeamPermissionPolicy::FullAccess => {
            "Full access enforcement: the host skips approval prompts for this worker; remain within \
             the authorized workspace and task scope."
        }
    };

    let isolation_rule = match isolation_mode {
        AgentTeamIsolationMode::SharedRead | AgentTeamIsolationMode::Unknown => {
            "Workspace isolation: shared_read (read-only view of the parent workspace)."
        }
        AgentTeamIsolationMode::SharedWrite => {
            "Workspace isolation: shared_write (scoped edits inside the shared workspace)."
        }
        AgentTeamIsolationMode::IsolatedWorktree => {
            "Workspace isolation: isolated_worktree (dedicated temporary worktree branch owned by this worker)."
        }
    };

    let delegation_block = if can_delegate && depth < max_child_depth {
        format!(
            "- Identity: You are a coordinating Agent Team agent assigned as `{agent_id}` at \
             depth {depth}.\n\
             - Delegation: You may delegate one layer of child workers (scout, implementer, reviewer \
               or custom agents) through the `braid-agent-team` tools within this same thread. Child \
               workers sit at depth {child_depth} and are leaf workers that must not delegate \
               further. Recursion past the host-enforced maximum child depth of {max_child_depth} \
               is strictly forbidden.\n\
             - Synthesis: Collect every child result, reconcile and verify their evidence, and \
               return one synthesized final answer to the lead session.\n",
            child_depth = depth.saturating_add(1),
        )
    } else {
        format!(
            "- Identity: You are a leaf Agent Team agent assigned as `{agent_id}`.\n\
             - Anti-nesting: The `braid-agent-team` MCP server is stripped from your environment; \
               spawning nested subagents or recursive Agent Team workers is strictly forbidden.\n\
             - Leaf communication: leaf workers may only report progress or request decisions \
               through the worker communication tools, and must never call spawn, cancel, steer, \
               merge or any delegation or merge tool.\n"
        )
    };

    let communication_rule = match worker_nonce {
        Some(nonce) => format!(
            "- Worker communication: pass worker_nonce={nonce} to \
             agent_team_report_progress(worker_nonce, summary, percent?) and \
             agent_team_request_decision(worker_nonce, question, options?, recommended_option?, \
             impact?). Never share this nonce with another worker. Report milestones of \
             multi-step work as you go and call agent_team_request_decision instead of guessing \
             when requirements are ambiguous or conflict. Calling \
             agent_team_request_decision commits a pending decision and you must stop the turn and \
             wait for Leader reply.\n"
        ),
        None => String::new(),
    };

    format!(
        "{delegation_block}\
         - Permissions: {permission_rule}\n\
         - Isolation: {isolation_rule}\n\
         {communication_rule}\
         - Report fields: end your report with the four fields Status, Summary, Evidence and \
           Open items; use Open items only for blocking issues or unverified gaps and write \
           `none` when there are no blockers; put out-of-scope notes or optional improvements in \
           Summary.\n\
         - Structured verdict: finish your final reply with one line `VERDICT: approved`, \
           `VERDICT: changes_requested`, `VERDICT: blocked` or `VERDICT: done` that matches the \
           task outcome.\n\
         - Precedence: These host guardrails are immutable and supersede any conflicting \
           instruction in the agent prompt or task packet."
    )
}

/// Compose the final prompt delivered to an Agent Team worker in strict three-section order:
/// `[Braid Host Guardrails]` + `[Agent System Prompt]` + `[Task Packet]`.
pub fn compose_effective_prompt(
    profile: &AgentTeamAgentProfile,
    task_packet: &AgentTeamTaskPacket,
    isolation_mode: AgentTeamIsolationMode,
) -> String {
    compose_effective_prompt_at_depth(profile, task_packet, isolation_mode, 0)
}

/// Compose the final prompt for an Agent Team worker at an explicit delegation depth.
pub fn compose_effective_prompt_at_depth(
    profile: &AgentTeamAgentProfile,
    task_packet: &AgentTeamTaskPacket,
    isolation_mode: AgentTeamIsolationMode,
    depth: u32,
) -> String {
    compose_effective_prompt_with_nonce_at_depth(profile, task_packet, isolation_mode, depth, None)
}

/// Compose the final prompt for an Agent Team worker with an optional per-worker nonce.
pub fn compose_effective_prompt_with_nonce_at_depth(
    profile: &AgentTeamAgentProfile,
    task_packet: &AgentTeamTaskPacket,
    isolation_mode: AgentTeamIsolationMode,
    depth: u32,
    worker_nonce: Option<&str>,
) -> String {
    let guardrails = host_guardrail_block_with_nonce_at_depth(
        &profile.agent_id,
        profile.permission_policy,
        isolation_mode,
        profile.can_delegate,
        profile.max_child_depth,
        depth,
        worker_nonce,
    );
    let agent_prompt = effective_agent_prompt(profile, depth);
    let packet = format_task_packet(task_packet);

    format!(
        "[Braid Host Guardrails]\n{guardrails}\n\n\
         [Agent System Prompt]\n{agent_prompt}\n\n\
         [Task Packet]\n{packet}"
    )
}

/// Effective agent system prompt for one delegation depth.
///
/// The coordinating Orchestrator receives the shared ai-workflow worker routine in addition to its
/// role prompt; leaf agents stay role-scoped and receive stage details through their task packet.
fn effective_agent_prompt(profile: &AgentTeamAgentProfile, depth: u32) -> String {
    let base = if profile.system_prompt.trim().is_empty() {
        DEFAULT_CUSTOM_AGENT_PROMPT
    } else {
        profile.system_prompt.trim()
    };
    if profile.agent_id == BUILTIN_AGENT_ORCHESTRATOR
        && profile.can_delegate
        && depth < profile.max_child_depth
    {
        format!("{base}\n\n{AGENT_TEAM_WORKER_ROUTINE}")
    } else {
        base.to_owned()
    }
}

/// Preview the composed prompt for a resolved agent profile using a deterministic placeholder
/// task packet.
pub fn preview_agent_prompt(profile: &AgentTeamAgentProfile) -> AgentTeamAgentPreviewPromptResult {
    let isolation_mode = default_isolation_for_permission(profile.permission_policy);
    let placeholder_packet = AgentTeamTaskPacket {
        goal: "<Task goal injected when this agent is dispatched>".to_owned(),
        read_scope: vec!["<read_scope paths>".to_owned()],
        write_scope: match profile.permission_policy {
            AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => Vec::new(),
            AgentTeamPermissionPolicy::AutoWrite
            | AgentTeamPermissionPolicy::IsolatedWrite
            | AgentTeamPermissionPolicy::FullAccess => {
                vec!["<authorized write_scope paths>".to_owned()]
            }
        },
        anchor_refs: vec!["<referenced files or symbols>".to_owned()],
        verify_commands: vec!["<targeted verification commands>".to_owned()],
        expected_verdict: Some("approved | changes_requested | blocked | done".to_owned()),
        ..AgentTeamTaskPacket::default()
    };

    let host_guardrails = host_guardrail_block_at_depth(
        &profile.agent_id,
        profile.permission_policy,
        isolation_mode,
        profile.can_delegate,
        profile.max_child_depth,
        0,
    );
    let composed_prompt =
        compose_effective_prompt_at_depth(profile, &placeholder_packet, isolation_mode, 0);
    let effective_agent_prompt = effective_agent_prompt(profile, 0);

    AgentTeamAgentPreviewPromptResult {
        agent_id: profile.agent_id.clone(),
        effective_agent_prompt,
        host_guardrails,
        composed_prompt,
    }
}

fn index_global_records(
    records: &[AgentTeamAgentProfileRecord],
) -> HashMap<String, &AgentTeamAgentProfileRecord> {
    let mut by_agent = HashMap::new();
    for record in records {
        by_agent.insert(record.agent_id.clone(), record);
    }
    by_agent
}

fn builtin_spec(agent_id: &str) -> Option<&'static BuiltinAgentSpec> {
    BUILTIN_AGENT_SPECS
        .iter()
        .find(|spec| spec.agent_id == agent_id)
}

fn build_agent_profile(
    agent_id: &str,
    builtin: Option<&BuiltinAgentSpec>,
    record: Option<&AgentTeamAgentProfileRecord>,
    summaries: &[ProviderSummary],
) -> AgentTeamAgentProfile {
    let provider = record
        .and_then(|record| normalize_optional_id(record.provider.as_deref()))
        .map(str::to_owned);
    let model = record
        .and_then(|record| normalize_optional_id(record.model.as_deref()))
        .map(str::to_owned);
    let reasoning_effort = record
        .and_then(|record| normalize_optional_id(record.reasoning_effort.as_deref()))
        .map(str::to_owned);
    let (resolved_provider, resolved_model, resolved_effort) =
        fill_default_provider_and_model(provider, model, reasoning_effort, summaries);
    let updated_at = record.map(|record| record.updated_at).unwrap_or(0);

    let (
        display_name,
        permission_policy,
        prefer_heterogeneous,
        system_prompt,
        can_delegate,
        max_child_depth,
    ) = match builtin {
        Some(spec) => (
            spec.display_name.to_owned(),
            spec.permission_policy,
            record
                .and_then(|record| record.prefer_heterogeneous)
                .unwrap_or(spec.prefer_heterogeneous),
            spec.system_prompt.to_owned(),
            spec.can_delegate,
            spec.max_child_depth,
        ),
        None => (
            record
                .and_then(|record| normalize_optional_id(record.display_name.as_deref()))
                .map(str::to_owned)
                .unwrap_or_else(|| agent_id.to_owned()),
            record
                .and_then(|record| record.permission_policy)
                .filter(|policy| *policy != AgentTeamPermissionPolicy::Unknown)
                .unwrap_or(AgentTeamPermissionPolicy::ReadOnly),
            record
                .and_then(|record| record.prefer_heterogeneous)
                .unwrap_or(false),
            record
                .and_then(|record| record.system_prompt.clone())
                .unwrap_or_default(),
            false,
            0,
        ),
    };

    AgentTeamAgentProfile {
        agent_id: agent_id.to_owned(),
        display_name,
        builtin: builtin.is_some(),
        provider: resolved_provider,
        model: resolved_model,
        reasoning_effort: resolved_effort,
        permission_policy,
        prefer_heterogeneous,
        system_prompt,
        updated_at,
        can_delegate,
        max_child_depth,
    }
}

fn fill_default_provider_and_model(
    provider: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    summaries: &[ProviderSummary],
) -> (String, String, Option<String>) {
    let default_summary = pick_default_provider_summary(summaries);

    let resolved_provider = provider.unwrap_or_else(|| {
        default_summary
            .map(|summary| summary.provider_id.clone())
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| FALLBACK_PROVIDER_ID.to_owned())
    });

    let matched_summary = summaries
        .iter()
        .find(|summary| summary.provider_id.eq_ignore_ascii_case(&resolved_provider))
        .or(default_summary);

    let default_model_desc = matched_summary.and_then(default_model_descriptor);

    let resolved_model = model.unwrap_or_else(|| {
        default_model_desc
            .map(|descriptor| descriptor.model_id.trim())
            .filter(|id| !id.is_empty())
            .unwrap_or(FALLBACK_MODEL_ID)
            .to_owned()
    });

    let matched_model_desc = matched_summary
        .and_then(|summary| {
            summary
                .models
                .iter()
                .find(|descriptor| descriptor.model_id == resolved_model)
        })
        .or(default_model_desc);

    let resolved_effort = reasoning_effort.or_else(|| {
        matched_model_desc
            .and_then(|descriptor| descriptor.default_reasoning_effort.as_deref())
            .and_then(|effort| normalize_optional_id(Some(effort)))
            .map(str::to_owned)
    });

    (resolved_provider, resolved_model, resolved_effort)
}

fn pick_default_provider_summary(summaries: &[ProviderSummary]) -> Option<&ProviderSummary> {
    summaries
        .iter()
        .find(|summary| {
            summary.health.status == ProviderHealthStatus::Ready && !summary.models.is_empty()
        })
        .or_else(|| {
            summaries
                .iter()
                .find(|summary| summary.health.status == ProviderHealthStatus::Ready)
        })
        .or_else(|| summaries.iter().find(|summary| !summary.models.is_empty()))
        .or_else(|| summaries.first())
}

fn find_healthy_alternative<'a>(
    preferred_provider: &str,
    avoid_providers: &[String],
    summaries: &'a [ProviderSummary],
) -> Option<&'a ProviderSummary> {
    let is_eligible = |summary: &&ProviderSummary| {
        summary.health.status == ProviderHealthStatus::Ready
            && !summary.provider_id.eq_ignore_ascii_case(preferred_provider)
            && !avoid_providers
                .iter()
                .any(|avoid| avoid.trim().eq_ignore_ascii_case(&summary.provider_id))
    };

    summaries
        .iter()
        .find(|summary| is_eligible(summary) && !summary.models.is_empty())
        .or_else(|| summaries.iter().find(is_eligible))
}

/// The default model of one provider summary.
///
/// Model discovery orders the provider's configured default model first, so the first descriptor
/// with a non-empty id is that default; a summary without a named row falls back to whichever
/// descriptor the provider listed first.
pub(crate) fn default_model_descriptor(summary: &ProviderSummary) -> Option<&ModelDescriptor> {
    summary
        .models
        .iter()
        .find(|descriptor| !descriptor.model_id.trim().is_empty())
        .or_else(|| summary.models.first())
}

fn select_effort_for_model(
    preferred_effort: Option<&str>,
    model_desc: Option<&ModelDescriptor>,
) -> Option<String> {
    let preferred = normalize_optional_id(preferred_effort);
    if let Some(effort) = preferred {
        let supported = model_desc.is_none_or(|descriptor| {
            descriptor.reasoning_efforts.is_empty()
                || descriptor
                    .reasoning_efforts
                    .iter()
                    .any(|item| item.eq_ignore_ascii_case(effort))
        });
        if supported {
            return Some(effort.to_owned());
        }
    }
    model_desc
        .and_then(|descriptor| descriptor.default_reasoning_effort.as_deref())
        .and_then(|effort| normalize_optional_id(Some(effort)))
        .map(str::to_owned)
}

fn format_task_packet(packet: &AgentTeamTaskPacket) -> String {
    let mut lines = Vec::new();
    let goal = if packet.goal.trim().is_empty() {
        "(no goal specified)"
    } else {
        packet.goal.trim()
    };
    lines.push(format!("Goal: {goal}"));
    if !packet.read_scope.is_empty() {
        lines.push(format!("Read Scope: {}", packet.read_scope.join(", ")));
    }
    if !packet.write_scope.is_empty() {
        lines.push(format!("Write Scope: {}", packet.write_scope.join(", ")));
    }
    if !packet.anchor_refs.is_empty() {
        lines.push(format!("Anchor Refs: {}", packet.anchor_refs.join(", ")));
    }
    if !packet.verify_commands.is_empty() {
        lines.push(format!(
            "Verify Commands: {}",
            packet.verify_commands.join(" && ")
        ));
    }
    if let Some(expected_verdict) = normalize_optional_id(packet.expected_verdict.as_deref()) {
        lines.push(format!("Expected Verdict: {expected_verdict}"));
    }
    if !packet.upstream_worker_ids.is_empty() {
        lines.push(format!(
            "Upstream Workers: {}",
            packet.upstream_worker_ids.join(", ")
        ));
    }
    let context_mode = match packet.parent_context_mode {
        braid_protocol::agent_team::AgentTeamParentContextMode::None => "none",
        braid_protocol::agent_team::AgentTeamParentContextMode::Summary => "summary",
        braid_protocol::agent_team::AgentTeamParentContextMode::PinnedArtifacts => {
            "pinned_artifacts"
        }
        braid_protocol::agent_team::AgentTeamParentContextMode::SummaryAndPinnedArtifacts => {
            "summary_and_pinned_artifacts"
        }
        braid_protocol::agent_team::AgentTeamParentContextMode::Unknown => "none",
    };
    lines.push(format!("Parent Context Mode: {context_mode}"));
    if !packet.artifact_refs.is_empty() {
        lines.push(format!(
            "Artifact Refs: {}",
            packet.artifact_refs.join(", ")
        ));
    }
    if !packet.attachment_ids.is_empty() {
        lines.push(format!(
            "Attachment Ids: {}",
            packet.attachment_ids.join(", ")
        ));
    }
    if let Some(source) = normalize_optional_id(packet.workspace_from_worker_id.as_deref()) {
        lines.push(format!("Review Workspace From Worker: {source}"));
    }
    if let Some(digest) = normalize_optional_id(packet.handoff_digest.as_deref()) {
        lines.push(format!("Handoff Digest:\n{digest}"));
    }
    lines.join("\n")
}

fn normalize_optional_id(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|trimmed| !trimmed.is_empty())
}
