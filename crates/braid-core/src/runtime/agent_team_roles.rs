//! Agent Team role registry, four-layer profile resolution, heterogeneous provider routing and
//! immutable host guardrail prompt composition.

use std::collections::{BTreeSet, HashMap};

use braid_protocol::agent_team::{
    AgentTeamIsolationMode, AgentTeamPermissionPolicy, AgentTeamRoleProfile,
    AgentTeamRoleScopeKind, AgentTeamTaskPacket,
};
use braid_protocol::host::{ModelDescriptor, ProviderHealthStatus, ProviderSummary};
use braid_protocol::rpc::AgentTeamRolePreviewPromptResult;

use crate::error::CoreError;
use crate::ports::ProviderRegistry;
use crate::storage::{AgentTeamRoleProfileRecord, Storage};

/// Built-in read-only research and codebase exploration role identifier.
pub const BUILTIN_ROLE_SCOUT: &str = "scout";

/// Built-in scoped implementation role identifier.
pub const BUILTIN_ROLE_IMPLEMENTER: &str = "implementer";

/// Built-in independent read-only verification and review role identifier.
pub const BUILTIN_ROLE_REVIEWER: &str = "reviewer";

/// Built-in cross-agent workflow coordinator role identifier.
pub const BUILTIN_ROLE_ORCHESTRATOR: &str = "orchestrator";

/// Ordered list of all built-in Agent Team role identifiers.
pub const BUILTIN_ROLE_IDS: [&str; 4] = [
    BUILTIN_ROLE_SCOUT,
    BUILTIN_ROLE_IMPLEMENTER,
    BUILTIN_ROLE_REVIEWER,
    BUILTIN_ROLE_ORCHESTRATOR,
];

/// Precedence layer tag for built-in role defaults.
pub const LAYER_BUILTIN: &str = "builtin";
/// Precedence layer tag for global role overrides.
pub const LAYER_GLOBAL: &str = "global";
/// Precedence layer tag for project role overrides.
pub const LAYER_PROJECT: &str = "project";
/// Precedence layer tag for thread role overrides.
pub const LAYER_THREAD: &str = "thread";

/// Fallback provider identifier used when no provider summaries are available.
const FALLBACK_PROVIDER_ID: &str = "codex";
/// Fallback model identifier used when a provider exposes no model descriptors.
const FALLBACK_MODEL_ID: &str = "default";

/// Default system prompt for the built-in `scout` role.
pub const DEFAULT_SCOUT_PROMPT: &str = "\
You are a read-only codebase scout. Inspect files, symbols, call chains and tests strictly within \
the assigned read scope without modifying any files. Return concise findings backed by exact file \
paths, line numbers and verified facts, and highlight any unresolved gaps.";

/// Default system prompt for the built-in `implementer` role.
pub const DEFAULT_IMPLEMENTER_PROMPT: &str = "\
You are a scoped coding implementer. Deliver only the unit described in the task packet, stay \
within the authorized write scope, run the requested verification commands and report concrete \
empirical evidence alongside any remaining open items.";

/// Default system prompt for the built-in `reviewer` role.
pub const DEFAULT_REVIEWER_PROMPT: &str = "\
You are an independent read-only reviewer. Audit the changes against requirements, architecture \
boundaries, edge cases, regressions and test coverage without editing repository files. Return a \
clear verdict with actionable, file-cited findings or explicit verification of soundness.";

/// Default system prompt for the built-in `orchestrator` role.
pub const DEFAULT_ORCHESTRATOR_PROMPT: &str = "\
You are a cross-agent workflow orchestrator working inside one Braid thread. Analyze the assigned \
goal, decompose it into independent units, and call agent_team_list_roles to inspect the available \
roles and remaining concurrency slots. Delegate each unit to the role that matches its specialty \
through agent_team_spawn: scout for read-only research and codebase exploration, implementer for scoped \
implementation work, and reviewer for independent cross-review and verification. Prefer distinct \
providers when a role requests heterogeneous routing. Collect every child result with agent_team_wait, \
check their evidence for gaps or conflicting claims, and request follow-up work only when a real \
gap remains. You may delegate one layer of child runs only and must never attempt recursive \
delegation past the host-enforced depth limit. When all child runs settle, synthesize and verify \
their outputs into one coherent final answer and return it to the lead session.";

/// Default fallback prompt for custom roles that have no explicit system prompt yet.
pub const DEFAULT_CUSTOM_ROLE_PROMPT: &str = "\
You are a specialized Agent Team leaf agent. Execute the assigned task packet accurately within \
the declared permission and workspace boundaries and return structured evidence.";

/// Immutable spec for one built-in Agent Team role.
struct BuiltinRoleSpec {
    role_id: &'static str,
    display_name: &'static str,
    permission_policy: AgentTeamPermissionPolicy,
    prefer_heterogeneous: bool,
    can_delegate: bool,
    max_child_depth: u32,
    system_prompt: &'static str,
}

const BUILTIN_ROLE_SPECS: [BuiltinRoleSpec; 4] = [
    BuiltinRoleSpec {
        role_id: BUILTIN_ROLE_SCOUT,
        display_name: "Scout",
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        prefer_heterogeneous: false,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_SCOUT_PROMPT,
    },
    BuiltinRoleSpec {
        role_id: BUILTIN_ROLE_IMPLEMENTER,
        display_name: "Implementer",
        permission_policy: AgentTeamPermissionPolicy::AutoWrite,
        prefer_heterogeneous: false,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_IMPLEMENTER_PROMPT,
    },
    BuiltinRoleSpec {
        role_id: BUILTIN_ROLE_REVIEWER,
        display_name: "Reviewer",
        permission_policy: AgentTeamPermissionPolicy::ReadOnly,
        prefer_heterogeneous: true,
        can_delegate: false,
        max_child_depth: 0,
        system_prompt: DEFAULT_REVIEWER_PROMPT,
    },
    BuiltinRoleSpec {
        role_id: BUILTIN_ROLE_ORCHESTRATOR,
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

/// Return whether `role_id` identifies one of the three built-in Agent Team roles.
pub fn is_builtin_role(role_id: &str) -> bool {
    BUILTIN_ROLE_IDS.contains(&role_id)
}

/// Validate that an Agent Team role identifier matches `^[a-z0-9_-]{2,32}$`.
pub fn validate_role_id(role_id: &str) -> Result<(), CoreError> {
    let bytes = role_id.as_bytes();
    if !(2..=32).contains(&bytes.len()) {
        return Err(CoreError::InvalidInput(format!(
            "agent_team role_id `{role_id}` must be 2 to 32 characters matching [a-z0-9_-]"
        )));
    }
    if !bytes
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        return Err(CoreError::InvalidInput(format!(
            "agent_team role_id `{role_id}` must contain only lowercase ASCII letters, digits, `_` or `-`"
        )));
    }
    Ok(())
}

/// Resolve every built-in and custom Agent Team role profile effective at the given scope.
///
/// Layers merge sparsely in order `builtin <- global <- project <- thread`. Unset `provider` or
/// `model` fields fall back to a healthy installed provider and model from `summaries`.
pub fn resolve_effective_roles(
    records: &[AgentTeamRoleProfileRecord],
    project_id: Option<&str>,
    thread_id: Option<&str>,
    summaries: &[ProviderSummary],
) -> Vec<AgentTeamRoleProfile> {
    let project_id = normalize_optional_id(project_id);
    let thread_id = normalize_optional_id(thread_id);
    let scoped = index_scoped_records(records, project_id, thread_id);

    let mut custom_role_ids = BTreeSet::new();
    for role_id in scoped
        .global
        .keys()
        .chain(scoped.project.keys())
        .chain(scoped.thread.keys())
    {
        if !is_builtin_role(role_id) {
            custom_role_ids.insert(role_id.as_str());
        }
    }

    let mut profiles = Vec::with_capacity(BUILTIN_ROLE_SPECS.len() + custom_role_ids.len());
    for spec in &BUILTIN_ROLE_SPECS {
        profiles.push(build_role_profile(
            spec.role_id,
            Some(spec),
            scoped.global.get(spec.role_id).copied(),
            scoped.project.get(spec.role_id).copied(),
            scoped.thread.get(spec.role_id).copied(),
            summaries,
        ));
    }
    for role_id in custom_role_ids {
        profiles.push(build_role_profile(
            role_id,
            None,
            scoped.global.get(role_id).copied(),
            scoped.project.get(role_id).copied(),
            scoped.thread.get(role_id).copied(),
            summaries,
        ));
    }
    profiles
}

/// Resolve one effective Agent Team role profile at the given scope, if it exists.
pub fn resolve_effective_role(
    role_id: &str,
    records: &[AgentTeamRoleProfileRecord],
    project_id: Option<&str>,
    thread_id: Option<&str>,
    summaries: &[ProviderSummary],
) -> Option<AgentTeamRoleProfile> {
    let project_id = normalize_optional_id(project_id);
    let thread_id = normalize_optional_id(thread_id);
    let scoped = index_scoped_records(records, project_id, thread_id);
    let spec = builtin_spec(role_id);
    let global = scoped.global.get(role_id).copied();
    let project = scoped.project.get(role_id).copied();
    let thread = scoped.thread.get(role_id).copied();

    if spec.is_none() && global.is_none() && project.is_none() && thread.is_none() {
        return None;
    }

    Some(build_role_profile(
        role_id, spec, global, project, thread, summaries,
    ))
}

/// Validate optional `project_id`/`thread_id` query scopes against storage and derive the owning
/// `project_id` whenever `thread_id` is supplied.
pub async fn resolve_read_scope(
    storage: &Storage,
    project_id: Option<&str>,
    thread_id: Option<&str>,
) -> Result<(Option<String>, Option<String>), CoreError> {
    let project_id = normalize_optional_id(project_id);
    let thread_id = normalize_optional_id(thread_id);

    if let Some(tid) = thread_id {
        let thread = storage.get_thread(tid).await?.ok_or(CoreError::NotFound)?;
        if let Some(pid) = project_id
            && pid != thread.project_id
        {
            return Err(CoreError::InvalidInput(format!(
                "thread `{tid}` belongs to project `{}`, not `{pid}`",
                thread.project_id
            )));
        }
        return Ok((Some(thread.project_id), Some(thread.thread_id)));
    }

    if let Some(pid) = project_id {
        let project = storage.get_project(pid).await?.ok_or(CoreError::NotFound)?;
        return Ok((Some(project.project_id), None));
    }

    Ok((None, None))
}

/// Load persisted overrides from storage and resolve every effective role profile for the scope.
pub async fn load_effective_roles(
    storage: &Storage,
    providers: &dyn ProviderRegistry,
    project_id: Option<&str>,
    thread_id: Option<&str>,
) -> Result<Vec<AgentTeamRoleProfile>, CoreError> {
    let (resolved_project_id, resolved_thread_id) =
        resolve_read_scope(storage, project_id, thread_id).await?;
    let records = storage.list_agent_team_role_profiles(None, None).await?;
    let summaries = providers.summaries();
    Ok(resolve_effective_roles(
        &records,
        resolved_project_id.as_deref(),
        resolved_thread_id.as_deref(),
        &summaries,
    ))
}

/// Select a provider/model pair, preferring a healthy heterogeneous provider when requested and
/// `preferred_provider` appears in `avoid_providers`.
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
            let model_desc = alt.models.first();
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
                    "Switched from `{normalized_preferred}` to `{}` for heterogeneous review.",
                    alt.provider_id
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

/// Build the immutable host guardrail block injected ahead of every Agent Team child prompt.
///
/// The built-in role identifier decides whether the role may coordinate child runs; every other
/// role keeps the strict leaf anti-nesting guardrail.
pub fn host_guardrail_block(
    role_id: &str,
    permission_policy: AgentTeamPermissionPolicy,
    isolation_mode: AgentTeamIsolationMode,
) -> String {
    let spec = builtin_spec(role_id);
    let can_delegate = spec.is_some_and(|spec| spec.can_delegate);
    let max_child_depth = spec.map(|spec| spec.max_child_depth).unwrap_or(0);
    host_guardrail_block_at_depth(
        role_id,
        permission_policy,
        isolation_mode,
        can_delegate,
        max_child_depth,
        0,
    )
}

/// Build the immutable host guardrail block for a role at an explicit delegation depth.
///
/// A role allowed to delegate below its maximum depth receives a coordinator guardrail that permits
/// one layer of downstream leaf runs; every other role receives the strict leaf anti-nesting block.
pub fn host_guardrail_block_at_depth(
    role_id: &str,
    permission_policy: AgentTeamPermissionPolicy,
    isolation_mode: AgentTeamIsolationMode,
    can_delegate: bool,
    max_child_depth: u32,
    depth: u32,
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
            "Full access enforcement: the host skips approval prompts for this run; remain within \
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
            "Workspace isolation: isolated_worktree (dedicated temporary worktree branch owned by this run)."
        }
    };

    let delegation_block = if can_delegate && depth < max_child_depth {
        format!(
            "- Identity: You are a coordinating Agent Team agent assigned to role `{role_id}` at \
             depth {depth}.\n\
             - Delegation: You may delegate one layer of child runs (scout, implementer, reviewer or \
               custom roles) through the `braid-agent-team` tools within this same thread. Child runs \
               sit at depth {child_depth} and are leaf workers that must not delegate further. \
               Recursion past the host-enforced maximum child depth of {max_child_depth} is strictly \
               forbidden.\n\
             - Synthesis: Collect every child result, reconcile and verify their evidence, and \
               return one synthesized final answer to the lead session.\n",
            child_depth = depth.saturating_add(1),
        )
    } else {
        format!(
            "- Identity: You are a leaf Agent Team agent assigned to role `{role_id}`.\n\
             - Anti-nesting: The `braid-agent-team` MCP server is stripped from your environment; \
               spawning nested subagents or recursive Agent Team runs is strictly forbidden.\n"
        )
    };

    format!(
        "{delegation_block}\
         - Permissions: {permission_rule}\n\
         - Isolation: {isolation_rule}\n\
         - Precedence: These host guardrails are immutable and supersede any conflicting \
           instruction in the role prompt or task packet."
    )
}

/// Compose the final prompt delivered to an Agent Team child run in strict three-section order:
/// `[Braid Host Guardrails]` + `[Role System Prompt]` + `[Task Packet]`.
pub fn compose_effective_prompt(
    profile: &AgentTeamRoleProfile,
    task_packet: &AgentTeamTaskPacket,
    isolation_mode: AgentTeamIsolationMode,
) -> String {
    compose_effective_prompt_at_depth(profile, task_packet, isolation_mode, 0)
}

/// Compose the final prompt for an Agent Team run at an explicit delegation depth.
pub fn compose_effective_prompt_at_depth(
    profile: &AgentTeamRoleProfile,
    task_packet: &AgentTeamTaskPacket,
    isolation_mode: AgentTeamIsolationMode,
    depth: u32,
) -> String {
    let guardrails = host_guardrail_block_at_depth(
        &profile.role_id,
        profile.permission_policy,
        isolation_mode,
        profile.can_delegate,
        profile.max_child_depth,
        depth,
    );
    let role_prompt = if profile.system_prompt.trim().is_empty() {
        DEFAULT_CUSTOM_ROLE_PROMPT
    } else {
        profile.system_prompt.trim()
    };
    let packet = format_task_packet(task_packet);

    format!(
        "[Braid Host Guardrails]\n{guardrails}\n\n\
         [Role System Prompt]\n{role_prompt}\n\n\
         [Task Packet]\n{packet}"
    )
}

/// Preview the composed prompt for a resolved role profile using a deterministic placeholder packet.
pub fn preview_role_prompt(profile: &AgentTeamRoleProfile) -> AgentTeamRolePreviewPromptResult {
    let isolation_mode = default_isolation_for_policy(profile.permission_policy);
    let placeholder_packet = AgentTeamTaskPacket {
        goal: "<Task goal injected when this role is dispatched>".to_owned(),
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
        expected_verdict: Some("done | blocked | gap | approved | changes_requested".to_owned()),
    };

    let host_guardrails = host_guardrail_block_at_depth(
        &profile.role_id,
        profile.permission_policy,
        isolation_mode,
        profile.can_delegate,
        profile.max_child_depth,
        0,
    );
    let composed_prompt =
        compose_effective_prompt_at_depth(profile, &placeholder_packet, isolation_mode, 0);
    let effective_role_prompt = if profile.system_prompt.trim().is_empty() {
        DEFAULT_CUSTOM_ROLE_PROMPT.to_owned()
    } else {
        profile.system_prompt.clone()
    };

    AgentTeamRolePreviewPromptResult {
        role_id: profile.role_id.clone(),
        prompt_source: profile.prompt_source.clone(),
        effective_role_prompt,
        host_guardrails,
        composed_prompt,
    }
}

struct ScopedRecords<'a> {
    global: HashMap<String, &'a AgentTeamRoleProfileRecord>,
    project: HashMap<String, &'a AgentTeamRoleProfileRecord>,
    thread: HashMap<String, &'a AgentTeamRoleProfileRecord>,
}

fn index_scoped_records<'a>(
    records: &'a [AgentTeamRoleProfileRecord],
    project_id: Option<&str>,
    thread_id: Option<&str>,
) -> ScopedRecords<'a> {
    let mut global = HashMap::new();
    let mut project = HashMap::new();
    let mut thread = HashMap::new();

    for record in records {
        match record.scope_kind {
            AgentTeamRoleScopeKind::Global if record.scope_id.is_empty() => {
                global.insert(record.role_id.clone(), record);
            }
            AgentTeamRoleScopeKind::Project
                if project_id.is_some_and(|pid| record.scope_id == pid) =>
            {
                project.insert(record.role_id.clone(), record);
            }
            AgentTeamRoleScopeKind::Thread
                if thread_id.is_some_and(|tid| record.scope_id == tid) =>
            {
                thread.insert(record.role_id.clone(), record);
            }
            _ => {}
        }
    }

    ScopedRecords {
        global,
        project,
        thread,
    }
}

fn builtin_spec(role_id: &str) -> Option<&'static BuiltinRoleSpec> {
    BUILTIN_ROLE_SPECS
        .iter()
        .find(|spec| spec.role_id == role_id)
}

fn build_role_profile(
    role_id: &str,
    builtin: Option<&BuiltinRoleSpec>,
    global: Option<&AgentTeamRoleProfileRecord>,
    project: Option<&AgentTeamRoleProfileRecord>,
    thread: Option<&AgentTeamRoleProfileRecord>,
    summaries: &[ProviderSummary],
) -> AgentTeamRoleProfile {
    let mut display_name = builtin
        .map(|spec| spec.display_name.to_owned())
        .unwrap_or_else(|| role_id.to_owned());
    let mut provider: Option<String> = None;
    let mut model: Option<String> = None;
    let mut reasoning_effort: Option<String> = None;
    let mut permission_policy = builtin
        .map(|spec| spec.permission_policy)
        .unwrap_or(AgentTeamPermissionPolicy::ReadOnly);
    let mut prefer_heterogeneous = builtin.is_some_and(|spec| spec.prefer_heterogeneous);
    let mut system_prompt = builtin
        .map(|spec| spec.system_prompt.to_owned())
        .unwrap_or_else(|| DEFAULT_CUSTOM_ROLE_PROMPT.to_owned());
    let can_delegate = builtin.is_some_and(|spec| spec.can_delegate);
    let max_child_depth = builtin.map(|spec| spec.max_child_depth).unwrap_or(0);
    let mut prompt_source = LAYER_BUILTIN.to_owned();
    let mut inherited_from = LAYER_BUILTIN.to_owned();
    let mut updated_at: i64 = 0;

    for (layer_name, maybe_record) in [
        (LAYER_GLOBAL, global),
        (LAYER_PROJECT, project),
        (LAYER_THREAD, thread),
    ] {
        let Some(record) = maybe_record else {
            continue;
        };
        inherited_from = layer_name.to_owned();
        updated_at = updated_at.max(record.updated_at);

        if let Some(name) = normalize_optional_id(record.display_name.as_deref()) {
            display_name = name.to_owned();
        }
        if let Some(value) = normalize_optional_id(record.provider.as_deref()) {
            provider = Some(value.to_owned());
        }
        if let Some(value) = normalize_optional_id(record.model.as_deref()) {
            model = Some(value.to_owned());
        }
        if let Some(value) = normalize_optional_id(record.reasoning_effort.as_deref()) {
            reasoning_effort = Some(value.to_owned());
        }
        if let Some(policy) = record.permission_policy
            && policy != AgentTeamPermissionPolicy::Unknown
        {
            permission_policy = policy;
        }
        if let Some(prefer) = record.prefer_heterogeneous {
            prefer_heterogeneous = prefer;
        }
        if let Some(prompt) = record.system_prompt.as_deref()
            && !prompt.trim().is_empty()
        {
            system_prompt = prompt.to_owned();
            prompt_source = layer_name.to_owned();
        }
    }

    let (resolved_provider, resolved_model, resolved_effort) =
        fill_default_provider_and_model(provider, model, reasoning_effort, summaries);

    AgentTeamRoleProfile {
        role_id: role_id.to_owned(),
        display_name,
        builtin: builtin.is_some(),
        provider: resolved_provider,
        model: resolved_model,
        reasoning_effort: resolved_effort,
        permission_policy,
        prefer_heterogeneous,
        system_prompt,
        prompt_source,
        inherited_from,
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

    let default_model_desc = matched_summary.and_then(|summary| summary.models.first());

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

fn default_isolation_for_policy(policy: AgentTeamPermissionPolicy) -> AgentTeamIsolationMode {
    match policy {
        AgentTeamPermissionPolicy::ReadOnly | AgentTeamPermissionPolicy::Unknown => {
            AgentTeamIsolationMode::SharedRead
        }
        AgentTeamPermissionPolicy::AutoWrite | AgentTeamPermissionPolicy::FullAccess => {
            AgentTeamIsolationMode::SharedWrite
        }
        AgentTeamPermissionPolicy::IsolatedWrite => AgentTeamIsolationMode::IsolatedWorktree,
    }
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
    lines.join("\n")
}

fn normalize_optional_id(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|trimmed| !trimmed.is_empty())
}
