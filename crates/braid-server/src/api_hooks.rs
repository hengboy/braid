//! Host-level session hook configuration read and hot-reload API.
//!
//! `<data dir>/hooks.toml` stays the single source of truth and the running runtime's shared
//! [`braid_core::runtime::hooks::HookRegistry`] stays the single active copy. Every authenticated
//! client may read the active configuration with `GET /api/hooks`; only the local embedded host may
//! edit commands through `PUT /api/hooks` or re-read an operator-edited file through
//! `POST /api/hooks/reload`. A remote headless host answers `403 forbidden` and never writes or
//! replaces anything. Every candidate is validated with the same fail-closed `parse_hooks` rules as
//! startup before the file is replaced atomically and the active specs are swapped.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use braid_core::runtime::hooks::{HookCwd, HookSpec};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::HostKind;
use serde::{Deserialize, Serialize};

use crate::router::ApiError;
use crate::state::ServerState;

/// One serialized active hook entry shown by the configuration API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HookConfigEntry {
    pub id: String,
    pub event: String,
    pub when: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub timeout_secs: u64,
    pub enabled: bool,
}

/// Active hook configuration and whether this host may edit it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HooksConfigResponse {
    pub editable: bool,
    pub hooks: Vec<HookConfigEntry>,
}

/// Candidate `<data dir>/hooks.toml` document a local embedded host wants to apply.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct UpdateHooksConfigRequest {
    pub contents: String,
}

/// Read the currently active hook specs, never the possibly invalid file on disk.
pub(crate) async fn get_hooks(State(state): State<Arc<ServerState>>) -> Json<HooksConfigResponse> {
    Json(response(&state, state.runtime.hook_specs()))
}

/// Validate a candidate document, write it atomically and activate its specs.
///
/// Only the local embedded host may edit hook commands. A remote or non-local host is refused
/// before the body is parsed, so it can neither write the file nor replace active specs.
pub(crate) async fn update_hooks(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<UpdateHooksConfigRequest>, JsonRejection>,
) -> Result<Json<HooksConfigResponse>, ApiError> {
    require_local_embedded(&state)?;
    let Json(request) = body.map_err(ApiError::from_json_rejection)?;
    let specs = state.runtime.write_hooks_and_reload(&request.contents)?;
    Ok(Json(response(&state, specs)))
}

/// Re-read `<data dir>/hooks.toml` after an out-of-band edit, validate it and activate its specs.
///
/// Only the local embedded host may run a reload. A parse or validation failure keeps the previous
/// active specs even though the file on disk was edited.
pub(crate) async fn reload_hooks(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<HooksConfigResponse>, ApiError> {
    require_local_embedded(&state)?;
    let specs = state.runtime.reload_hooks_from_file()?;
    Ok(Json(response(&state, specs)))
}

fn require_local_embedded(state: &ServerState) -> Result<(), ApiError> {
    if state.config.host_kind != HostKind::LocalEmbedded {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "hook configuration can only be edited on the local embedded host",
        ));
    }
    Ok(())
}

fn response(state: &ServerState, specs: Vec<HookSpec>) -> HooksConfigResponse {
    HooksConfigResponse {
        editable: state.config.host_kind == HostKind::LocalEmbedded,
        hooks: specs.iter().map(entry).collect(),
    }
}

fn entry(spec: &HookSpec) -> HookConfigEntry {
    HookConfigEntry {
        id: spec.id.clone(),
        event: spec.event.as_str(),
        when: spec.when.describe(),
        command: spec.command.clone(),
        args: spec.args.clone(),
        cwd: cwd_label(&spec.cwd),
        timeout_secs: spec.timeout.as_secs(),
        enabled: spec.enabled,
    }
}

fn cwd_label(cwd: &HookCwd) -> String {
    match cwd {
        HookCwd::Host => "host".to_owned(),
        HookCwd::Thread => "thread".to_owned(),
        HookCwd::Path(path) => path.to_string_lossy().into_owned(),
    }
}
