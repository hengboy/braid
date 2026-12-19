//! Session workspace isolation state: grants, isolation capabilities and policy compilation.
//!
//! Every persisted mutation here runs inside the caller's serial-actor transaction; the helpers
//! never open a second write connection. Policy decisions themselves delegate to `braid-sandbox`,
//! the single authority for path classification and OS sandbox bodies, so the host, the preflight
//! check and the sandbox-aware prompt all agree on what one session may read or write.

use std::path::{Path, PathBuf};

use braid_protocol::domain::{
    AccessScopeDefaultGrant, ConfirmedPathGrantInput, HostAccessScopeDefaults, PathAccessMode,
    PathGrantScope, PathGrantSource, PathPreflightResult, QuickPresetDir, SandboxViolationRecord,
    SessionAccessScope, SessionCapability, SessionIsolationMode, SessionPathGrant,
};
use braid_sandbox::{
    AccessMode, DenyReason, IsolationPolicyInput, PathDecision, PathGrantSpec, SandboxCapabilities,
    SessionIsolationPolicy,
};
use sqlx::{Row, Sqlite, Transaction};

use crate::config::IsolationConfig;
use crate::error::CoreError;
use crate::ports::ResolvedAttachment;

/// Directory under the host data directory holding per-session runtime projections.
pub const SESSION_RUNTIME_DIR: &str = "session-runtime";

/// Canonical display and storage order of every session capability.
pub const ALL_SESSION_CAPABILITIES: [SessionCapability; 10] = [
    SessionCapability::Signing,
    SessionCapability::Terminal,
    SessionCapability::Docker,
    SessionCapability::Browser,
    SessionCapability::Git,
    SessionCapability::DevTools,
    SessionCapability::Desktop,
    SessionCapability::Automation,
    SessionCapability::Cloud,
    SessionCapability::GlobalInstall,
];

/// Filter unknown values, migrate legacy aliases, deduplicate and order canonically.
pub fn normalize_capabilities<I>(values: I) -> Vec<SessionCapability>
where
    I: IntoIterator<Item = SessionCapability>,
{
    let mut present = std::collections::HashSet::new();
    for value in values {
        let canonical = match value {
            SessionCapability::SshAgent => SessionCapability::Signing,
            SessionCapability::DevCaches => SessionCapability::DevTools,
            other => other,
        };
        if canonical != SessionCapability::Unknown {
            present.insert(canonical);
        }
    }
    ALL_SESSION_CAPABILITIES
        .into_iter()
        .filter(|capability| present.contains(capability))
        .collect()
}

/// Decode the persisted capability list, including legacy `ssh_agent_access` rows.
pub fn decode_capabilities(raw: Option<&str>, legacy_ssh: bool) -> Vec<SessionCapability> {
    let mut values: Vec<SessionCapability> = raw
        .and_then(|text| serde_json::from_str::<Vec<SessionCapability>>(text).ok())
        .unwrap_or_default();
    if legacy_ssh {
        values.push(SessionCapability::Signing);
    }
    normalize_capabilities(values)
}

fn sandbox_capabilities(capabilities: &[SessionCapability]) -> SandboxCapabilities {
    let signing = capabilities.contains(&SessionCapability::Signing)
        || capabilities.contains(&SessionCapability::SshAgent);
    let dev_tools = capabilities.contains(&SessionCapability::DevTools)
        || capabilities.contains(&SessionCapability::DevCaches);
    SandboxCapabilities {
        signing,
        terminal: capabilities.contains(&SessionCapability::Terminal),
        docker: capabilities.contains(&SessionCapability::Docker),
        browser: capabilities.contains(&SessionCapability::Browser),
        git: capabilities.contains(&SessionCapability::Git),
        dev_tools,
        desktop: capabilities.contains(&SessionCapability::Desktop),
        automation: capabilities.contains(&SessionCapability::Automation),
        cloud: capabilities.contains(&SessionCapability::Cloud),
        global_install: capabilities.contains(&SessionCapability::GlobalInstall),
    }
}

fn capabilities_json(capabilities: &[SessionCapability]) -> String {
    serde_json::to_string(&normalize_capabilities(capabilities.iter().copied()))
        .unwrap_or_else(|_| "[]".to_owned())
}

/// Newly requested path grant before canonicalization and persistence.
#[derive(Debug, Clone)]
pub struct NewPathGrant {
    pub path: String,
    pub is_directory: bool,
    pub access_mode: PathAccessMode,
    pub scope: PathGrantScope,
    pub source: PathGrantSource,
    pub source_turn_id: Option<String>,
}

/// Outcome of applying composer-confirmed grants for one submission.
pub struct AppliedConfirmedGrants {
    pub scope: SessionAccessScope,
    pub applied: usize,
}

/// Resolve the current user's home directory, when the platform reports one.
pub fn home_directory() -> Option<PathBuf> {
    dirs::home_dir()
}

/// Expand a leading `~/` against `home`; any other value stays as written.
pub fn expand_home(raw: &str, home: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(home) = home {
        if trimmed == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Load a thread's effective scope inside the caller's transaction.
pub async fn load_access_scope(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
) -> Result<SessionAccessScope, CoreError> {
    let workspace_root: Option<String> = sqlx::query_scalar(
        "SELECT w.worktree_path FROM proj_threads t \
         JOIN proj_workspaces w ON w.workspace_id = t.workspace_id \
         WHERE t.thread_id = ?",
    )
    .bind(thread_id)
    .fetch_optional(&mut **tx)
    .await?;
    let workspace_root = workspace_root.ok_or(CoreError::NotFound)?;

    let state = sqlx::query(
        "SELECT isolation_mode, ssh_agent_access, capabilities_json, policy_epoch \
         FROM proj_session_isolation_state WHERE thread_id = ?",
    )
    .bind(thread_id)
    .fetch_optional(&mut **tx)
    .await?;
    let (isolation_mode, capabilities, policy_epoch) = match state {
        Some(row) => {
            let raw_mode: String = row.try_get("isolation_mode")?;
            let legacy_ssh: i64 = row.try_get("ssh_agent_access")?;
            let raw_capabilities: String = row.try_get("capabilities_json")?;
            let epoch: i64 = row.try_get("policy_epoch")?;
            (
                decode_wire_enum::<SessionIsolationMode>(&raw_mode)?,
                decode_capabilities(Some(&raw_capabilities), legacy_ssh != 0),
                epoch.max(0) as u64,
            )
        }
        None => (SessionIsolationMode::Strict, Vec::new(), 0),
    };
    let ssh_agent_access = capabilities.contains(&SessionCapability::Signing);

    let rows = sqlx::query(
        "SELECT grant_id, canonical_path, is_directory, access_mode, scope, source, \
         source_turn_id, policy_epoch, created_at, updated_at \
         FROM proj_session_path_grants \
         WHERE thread_id = ? AND revoked_at IS NULL \
         ORDER BY created_at ASC, grant_id ASC",
    )
    .bind(thread_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut grants = Vec::with_capacity(rows.len());
    for row in rows {
        let is_directory: i64 = row.try_get("is_directory")?;
        let access_mode_raw: String = row.try_get("access_mode")?;
        let scope_raw: String = row.try_get("scope")?;
        let source_raw: String = row.try_get("source")?;
        let epoch: i64 = row.try_get("policy_epoch")?;
        let created_at: i64 = row.try_get("created_at")?;
        let updated_at: i64 = row.try_get("updated_at")?;
        grants.push(SessionPathGrant {
            grant_id: row.try_get("grant_id")?,
            canonical_path: row.try_get("canonical_path")?,
            is_directory: is_directory != 0,
            access_mode: decode_wire_enum::<PathAccessMode>(&access_mode_raw)?,
            scope: decode_wire_enum::<PathGrantScope>(&scope_raw)?,
            source: decode_wire_enum::<PathGrantSource>(&source_raw)?,
            source_turn_id: row.try_get("source_turn_id")?,
            policy_epoch: epoch.max(0) as u64,
            created_at,
            updated_at,
        });
    }

    Ok(SessionAccessScope {
        thread_id: thread_id.to_owned(),
        workspace_root: Some(workspace_root),
        isolation_mode,
        ssh_agent_access,
        capabilities,
        policy_epoch,
        grants,
    })
}

fn decode_wire_enum<T: serde::de::DeserializeOwned>(raw: &str) -> Result<T, CoreError> {
    Ok(serde_json::from_value(serde_json::Value::String(
        raw.to_owned(),
    ))?)
}

/// Increment one thread's policy epoch and return its new value.
async fn bump_policy_epoch(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    now: i64,
) -> Result<u64, CoreError> {
    let epoch: i64 = sqlx::query_scalar(
        "INSERT INTO proj_session_isolation_state \
         (thread_id, isolation_mode, ssh_agent_access, policy_epoch, updated_at) \
         VALUES (?, 'strict', 0, 1, ?) \
         ON CONFLICT(thread_id) DO UPDATE SET \
         policy_epoch = policy_epoch + 1, updated_at = excluded.updated_at \
         RETURNING policy_epoch",
    )
    .bind(thread_id)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;
    Ok(epoch.max(0) as u64)
}

/// Canonicalize an existing path after expanding `~`; a missing target is `None`.
fn canonical_existing(raw: &str) -> Option<(PathBuf, bool)> {
    canonical_existing_with_home(raw, home_directory().as_deref())
}

/// Same as [`canonical_existing`] with an explicit home, for deterministic validation.
fn canonical_existing_with_home(raw: &str, home: Option<&Path>) -> Option<(PathBuf, bool)> {
    let expanded = expand_home(raw, home);
    let canonical = std::fs::canonicalize(&expanded).ok()?;
    let is_directory = canonical.is_dir();
    Some((canonical, is_directory))
}

/// Insert or re-activate one grant, bump the policy epoch once and return the refreshed scope.
#[allow(clippy::too_many_arguments)]
pub async fn insert_path_grant(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    workspace_id: &str,
    workspace_root: &Path,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    grant: NewPathGrant,
    now: i64,
) -> Result<SessionAccessScope, CoreError> {
    let scope = load_access_scope(tx, thread_id).await?;
    let policy = build_session_policy(
        config,
        thread_id,
        workspace_root,
        session_runtime_root,
        "unknown",
        &scope,
    );
    if grant.scope == PathGrantScope::Once {
        return Err(CoreError::InvalidInput(
            "one-time path grants are not supported; use a session grant".to_owned(),
        ));
    }
    let Some((canonical, actual_is_directory)) = canonical_existing(&grant.path) else {
        return Err(CoreError::InvalidInput(format!(
            "path does not exist: {}",
            grant.path
        )));
    };
    if let Some(rule) = policy.grant_deny_reason(&canonical) {
        return Err(CoreError::InvalidInput(format!(
            "path would widen to protected host state: {rule}"
        )));
    }
    match policy.decide(&canonical) {
        PathDecision::Deny {
            reason: DenyReason::HardDeny(rule),
            ..
        } => {
            return Err(CoreError::InvalidInput(format!(
                "path is on the hard-deny list: {rule}"
            )));
        }
        PathDecision::Deny {
            reason: DenyReason::Missing,
            ..
        } => {
            return Err(CoreError::InvalidInput(format!(
                "path cannot be resolved: {}",
                grant.path
            )));
        }
        _ => {}
    }
    let canonical_text = canonical.to_string_lossy().into_owned();
    let is_directory = grant.is_directory || actual_is_directory;
    let epoch = bump_policy_epoch(tx, thread_id, now).await?;
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT grant_id FROM proj_session_path_grants \
         WHERE thread_id = ? AND canonical_path = ? AND revoked_at IS NULL",
    )
    .bind(thread_id)
    .bind(&canonical_text)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(grant_id) = existing {
        sqlx::query(
            "UPDATE proj_session_path_grants SET is_directory = ?, access_mode = ?, scope = ?, \
             source = ?, source_turn_id = ?, policy_epoch = ?, updated_at = ? \
             WHERE grant_id = ?",
        )
        .bind(i64::from(is_directory))
        .bind(grant.access_mode.as_str())
        .bind(grant.scope.as_str())
        .bind(grant.source.as_str())
        .bind(grant.source_turn_id.as_deref())
        .bind(epoch as i64)
        .bind(now)
        .bind(&grant_id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO proj_session_path_grants \
             (grant_id, thread_id, workspace_id, canonical_path, is_directory, access_mode, \
              scope, source, source_turn_id, policy_epoch, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(thread_id)
        .bind(workspace_id)
        .bind(&canonical_text)
        .bind(i64::from(is_directory))
        .bind(grant.access_mode.as_str())
        .bind(grant.scope.as_str())
        .bind(grant.source.as_str())
        .bind(grant.source_turn_id.as_deref())
        .bind(epoch as i64)
        .bind(now)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    load_access_scope(tx, thread_id).await
}

/// Flip one active grant between read-only and read-write.
pub async fn update_grant_mode(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    grant_id: &str,
    access_mode: PathAccessMode,
    now: i64,
) -> Result<SessionAccessScope, CoreError> {
    let epoch = bump_policy_epoch(tx, thread_id, now).await?;
    let changed = sqlx::query(
        "UPDATE proj_session_path_grants SET access_mode = ?, policy_epoch = ?, updated_at = ? \
         WHERE thread_id = ? AND grant_id = ? AND revoked_at IS NULL",
    )
    .bind(access_mode.as_str())
    .bind(epoch as i64)
    .bind(now)
    .bind(thread_id)
    .bind(grant_id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(CoreError::NotFound);
    }
    load_access_scope(tx, thread_id).await
}

/// Revoke one active grant; the row stays for audit while disappearing from the scope.
pub async fn revoke_grant(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    grant_id: &str,
    now: i64,
) -> Result<SessionAccessScope, CoreError> {
    let epoch = bump_policy_epoch(tx, thread_id, now).await?;
    let changed = sqlx::query(
        "UPDATE proj_session_path_grants SET revoked_at = ?, policy_epoch = ?, updated_at = ? \
         WHERE thread_id = ? AND grant_id = ? AND revoked_at IS NULL",
    )
    .bind(now)
    .bind(epoch as i64)
    .bind(now)
    .bind(thread_id)
    .bind(grant_id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(CoreError::NotFound);
    }
    load_access_scope(tx, thread_id).await
}

/// Update the session's isolation mode and/or authorized capabilities.
///
/// `capabilities` replaces the full capability set when supplied; the legacy `ssh_agent_access`
/// flag then toggles only the SSH agent entry so old clients keep working.
pub async fn set_isolation_state(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    isolation_mode: Option<SessionIsolationMode>,
    ssh_agent_access: Option<bool>,
    capabilities: Option<Vec<SessionCapability>>,
    now: i64,
) -> Result<SessionAccessScope, CoreError> {
    let current = load_access_scope(tx, thread_id).await?;
    let next_mode = isolation_mode.unwrap_or(current.isolation_mode);
    let mut next_capabilities = match capabilities {
        Some(list) => normalize_capabilities(list),
        None => current.capabilities.clone(),
    };
    if let Some(enabled) = ssh_agent_access {
        if enabled {
            if !next_capabilities.contains(&SessionCapability::Signing) {
                next_capabilities.push(SessionCapability::Signing);
            }
        } else {
            next_capabilities.retain(|capability| {
                !matches!(
                    capability,
                    SessionCapability::Signing | SessionCapability::SshAgent
                )
            });
        }
        next_capabilities = normalize_capabilities(next_capabilities);
    }
    let next_ssh = next_capabilities.contains(&SessionCapability::Signing);
    if next_mode == current.isolation_mode && next_capabilities == current.capabilities {
        return Ok(current);
    }
    let _epoch = bump_policy_epoch(tx, thread_id, now).await?;
    sqlx::query(
        "UPDATE proj_session_isolation_state SET isolation_mode = ?, ssh_agent_access = ?, \
         capabilities_json = ?, updated_at = ? WHERE thread_id = ?",
    )
    .bind(next_mode.as_str())
    .bind(i64::from(next_ssh))
    .bind(capabilities_json(&next_capabilities))
    .bind(now)
    .bind(thread_id)
    .execute(&mut **tx)
    .await?;
    load_access_scope(tx, thread_id).await
}

/// Validate and persist composer-confirmed grants.
///
/// Hard-denied, missing and already-in-workspace paths are skipped; every applied grant is forced
/// to `ReadOnly` + `Session`; the policy epoch is bumped once when anything was applied.
#[allow(clippy::too_many_arguments)]
pub async fn apply_confirmed_grants(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    workspace_id: &str,
    workspace_root: &Path,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    grants: &[ConfirmedPathGrantInput],
    now: i64,
) -> Result<AppliedConfirmedGrants, CoreError> {
    let mut scope = load_access_scope(tx, thread_id).await?;
    let mut applied = 0usize;
    for input in grants {
        let Some((canonical, is_directory)) = canonical_existing(&input.path) else {
            continue;
        };
        let policy = build_session_policy(
            config,
            thread_id,
            workspace_root,
            session_runtime_root,
            "unknown",
            &scope,
        );
        if let Some(rule) = policy.grant_deny_reason(&canonical) {
            tracing::debug!(path = %canonical.display(), rule, "skipping protected confirmed grant");
            continue;
        }
        match policy.decide(&canonical) {
            // Only a path the session cannot already reach needs a new grant; anything on the
            // hard-deny list, missing, or already inside the workspace/scope is skipped.
            PathDecision::Deny {
                reason: DenyReason::OutsideScope,
                ..
            } => {}
            _ => continue,
        }
        let canonical_text = canonical.to_string_lossy().into_owned();
        if scope
            .grants
            .iter()
            .any(|existing| existing.canonical_path == canonical_text)
        {
            continue;
        }
        let epoch = bump_policy_epoch(tx, thread_id, now).await?;
        sqlx::query(
            "INSERT INTO proj_session_path_grants \
             (grant_id, thread_id, workspace_id, canonical_path, is_directory, access_mode, \
              scope, source, source_turn_id, policy_epoch, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
        )
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(thread_id)
        .bind(workspace_id)
        .bind(&canonical_text)
        .bind(i64::from(is_directory))
        .bind(PathAccessMode::ReadOnly.as_str())
        .bind(PathGrantScope::Session.as_str())
        .bind(PathGrantSource::ComposerRef.as_str())
        .bind(epoch as i64)
        .bind(now)
        .bind(now)
        .execute(&mut **tx)
        .await?;
        applied += 1;
        scope = load_access_scope(tx, thread_id).await?;
    }
    Ok(AppliedConfirmedGrants { scope, applied })
}

/// Build the isolation policy of one session from its persisted scope.
pub fn build_session_policy(
    config: &IsolationConfig,
    thread_id: &str,
    workspace_root: &Path,
    session_runtime_root: &Path,
    provider: &str,
    scope: &SessionAccessScope,
) -> SessionIsolationPolicy {
    build_session_policy_with_ssh_socket(
        config,
        thread_id,
        workspace_root,
        session_runtime_root,
        provider,
        scope,
        None,
    )
}

/// Build the isolation policy of one session with the built-in SSH agent socket when enabled.
pub fn build_session_policy_with_ssh_socket(
    config: &IsolationConfig,
    thread_id: &str,
    workspace_root: &Path,
    session_runtime_root: &Path,
    provider: &str,
    scope: &SessionAccessScope,
    ssh_agent_socket: Option<PathBuf>,
) -> SessionIsolationPolicy {
    match home_directory() {
        Some(home) => build_session_policy_with_home_and_socket(
            config,
            thread_id,
            workspace_root,
            session_runtime_root,
            provider,
            scope,
            &home,
            ssh_agent_socket,
        ),
        None => SessionIsolationPolicy::compile(IsolationPolicyInput {
            thread_id: thread_id.to_owned(),
            workspace_root: workspace_root.to_path_buf(),
            session_runtime: session_runtime_root.join(thread_id),
            provider: provider.to_owned(),
            extra_readonly_roots: config.extra_readonly_toolchains.clone(),
            extra_hard_deny: config.extra_hard_deny_paths.clone(),
            grants: grant_specs(scope),
            capabilities: sandbox_capabilities(&scope.capabilities),
            unrestricted: !config.enabled
                || scope.isolation_mode == SessionIsolationMode::UnrestrictedOverride,
            ssh_agent_socket,
        }),
    }
}

/// Same as [`build_session_policy`] with an explicit home, for deterministic tests.
pub fn build_session_policy_with_home(
    config: &IsolationConfig,
    thread_id: &str,
    workspace_root: &Path,
    session_runtime_root: &Path,
    provider: &str,
    scope: &SessionAccessScope,
    home: &Path,
) -> SessionIsolationPolicy {
    build_session_policy_with_home_and_socket(
        config,
        thread_id,
        workspace_root,
        session_runtime_root,
        provider,
        scope,
        home,
        None,
    )
}

/// Same as [`build_session_policy_with_ssh_socket`] with an explicit home.
#[allow(clippy::too_many_arguments)]
pub fn build_session_policy_with_home_and_socket(
    config: &IsolationConfig,
    thread_id: &str,
    workspace_root: &Path,
    session_runtime_root: &Path,
    provider: &str,
    scope: &SessionAccessScope,
    home: &Path,
    ssh_agent_socket: Option<PathBuf>,
) -> SessionIsolationPolicy {
    SessionIsolationPolicy::compile_with_home(
        IsolationPolicyInput {
            thread_id: thread_id.to_owned(),
            workspace_root: workspace_root.to_path_buf(),
            session_runtime: session_runtime_root.join(thread_id),
            provider: provider.to_owned(),
            extra_readonly_roots: config.extra_readonly_toolchains.clone(),
            extra_hard_deny: config.extra_hard_deny_paths.clone(),
            grants: grant_specs(scope),
            capabilities: sandbox_capabilities(&scope.capabilities),
            unrestricted: !config.enabled
                || scope.isolation_mode == SessionIsolationMode::UnrestrictedOverride,
            ssh_agent_socket,
        },
        home,
    )
}

fn grant_specs(scope: &SessionAccessScope) -> Vec<PathGrantSpec> {
    // The sandbox policy returns its first matching grant, so the most specific grant must come
    // first regardless of persisted order: deeper paths win, with string length then the path
    // string itself as deterministic tie-breaks.
    let mut grants: Vec<&SessionPathGrant> = scope.grants.iter().collect();
    grants.sort_by(|a, b| {
        let depth =
            |grant: &SessionPathGrant| Path::new(&grant.canonical_path).components().count();
        depth(b)
            .cmp(&depth(a))
            .then_with(|| {
                b.canonical_path
                    .as_str()
                    .len()
                    .cmp(&a.canonical_path.as_str().len())
            })
            .then_with(|| b.canonical_path.cmp(&a.canonical_path))
    });
    grants
        .into_iter()
        .map(|grant| PathGrantSpec {
            path: PathBuf::from(&grant.canonical_path),
            mode: match grant.access_mode {
                PathAccessMode::ReadWrite => AccessMode::ReadWrite,
                _ => AccessMode::ReadOnly,
            },
            is_directory: grant.is_directory,
        })
        .collect()
}

/// Pure classification of one requested path against the session's effective scope.
pub fn preflight(
    requested: &str,
    workspace_root: &Path,
    scope: &SessionAccessScope,
    config: &IsolationConfig,
    session_runtime_root: &Path,
) -> PathPreflightResult {
    let home = home_directory();
    preflight_with_home(
        requested,
        workspace_root,
        scope,
        config,
        session_runtime_root,
        home.as_deref(),
    )
}

/// Same as [`preflight`] with an explicit home, for deterministic tests.
pub fn preflight_with_home(
    requested: &str,
    workspace_root: &Path,
    scope: &SessionAccessScope,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    home: Option<&Path>,
) -> PathPreflightResult {
    preflight_inner(
        requested,
        workspace_root,
        scope,
        config,
        session_runtime_root,
        "unknown",
        home,
    )
}

/// Same as [`preflight`], classifying against the given provider's runtime profile.
pub fn preflight_for_provider(
    requested: &str,
    workspace_root: &Path,
    scope: &SessionAccessScope,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    provider: &str,
) -> PathPreflightResult {
    let home = home_directory();
    preflight_inner(
        requested,
        workspace_root,
        scope,
        config,
        session_runtime_root,
        provider,
        home.as_deref(),
    )
}

/// Same as [`preflight_for_provider`] with an explicit home, for deterministic tests.
pub fn preflight_for_provider_with_home(
    requested: &str,
    workspace_root: &Path,
    scope: &SessionAccessScope,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    provider: &str,
    home: Option<&Path>,
) -> PathPreflightResult {
    preflight_inner(
        requested,
        workspace_root,
        scope,
        config,
        session_runtime_root,
        provider,
        home,
    )
}

/// Chooses the provider whose runtime profile classifies a path preflight: a non-empty requested
/// provider wins over the thread's persisted provider so a switched composer posture is
/// classified against the provider the next turn will run.
pub fn effective_preflight_provider<'a>(
    thread_provider: &'a str,
    requested: Option<&'a str>,
) -> &'a str {
    requested
        .map(str::trim)
        .filter(|provider| !provider.is_empty())
        .unwrap_or(thread_provider)
}

fn preflight_inner(
    requested: &str,
    workspace_root: &Path,
    scope: &SessionAccessScope,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    provider: &str,
    home: Option<&Path>,
) -> PathPreflightResult {
    let policy = match home {
        Some(home) => build_session_policy_with_home(
            config,
            &scope.thread_id,
            workspace_root,
            session_runtime_root,
            provider,
            scope,
            home,
        ),
        None => build_session_policy(
            config,
            &scope.thread_id,
            workspace_root,
            session_runtime_root,
            provider,
            scope,
        ),
    };
    let expanded = expand_home(requested, home);
    let decision = policy.decide(&expanded);
    match decision {
        PathDecision::AllowReadWrite { canonical } | PathDecision::AllowRead { canonical } => {
            PathPreflightResult {
                requested_path: requested.to_owned(),
                canonical_path: Some(canonical.to_string_lossy().into_owned()),
                allowed: true,
                is_directory: canonical.is_dir(),
                rule: "already_covered".to_owned(),
                reason: None,
            }
        }
        PathDecision::Deny { canonical, reason } => match reason {
            DenyReason::HardDeny(detail) => blocked(requested, canonical, Some(detail)),
            DenyReason::Missing => {
                blocked(requested, None, Some("path cannot be resolved".to_owned()))
            }
            DenyReason::OutsideScope => {
                if let Some(grant_reason) = policy.grant_deny_reason(&expanded) {
                    return blocked(
                        requested,
                        if expanded.exists() { canonical } else { None },
                        Some(grant_reason),
                    );
                }
                if !expanded.exists() {
                    return blocked(requested, canonical, Some("path does not exist".to_owned()));
                }
                match canonical {
                    Some(canonical) => PathPreflightResult {
                        requested_path: requested.to_owned(),
                        canonical_path: Some(canonical.to_string_lossy().into_owned()),
                        allowed: true,
                        is_directory: canonical.is_dir(),
                        rule: "grantable".to_owned(),
                        reason: None,
                    },
                    None => blocked(requested, None, Some("path does not exist".to_owned())),
                }
            }
        },
    }
}

fn blocked(
    requested: &str,
    canonical: Option<PathBuf>,
    reason: Option<String>,
) -> PathPreflightResult {
    let is_directory = canonical.as_ref().is_some_and(|path| path.is_dir());
    PathPreflightResult {
        requested_path: requested.to_owned(),
        canonical_path: canonical.map(|path| path.to_string_lossy().into_owned()),
        allowed: false,
        is_directory,
        rule: "blocked".to_owned(),
        reason,
    }
}

/// Host-level preflight with no session workspace or grants: answers whether the operator can
/// grant the path and whether it is blocked by host-level hard-deny rules.
pub fn preflight_host(
    requested: &str,
    config: &IsolationConfig,
    session_runtime_root: &Path,
) -> PathPreflightResult {
    let home = home_directory();
    preflight_host_inner(requested, config, session_runtime_root, home.as_deref())
}

/// Same as [`preflight_host`] with an explicit home, for deterministic tests.
pub fn preflight_host_with_home(
    requested: &str,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    home: &Path,
) -> PathPreflightResult {
    preflight_host_inner(requested, config, session_runtime_root, Some(home))
}

fn preflight_host_inner(
    requested: &str,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    home: Option<&Path>,
) -> PathPreflightResult {
    let scope = SessionAccessScope {
        thread_id: "host-preflight".to_owned(),
        workspace_root: None,
        isolation_mode: SessionIsolationMode::Strict,
        ssh_agent_access: false,
        capabilities: Vec::new(),
        policy_epoch: 0,
        grants: Vec::new(),
    };
    // Synthetic workspace that never exists, so host-level preflight has no workspace scope.
    let dummy_workspace = session_runtime_root.join(".host-preflight-no-workspace");
    preflight_with_home(
        requested,
        &dummy_workspace,
        &scope,
        config,
        session_runtime_root,
        home,
    )
}

/// Quick-grant presets: existing default home directories followed by configured presets.
pub fn quick_presets(config: &IsolationConfig, home: Option<&Path>) -> Vec<QuickPresetDir> {
    let mut presets = Vec::new();
    if let Some(home) = home {
        for (preset_id, label, relative) in [
            ("documents", "Documents", "Documents"),
            ("downloads", "Downloads", "Downloads"),
            ("desktop", "Desktop", "Desktop"),
        ] {
            let path = home.join(relative);
            presets.push(QuickPresetDir {
                preset_id: preset_id.to_owned(),
                label: label.to_owned(),
                path: path.to_string_lossy().into_owned(),
                exists: path.is_dir(),
            });
        }
    }
    for preset in &config.quick_presets {
        presets.push(QuickPresetDir {
            preset_id: preset.preset_id.clone(),
            label: preset.label.clone(),
            path: preset.path.to_string_lossy().into_owned(),
            exists: preset.path.is_dir(),
        });
    }
    presets
}

/// Hard-link or copy each attachment into `<session_runtime>/attachments/` and rewrite its path.
///
/// Providers receive only the per-session projection, never a `~/.braid/blobs` path.
pub fn project_attachments(
    attachments: &mut [ResolvedAttachment],
    session_runtime: &Path,
) -> Result<(), CoreError> {
    if attachments.is_empty() {
        return Ok(());
    }
    let dir = session_runtime.join("attachments");
    std::fs::create_dir_all(&dir)?;
    for attachment in attachments.iter_mut() {
        if !attachment.path.exists() {
            // A persisted attachment whose blob was pruned keeps its recorded path so the
            // provider surfaces the missing file exactly as it did before isolation.
            continue;
        }
        let safe_name = sanitize_segment(&attachment.filename);
        let target = dir.join(format!("{}-{safe_name}", attachment.attachment_id));
        if target.exists() {
            if attachment.path == target {
                continue;
            }
            let _ = std::fs::remove_file(&target);
        }
        // Always copy: a hard link would alias the content-addressed blob, so a provider write to
        // its attachment could corrupt the digest shared with other sessions.
        std::fs::copy(&attachment.path, &target)?;
        attachment.path = target;
    }
    Ok(())
}

fn sanitize_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim_matches('_').to_owned();
    let truncated: String = cleaned.chars().take(80).collect();
    if truncated.is_empty() {
        "file".to_owned()
    } else {
        truncated
    }
}

/// Rule name recorded for one sandbox violation path.
pub fn classify_violation_rule(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.contains("/.braid/worktrees/") || lower.contains("/.braid/loose/") {
        return "hard_deny_other_session";
    }
    if lower.contains("/.braid/") {
        return "hard_deny_host_state";
    }
    if [
        "/.ssh/",
        "/.aws/",
        "/.gnupg/",
        "/.config/gcloud/",
        "/.azure/",
        "/.kube/",
        "/.netrc",
        "/.npmrc",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "hard_deny_credential";
    }
    "outside_workspace"
}

/// Insert one violation row inside the caller's transaction.
pub async fn insert_violation(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    turn_id: &str,
    canonical_path: &str,
    operation: &str,
    rule_hit: &str,
    now: i64,
) -> Result<SandboxViolationRecord, CoreError> {
    let record = SandboxViolationRecord {
        violation_id: uuid::Uuid::now_v7().to_string(),
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        canonical_path: canonical_path.to_owned(),
        operation: operation.to_owned(),
        rule_hit: rule_hit.to_owned(),
        created_at: now,
    };
    sqlx::query(
        "INSERT INTO proj_sandbox_violations \
         (violation_id, thread_id, turn_id, canonical_path, operation, rule_hit, created_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&record.violation_id)
    .bind(&record.thread_id)
    .bind(&record.turn_id)
    .bind(&record.canonical_path)
    .bind(&record.operation)
    .bind(&record.rule_hit)
    .bind(record.created_at)
    .execute(&mut **tx)
    .await?;
    Ok(record)
}

/// Count recorded violations for one path in a thread.
pub async fn violation_count_for_path(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    canonical_path: &str,
) -> Result<i64, CoreError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM proj_sandbox_violations \
         WHERE thread_id = ? AND canonical_path = ?",
    )
    .bind(thread_id)
    .bind(canonical_path)
    .fetch_one(&mut **tx)
    .await?;
    Ok(count)
}

/// Whether a pending path-access approval already covers this path in the thread.
pub async fn pending_path_approval_exists(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    canonical_path: &str,
) -> Result<bool, CoreError> {
    let rows = sqlx::query(
        "SELECT request_json FROM proj_approvals \
         WHERE thread_id = ? AND kind = 'path_access' AND status = 'pending'",
    )
    .bind(thread_id)
    .fetch_all(&mut **tx)
    .await?;
    for row in rows {
        let raw: String = row.try_get("request_json")?;
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw)
            && value.get("path").and_then(|v| v.as_str()) == Some(canonical_path)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Read-only preview scope of a workspace: active grants of every thread bound to it.
pub fn grant_covers_path(grant: &SessionPathGrant, canonical: &Path) -> bool {
    let grant_path = Path::new(&grant.canonical_path);
    if grant.is_directory {
        canonical.starts_with(grant_path)
    } else {
        canonical == grant_path
    }
}

/// Why a host-level default access scope update was refused.
#[derive(Debug, thiserror::Error)]
pub enum HostAccessScopeDefaultsError {
    /// The host configuration locks the defaults against changes.
    #[error("host access scope defaults are locked")]
    Locked,
    /// The caller's expected revision no longer matches the persisted revision.
    #[error("host access scope defaults conflict: current revision {current}")]
    Conflict { current: u64 },
    /// One submitted path or capability could not be accepted.
    #[error("{0}")]
    Invalid(String),
    /// An unexpected storage or serialization failure.
    #[error(transparent)]
    Core(#[from] CoreError),
}

impl From<sqlx::Error> for HostAccessScopeDefaultsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Core(error.into())
    }
}

impl From<serde_json::Error> for HostAccessScopeDefaultsError {
    fn from(error: serde_json::Error) -> Self {
        Self::Core(error.into())
    }
}

/// Load the persisted host-level default access scope for new sessions.
///
/// An absent row yields empty defaults at revision 0. Malformed stored JSON is tolerated: an
/// entry that cannot decode or carries an unknown access mode is skipped, and unknown capabilities
/// are dropped while the remaining capabilities keep canonical order. The `locked` flag is a host
/// configuration concern and is always returned `false` here.
pub async fn load_host_access_scope_defaults(
    tx: &mut Transaction<'_, Sqlite>,
) -> Result<HostAccessScopeDefaults, CoreError> {
    let row = sqlx::query(
        "SELECT grants_json, capabilities_json, revision \
         FROM host_access_scope_defaults WHERE id = 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(HostAccessScopeDefaults::default());
    };
    let grants_raw: String = row.try_get("grants_json")?;
    let capabilities_raw: String = row.try_get("capabilities_json")?;
    let revision: i64 = row.try_get("revision")?;
    Ok(HostAccessScopeDefaults {
        grants: decode_host_default_grants(&grants_raw),
        capabilities: decode_capabilities(Some(&capabilities_raw), false),
        revision: revision.max(0) as u64,
        locked: false,
    })
}

fn decode_host_default_grants(raw: &str) -> Vec<AccessScopeDefaultGrant> {
    let Ok(values) = serde_json::from_str::<Vec<serde_json::Value>>(raw) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut grants = Vec::new();
    for value in values {
        let Ok(grant) = serde_json::from_value::<AccessScopeDefaultGrant>(value) else {
            continue;
        };
        if grant.canonical_path.is_empty()
            || !Path::new(&grant.canonical_path).is_absolute()
            || !matches!(
                grant.access_mode,
                PathAccessMode::ReadOnly | PathAccessMode::ReadWrite
            )
            || !seen.insert(grant.canonical_path.clone())
        {
            continue;
        }
        grants.push(grant);
    }
    grants
}

/// Validate and persist a replacement host-level default access scope.
#[allow(clippy::too_many_arguments)]
pub async fn replace_host_access_scope_defaults(
    tx: &mut Transaction<'_, Sqlite>,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    grants: Vec<AccessScopeDefaultGrant>,
    capabilities: Vec<SessionCapability>,
    expected_revision: u64,
    now: i64,
) -> Result<HostAccessScopeDefaults, HostAccessScopeDefaultsError> {
    replace_host_access_scope_defaults_with_home(
        tx,
        config,
        session_runtime_root,
        home_directory().as_deref(),
        grants,
        capabilities,
        expected_revision,
        now,
    )
    .await
}

/// Same as [`replace_host_access_scope_defaults`] with an explicit home for deterministic tests.
#[allow(clippy::too_many_arguments)]
pub async fn replace_host_access_scope_defaults_with_home(
    tx: &mut Transaction<'_, Sqlite>,
    config: &IsolationConfig,
    session_runtime_root: &Path,
    home: Option<&Path>,
    grants: Vec<AccessScopeDefaultGrant>,
    capabilities: Vec<SessionCapability>,
    expected_revision: u64,
    now: i64,
) -> Result<HostAccessScopeDefaults, HostAccessScopeDefaultsError> {
    if config.access_scope_defaults_locked {
        return Err(HostAccessScopeDefaultsError::Locked);
    }
    let current = load_host_access_scope_defaults(tx).await?;
    if expected_revision != current.revision {
        return Err(HostAccessScopeDefaultsError::Conflict {
            current: current.revision,
        });
    }
    if capabilities.contains(&SessionCapability::Unknown) {
        return Err(HostAccessScopeDefaultsError::Invalid(
            "unknown session capability".to_owned(),
        ));
    }
    let normalized_capabilities = normalize_capabilities(capabilities);
    let mut normalized_grants = Vec::with_capacity(grants.len());
    let mut seen = std::collections::HashSet::new();
    for grant in grants {
        let access_mode = match grant.access_mode {
            PathAccessMode::ReadOnly | PathAccessMode::ReadWrite => grant.access_mode,
            _ => {
                return Err(HostAccessScopeDefaultsError::Invalid(
                    "unknown path access mode".to_owned(),
                ));
            }
        };
        let raw = grant.canonical_path.trim();
        if raw.is_empty() {
            return Err(HostAccessScopeDefaultsError::Invalid(
                "default path must not be empty".to_owned(),
            ));
        }
        let expanded = expand_home(raw, home);
        if !expanded.is_absolute() {
            return Err(HostAccessScopeDefaultsError::Invalid(format!(
                "default path must be absolute: {raw}"
            )));
        }
        let Some((canonical, is_directory)) = canonical_existing_with_home(raw, home) else {
            return Err(HostAccessScopeDefaultsError::Invalid(format!(
                "default path does not exist: {raw}"
            )));
        };
        let preflight = preflight_host_inner(raw, config, session_runtime_root, home);
        if !preflight.allowed {
            let reason = preflight
                .reason
                .unwrap_or_else(|| "path is not grantable".to_owned());
            return Err(HostAccessScopeDefaultsError::Invalid(format!(
                "default path is blocked: {reason}"
            )));
        }
        if preflight.rule != "grantable" {
            return Err(HostAccessScopeDefaultsError::Invalid(format!(
                "default path is already covered by the host baseline: {raw}"
            )));
        }
        let canonical_text = canonical.to_string_lossy().into_owned();
        if !seen.insert(canonical_text.clone()) {
            return Err(HostAccessScopeDefaultsError::Invalid(format!(
                "duplicate default path: {canonical_text}"
            )));
        }
        normalized_grants.push(AccessScopeDefaultGrant {
            canonical_path: canonical_text,
            is_directory,
            access_mode,
        });
    }
    let revision = current.revision + 1;
    let grants_text = serde_json::to_string(&normalized_grants)?;
    let capabilities_text = capabilities_json(&normalized_capabilities);
    sqlx::query(
        "INSERT INTO host_access_scope_defaults \
         (id, grants_json, capabilities_json, revision, updated_at) \
         VALUES (1, ?, ?, ?, ?) \
         ON CONFLICT(id) DO UPDATE SET \
         grants_json = excluded.grants_json, capabilities_json = excluded.capabilities_json, \
         revision = excluded.revision, updated_at = excluded.updated_at",
    )
    .bind(&grants_text)
    .bind(&capabilities_text)
    .bind(revision as i64)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(HostAccessScopeDefaults {
        grants: normalized_grants,
        capabilities: normalized_capabilities,
        revision,
        locked: false,
    })
}

/// Seed a newly created session with the persisted host-level default access scope.
///
/// Empty defaults leave no isolation row so pre-feature behavior is unchanged. When defaults
/// exist, the session receives strict isolation, the normalized capabilities and one active
/// session grant per default path that still passes existence, hard-deny and workspace coverage
/// checks; invalid paths are skipped without failing session creation.
#[allow(clippy::too_many_arguments)]
pub async fn seed_session_defaults(
    tx: &mut Transaction<'_, Sqlite>,
    thread_id: &str,
    workspace_id: &str,
    workspace_root: &Path,
    session_runtime_root: &Path,
    config: &IsolationConfig,
    now: i64,
) -> Result<(), CoreError> {
    let defaults = load_host_access_scope_defaults(tx).await?;
    if defaults.grants.is_empty() && defaults.capabilities.is_empty() {
        return Ok(());
    }
    let capabilities = defaults.capabilities;
    let ssh_agent_access = capabilities.contains(&SessionCapability::Signing);
    sqlx::query(
        "INSERT INTO proj_session_isolation_state \
         (thread_id, isolation_mode, ssh_agent_access, capabilities_json, policy_epoch, updated_at) \
         VALUES (?, 'strict', ?, ?, 1, ?)",
    )
    .bind(thread_id)
    .bind(i64::from(ssh_agent_access))
    .bind(capabilities_json(&capabilities))
    .bind(now)
    .execute(&mut **tx)
    .await?;

    let mut seeded_paths: std::collections::HashSet<String> = std::collections::HashSet::new();
    for default in defaults.grants {
        let access_mode = match default.access_mode {
            PathAccessMode::ReadOnly | PathAccessMode::ReadWrite => default.access_mode,
            _ => continue,
        };
        if !Path::new(&default.canonical_path).is_absolute() {
            continue;
        }
        let Some((canonical, is_directory)) = canonical_existing(&default.canonical_path) else {
            continue;
        };
        let canonical_text = canonical.to_string_lossy().into_owned();
        if !seeded_paths.insert(canonical_text.clone()) {
            continue;
        }
        // Validate each default against the session's inherent workspace and hard-deny baseline
        // only, so overlapping defaults (e.g. a parent directory and a child path) are never
        // treated as already covered by another default seeded earlier in this loop.
        let scope = SessionAccessScope {
            thread_id: thread_id.to_owned(),
            workspace_root: Some(workspace_root.to_string_lossy().into_owned()),
            isolation_mode: SessionIsolationMode::Strict,
            ssh_agent_access,
            capabilities: capabilities.clone(),
            policy_epoch: 1,
            grants: Vec::new(),
        };
        let policy = build_session_policy(
            config,
            thread_id,
            workspace_root,
            session_runtime_root,
            "unknown",
            &scope,
        );
        if let Some(rule) = policy.grant_deny_reason(&canonical) {
            tracing::debug!(path = %canonical.display(), rule, "skipping protected default grant");
            continue;
        }
        match policy.decide(&canonical) {
            PathDecision::Deny {
                reason: DenyReason::OutsideScope,
                ..
            } => {}
            _ => continue,
        }
        let grant_id = uuid::Uuid::now_v7().to_string();
        sqlx::query(
            "INSERT INTO proj_session_path_grants \
             (grant_id, thread_id, workspace_id, canonical_path, is_directory, access_mode, \
              scope, source, source_turn_id, policy_epoch, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, 1, ?, ?)",
        )
        .bind(&grant_id)
        .bind(thread_id)
        .bind(workspace_id)
        .bind(&canonical_text)
        .bind(i64::from(is_directory))
        .bind(access_mode.as_str())
        .bind(PathGrantScope::Session.as_str())
        .bind(PathGrantSource::HostDefault.as_str())
        .bind(now)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
