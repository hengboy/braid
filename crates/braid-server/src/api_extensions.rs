//! Read-only listing of the skills and commands one agent loads for a project.
//!
//! The route names a registered project and a provider; discovery itself lives in
//! `braid_adapters::extensions` because the directory map and invocation syntax are provider
//! knowledge. User-scoped directories are read from the host's home directory, so a remote client
//! sees the files the agent will actually load on this machine.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use braid_adapters::extensions::list_agent_extensions;
use braid_core::storage::default_home_directory;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{AgentExtensionEntry, AgentExtensionKind, AgentExtensionList};

use crate::router::ApiError;
use crate::state::ServerState;

/// Query parameter naming the agent whose extensions are listed.
const PROVIDER_PARAM: &str = "provider";

/// Serve the skills and commands available to one provider in one project.
pub(crate) async fn list(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<AgentExtensionList>, ApiError> {
    let provider = query
        .get(PROVIDER_PARAM)
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::bad_request(ErrorCode::ValidationFailed, "provider is required"))?
        .to_owned();
    let project = state
        .storage
        .get_project(&project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("project not found"))?;
    let root = PathBuf::from(project.root_path);
    let home = default_home_directory();
    let disk_provider = provider.clone();
    let list = tokio::task::spawn_blocking(move || {
        list_agent_extensions(&disk_provider, Some(&root), home.as_deref())
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "agent extension listing failed",
        )
    })?;
    let protocol_extensions = state
        .providers
        .get(&provider)
        .map(|adapter| adapter.agent_extensions())
        .unwrap_or_default();
    Ok(Json(merge_extensions(list, protocol_extensions)))
}

/// Merges protocol-discovered extensions over the disk-scanned list.
///
/// A protocol entry replaces a same-kind, same-name disk entry so dynamic commands stay visible,
/// and either source makes the result supported. Ordering matches disk discovery: skills first,
/// then by name.
fn merge_extensions(
    disk: AgentExtensionList,
    protocol: Vec<AgentExtensionEntry>,
) -> AgentExtensionList {
    if protocol.is_empty() {
        return disk;
    }
    let mut entries: HashMap<(AgentExtensionKind, String), AgentExtensionEntry> = disk
        .extensions
        .into_iter()
        .map(|entry| ((entry.kind, entry.name.clone()), entry))
        .collect();
    for entry in protocol {
        entries.insert((entry.kind, entry.name.clone()), entry);
    }
    let mut extensions: Vec<AgentExtensionEntry> = entries.into_values().collect();
    extensions.sort_by(|left, right| {
        kind_rank(left.kind)
            .cmp(&kind_rank(right.kind))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
    AgentExtensionList {
        extensions,
        supported: true,
    }
}

/// Sort key that keeps skills ahead of commands.
fn kind_rank(kind: AgentExtensionKind) -> u8 {
    match kind {
        AgentExtensionKind::Skill => 0,
        _ => 1,
    }
}
