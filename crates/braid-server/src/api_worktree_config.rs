//! Project worktree configuration read/write API.
//!
//! Reads `.braid/config.toml` through the fail-safe parser and reports normalized worktree
//! bootstrap fields, setup/archive actions with their host-local trust status, warnings and
//! whether the file is editable. Writes validate paths and actions, preserve every unrelated
//! document field and comment through `toml_edit`, replace the file atomically and drop the
//! operator's trust for every action the API edited so it requires approval again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use braid_core::trust::{
    TrustStore, canonical_sha256, is_valid_env_key, parse_workspace_config, validate_action_cwd,
    validate_worktree_path, workspace_config_path,
};
use braid_protocol::domain::{
    Project, QuickActionCommand, QuickActionSummary, WorktreeSetupStartup,
};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{UpdateWorktreeConfigRequest, WorktreeConfigResponse};
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value, value};

use crate::router::ApiError;
use crate::state::ServerState;

/// Largest number of entries a worktree path list may carry.
const MAX_PATH_ENTRIES: usize = 100;
/// Largest number of action commands one list may carry.
const MAX_ACTION_COMMANDS: usize = 100;

/// Read the project's normalized worktree configuration.
pub(crate) async fn get_worktree_config(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
) -> Result<Json<WorktreeConfigResponse>, ApiError> {
    let project = require_project(&state, &project_id).await?;
    let root = require_repository_root(&project)?;
    let response = build_response(&state, &project, &root)?;
    Ok(Json(response))
}

/// Replace or patch the project's `.braid/config.toml` worktree settings.
pub(crate) async fn update_worktree_config(
    State(state): State<Arc<ServerState>>,
    UrlPath(project_id): UrlPath<String>,
    body: Result<Json<UpdateWorktreeConfigRequest>, JsonRejection>,
) -> Result<Json<WorktreeConfigResponse>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    let project = require_project(&state, &project_id).await?;
    let root = require_repository_root(&project)?;

    let copy = match body.copy.as_deref() {
        Some(entries) => Some(validate_path_list(entries, "copy")?),
        None => None,
    };
    let shared_directories = match body.shared_directories.as_deref() {
        Some(entries) => Some(validate_path_list(entries, "shared_directories")?),
        None => None,
    };
    let setup_startup = match body.setup_startup {
        Some(WorktreeSetupStartup::Wait) => Some(WorktreeSetupStartup::Wait),
        Some(WorktreeSetupStartup::Immediate) => Some(WorktreeSetupStartup::Immediate),
        Some(WorktreeSetupStartup::Unknown) => {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "setup_startup must be `wait` or `immediate`",
            ));
        }
        None => None,
    };
    let setup_actions = match body.setup_actions.as_deref() {
        Some(actions) => Some(validate_actions(&root, actions)?),
        None => None,
    };
    let archive_actions = match body.archive_actions.as_deref() {
        Some(actions) => Some(validate_actions(&root, actions)?),
        None => None,
    };

    let config_path = config_path_inside_root(&root)?;
    let previous_config = parse_workspace_config(&config_path);
    let existing = match std::fs::read_to_string(&config_path) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("workspace config could not be read: {error}"),
            ));
        }
    };
    let original_document = existing
        .clone()
        .filter(|contents| !contents.trim().is_empty());
    let mut document = match original_document.as_deref() {
        Some(contents) => contents.parse::<DocumentMut>().map_err(|error| {
            ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::InvalidState,
                format!(
                    "the existing .braid/config.toml is not valid TOML and was not overwritten: {error}"
                ),
            )
        })?,
        None => DocumentMut::new(),
    };

    if copy.is_some() || shared_directories.is_some() || setup_startup.is_some() {
        let table = ensure_worktree_table(&mut document);
        if let Some(copy) = copy {
            table.insert("copy", string_array_item(&copy));
        }
        if let Some(shared) = shared_directories {
            table.insert("shared_directories", string_array_item(&shared));
        }
        if let Some(startup) = setup_startup {
            table.insert("setup_startup", value(startup.as_str()));
        }
    }
    let setup_edited = setup_actions.is_some();
    let archive_edited = archive_actions.is_some();
    let edited_setup_ids = match setup_actions {
        Some(actions) => {
            let ids = unique_action_ids(&actions);
            write_actions(&mut document, "setup_actions", &actions);
            ids
        }
        None => Vec::new(),
    };
    let edited_archive_ids = match archive_actions {
        Some(actions) => {
            let ids = unique_action_ids(&actions);
            write_actions(&mut document, "archive_actions", &actions);
            ids
        }
        None => Vec::new(),
    };

    write_atomic(&config_path, &document.to_string())?;
    let trust = TrustStore::new(&state.trust_store_path);
    let project_root = Path::new(&project.root_path);
    if setup_edited {
        for action_id in edited_setup_ids
            .iter()
            .chain(previous_config.setup_action_ids.iter())
        {
            trust.untrust(project_root, action_id)?;
        }
    }
    if archive_edited {
        for action_id in edited_archive_ids
            .iter()
            .chain(previous_config.archive_action_ids.iter())
        {
            trust.untrust(project_root, action_id)?;
        }
    }

    let response = build_response(&state, &project, &root)?;
    Ok(Json(response))
}

async fn require_project(state: &ServerState, project_id: &str) -> Result<Project, ApiError> {
    state
        .storage
        .list_projects()
        .await?
        .into_iter()
        .find(|project| project.project_id == project_id)
        .ok_or_else(|| ApiError::not_found("project not found"))
}

fn require_repository_root(project: &Project) -> Result<PathBuf, ApiError> {
    let root = PathBuf::from(&project.root_path);
    if !root.is_dir() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "the project root directory is missing",
        ));
    }
    if !braid_git::is_repository(&root) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            "the project root is not a Git repository",
        ));
    }
    root.canonicalize().map_err(|error| {
        ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            format!("the project root is not resolvable: {error}"),
        )
    })
}

fn build_response(
    state: &ServerState,
    project: &Project,
    root: &Path,
) -> Result<WorktreeConfigResponse, ApiError> {
    let config = parse_workspace_config(&workspace_config_path(root));
    let trust = TrustStore::new(&state.trust_store_path);
    let project_root = Path::new(&project.root_path);
    let setup_actions = action_summaries(
        &trust,
        project_root,
        config.commands_by_action(&config.setup_action_ids),
    )?;
    let archive_actions = action_summaries(
        &trust,
        project_root,
        config.commands_by_action(&config.archive_action_ids),
    )?;
    let setup_startup = match config.worktree.setup_startup {
        WorktreeSetupStartup::Immediate => WorktreeSetupStartup::Immediate,
        _ => WorktreeSetupStartup::Wait,
    };
    Ok(WorktreeConfigResponse {
        project_id: project.project_id.clone(),
        copy: config.worktree.copy,
        shared_directories: config.worktree.shared_directories,
        setup_startup,
        setup_actions,
        archive_actions,
        warnings: config.warnings,
        editable: !config.parse_failed,
    })
}

fn action_summaries(
    trust: &TrustStore,
    project_root: &Path,
    groups: Vec<(String, Vec<QuickActionCommand>)>,
) -> Result<Vec<QuickActionSummary>, ApiError> {
    let mut actions = Vec::with_capacity(groups.len());
    for (action_id, commands) in groups {
        let digest = canonical_sha256(&action_id, &commands);
        let trust_status = trust.status(project_root, &action_id, &digest)?;
        actions.push(QuickActionSummary {
            title: action_id.clone(),
            description: commands
                .first()
                .map(|command| command.command.clone())
                .unwrap_or_default(),
            action_id,
            commands,
            trust: trust_status,
        });
    }
    Ok(actions)
}

fn validate_path_list(entries: &[String], field: &str) -> Result<Vec<String>, ApiError> {
    let mut normalized = Vec::new();
    for entry in entries {
        let value = validate_worktree_path(entry).map_err(|reason| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("worktree {field} entry `{entry}` is invalid: {reason}"),
            )
        })?;
        if normalized.iter().any(|existing| existing == &value) {
            continue;
        }
        if normalized.len() >= MAX_PATH_ENTRIES {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("worktree {field} may declare at most {MAX_PATH_ENTRIES} entries"),
            ));
        }
        normalized.push(value);
    }
    Ok(normalized)
}

fn validate_actions(
    root: &Path,
    actions: &[QuickActionCommand],
) -> Result<Vec<QuickActionCommand>, ApiError> {
    if actions.len() > MAX_ACTION_COMMANDS {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            format!("an action list may declare at most {MAX_ACTION_COMMANDS} commands"),
        ));
    }
    let mut normalized = Vec::with_capacity(actions.len());
    for action in actions {
        if action.action_id.trim().is_empty() {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "action_id must not be empty",
            ));
        }
        if action.command.trim().is_empty() {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("action `{}` declares no command", action.action_id),
            ));
        }
        if action.command.contains('\0') || action.args.iter().any(|arg| arg.contains('\0')) {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!("action `{}` contains a NUL byte", action.action_id),
            ));
        }
        if let Some(key) = action.env.keys().find(|key| !is_valid_env_key(key)) {
            return Err(ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!(
                    "action `{}` declares an invalid environment key `{key}`",
                    action.action_id
                ),
            ));
        }
        let cwd = if action.cwd.trim().is_empty() {
            ".".to_owned()
        } else {
            action.cwd.clone()
        };
        validate_action_cwd(root, &cwd).map_err(|warning| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                format!(
                    "action `{}` has an unusable cwd `{cwd}`: {}",
                    action.action_id, warning.message
                ),
            )
        })?;
        let mut normalized_action = action.clone();
        normalized_action.cwd = cwd;
        normalized.push(normalized_action);
    }
    Ok(normalized)
}

fn unique_action_ids(actions: &[QuickActionCommand]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for action in actions {
        if seen.insert(action.action_id.clone()) {
            ids.push(action.action_id.clone());
        }
    }
    ids
}

fn config_path_inside_root(root: &Path) -> Result<PathBuf, ApiError> {
    let braid_dir = root.join(".braid");
    match std::fs::symlink_metadata(&braid_dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::InvalidState,
                    ".braid must not be a symbolic link",
                ));
            }
            if !metadata.is_dir() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::InvalidState,
                    ".braid is not a directory",
                ));
            }
            let canonical = braid_dir.canonicalize().map_err(|error| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::InvalidState,
                    format!(".braid is not resolvable: {error}"),
                )
            })?;
            if !canonical.starts_with(root) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::InvalidState,
                    ".braid escapes the project root",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&braid_dir).map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!(".braid directory could not be created: {error}"),
                )
            })?;
            let canonical = braid_dir.canonicalize().map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!(".braid is not resolvable: {error}"),
                )
            })?;
            if !canonical.starts_with(root) {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    ErrorCode::InvalidState,
                    ".braid escapes the project root",
                ));
            }
        }
        Err(error) => {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                ErrorCode::InvalidState,
                format!(".braid could not be inspected: {error}"),
            ));
        }
    }
    let config_path = braid_dir.join("config.toml");
    if let Ok(metadata) = std::fs::symlink_metadata(&config_path)
        && metadata.file_type().is_symlink()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            ".braid/config.toml must not be a symbolic link",
        ));
    }
    Ok(config_path)
}

fn write_atomic(path: &Path, contents: &str) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("workspace config parent could not be created: {error}"),
            )
        })?;
    }
    let temp = path.with_file_name(format!("config.toml.tmp-{}", uuid::Uuid::now_v7()));
    std::fs::write(&temp, contents).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("workspace config could not be written: {error}"),
        )
    })?;
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("workspace config could not be replaced atomically: {error}"),
        ));
    }
    Ok(())
}

fn ensure_worktree_table(document: &mut DocumentMut) -> &mut Table {
    let replace = !matches!(document.get("worktree"), Some(Item::Table(_)));
    if replace {
        document.insert("worktree", Item::Table(Table::new()));
    }
    match document.get_mut("worktree") {
        Some(Item::Table(table)) => table,
        _ => unreachable!("worktree table was just installed"),
    }
}

fn string_array_item(values: &[String]) -> Item {
    let mut array = Array::new();
    for value in values {
        array.push(value.clone());
    }
    Item::Value(Value::Array(array))
}

fn write_actions(document: &mut DocumentMut, key: &str, actions: &[QuickActionCommand]) {
    document.remove(key);
    if actions.is_empty() {
        return;
    }
    let mut tables = ArrayOfTables::new();
    for action in actions {
        let mut table = Table::new();
        table.insert("action_id", value(action.action_id.clone()));
        table.insert("command", value(action.command.clone()));
        let mut args = Array::new();
        for arg in &action.args {
            args.push(arg.clone());
        }
        table.insert("args", Item::Value(Value::Array(args)));
        table.insert("cwd", value(action.cwd.clone()));
        if !action.env.is_empty() {
            let mut env = Table::new();
            for (name, env_value) in &action.env {
                env.insert(name, value(env_value.clone()));
            }
            table.insert("env", Item::Table(env));
        }
        tables.push(table);
    }
    document.insert(key, Item::ArrayOfTables(tables));
}
