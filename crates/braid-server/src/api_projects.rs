//! Project, thread and turn listings plus project registration.
//!
//! Every listing goes through a parameterized `Storage` query, so a path segment is always data
//! and never part of the statement text.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use braid_core::fs_sandbox::{
    CreatableTargetError, FsSandbox, validate_project_branch, validate_project_name,
};
use braid_git::GitError;
use braid_protocol::domain::Project;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{
    CreateProjectRequest, InitProjectRequest, ProjectDefaultsResponse, ProjectsResponse,
    ThreadsResponse, TurnsResponse, UpdateProjectRequest,
};

use crate::router::ApiError;
use crate::state::ServerState;

/// Branch a new project starts on when the request names none.
const DEFAULT_PROJECT_BRANCH: &str = "main";

/// Row count answered by the recent-thread listing when the caller names no `limit`.
const DEFAULT_RECENT_THREADS: i64 = 8;

/// Smallest row count the recent-thread listing will read.
const MIN_RECENT_THREADS: i64 = 1;

/// Largest row count the recent-thread listing will read.
const MAX_RECENT_THREADS: i64 = 20;

/// Largest row count one turn listing page will read.
const MAX_TURNS_PAGE: i64 = 200;

/// List every registered project.
pub(crate) async fn list_projects(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ProjectsResponse>, ApiError> {
    let projects = state.storage.list_projects().await?;
    Ok(Json(ProjectsResponse { projects }))
}

/// Return the hidden "No Project" scratch space when it exists.
pub(crate) async fn get_no_project(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<Project>, ApiError> {
    state
        .storage
        .get_no_project_space()
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::not_found("the No Project space has not been created"))
}

/// Ensure the hidden "No Project" scratch space and return it.
///
/// The host data directory's `loose` folder is the hidden root, so the space never depends on the
/// operator's home directory or falls back to a folder beside it.
pub(crate) async fn create_no_project(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<Project>, ApiError> {
    let project = state.storage.ensure_no_project_space().await?;
    Ok(Json(project))
}

/// Register a project, defaulting its branch to `main` when none was supplied.
///
/// The root must be a directory the directory browser could reach: absolute, free of `..`, and
/// canonically inside an allowed project root but not inside the host data directory. The stored
/// path is canonical, so a directory registered through a symlink still conflicts with a direct
/// registration of the same directory.
pub(crate) async fn create_project(
    State(state): State<Arc<ServerState>>,
    Json(body): Json<CreateProjectRequest>,
) -> Result<Json<Project>, ApiError> {
    let name = body.name.trim();
    if name.is_empty() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "name is required",
        ));
    }
    if body.root_path.trim().is_empty() {
        return Err(ApiError::bad_request(
            ErrorCode::ValidationFailed,
            "root_path is required",
        ));
    }
    let root_path = resolve_project_root(&state, body.root_path.trim())?;
    let branch = if !body.default_branch.trim().is_empty() {
        body.default_branch.trim().to_owned()
    } else {
        let root = root_path.clone();
        let detected =
            tokio::task::spawn_blocking(move || braid_git::repository_default_branch(&root))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
        detected.unwrap_or_else(|| DEFAULT_PROJECT_BRANCH.to_owned())
    };
    let project = state
        .storage
        .create_project(name, &root_path.to_string_lossy(), &branch)
        .await?;
    Ok(Json(project))
}

/// Report the directory new projects are created under, or `null` when none is derivable.
pub(crate) async fn project_defaults(
    State(state): State<Arc<ServerState>>,
) -> Json<ProjectDefaultsResponse> {
    Json(ProjectDefaultsResponse {
        default_projects_dir: state
            .default_projects_dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned()),
    })
}

/// Initialize a new local Git repository and register it as a project.
///
/// The name must be one directory segment and the branch one Git branch name, a missing parent
/// falls back to the advertised default projects directory, and both the parent and the final
/// target must stay inside the allowed project roots and outside the host data directory. A request
/// that fails validation, confinement or existing-target rules touches no filesystem entry; a
/// failure after `<parent>/<name>` was created removes exactly that subtree and persists no row.
pub(crate) async fn init_project(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<InitProjectRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Project>), ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;

    validate_project_name(&body.name).map_err(creatable_target_error)?;
    let branch = match body.default_branch.as_deref() {
        None => DEFAULT_PROJECT_BRANCH,
        Some(branch) => {
            validate_project_branch(branch).map_err(creatable_target_error)?;
            branch
        }
    };
    let parent = match body.parent_dir.as_deref() {
        Some(parent) => PathBuf::from(parent),
        None => state.default_projects_dir.clone().ok_or_else(|| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "parent_dir is required because this host has no default projects directory",
            )
        })?,
    };

    let sandbox = FsSandbox::new(state.allowed_project_roots.clone());
    let target = sandbox
        .resolve_creatable_target(&parent, &body.name, &state.data_dir)
        .map_err(creatable_target_error)?;

    let created = tokio::task::spawn_blocking({
        let target = target.clone();
        let branch = branch.to_owned();
        move || {
            std::fs::create_dir_all(&target).map_err(GitError::from)?;
            braid_git::init_repository(&target, &branch)
        }
    })
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "project initialization did not complete",
        )
    })?;
    if created.is_err() {
        remove_created_target(&state, &target).await;
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "git initialization failed",
        ));
    }

    let canonical = match std::fs::canonicalize(&target) {
        Ok(canonical) => canonical,
        Err(error) => {
            remove_created_target(&state, &target).await;
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("the new project directory could not be resolved: {error}"),
            ));
        }
    };
    let project = state
        .storage
        .create_project(&body.name, &canonical.to_string_lossy(), branch)
        .await;
    match project {
        Ok(project) => Ok((StatusCode::CREATED, Json(project))),
        Err(error) => {
            remove_created_target(&state, &target).await;
            Err(error.into())
        }
    }
}

/// Remove the subtree a refused init created, unless a registered project already owns that root.
///
/// `create_dir_all` only runs after the target was absent, so an existing row can own the directory
/// only when a concurrent or earlier registration shares the canonical root. Deleting it would
/// destroy registered project content, so the canonical target is compared with every stored root
/// (by its recorded text and by its current canonical form) and the removal is skipped on a match.
/// A target that cannot be canonicalized has nothing safely comparable to delete, so it is left in
/// place as well.
async fn remove_created_target(state: &ServerState, target: &std::path::Path) {
    let Ok(canonical) = std::fs::canonicalize(target) else {
        return;
    };
    let Ok(projects) = state.storage.list_projects().await else {
        return;
    };
    let canonical_text = canonical.to_string_lossy();
    let owned = projects.iter().any(|project| {
        project.root_path == canonical_text.as_ref()
            || std::fs::canonicalize(&project.root_path).is_ok_and(|root| root == canonical)
    });
    if !owned {
        let _ = std::fs::remove_dir_all(target);
    }
}

/// Map a creatable-target refusal onto the canonical status and code for project initialization.
fn creatable_target_error(error: CreatableTargetError) -> ApiError {
    match error {
        CreatableTargetError::InvalidName(message)
        | CreatableTargetError::InvalidBranch(message) => {
            ApiError::bad_request(ErrorCode::ValidationFailed, message)
        }
        CreatableTargetError::Forbidden | CreatableTargetError::HiddenName => ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            error.to_string(),
        ),
        CreatableTargetError::Exists => ApiError::new(
            StatusCode::CONFLICT,
            ErrorCode::InvalidState,
            error.to_string(),
        ),
        CreatableTargetError::Io(error) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("project directory could not be resolved: {error}"),
        ),
    }
}

/// Validate a project root against the directory-listing sandbox and the host data directory.
fn resolve_project_root(state: &ServerState, requested: &str) -> Result<PathBuf, ApiError> {
    let sandbox = FsSandbox::new(state.allowed_project_roots.clone());
    let canonical = sandbox.resolve_directory(requested)?;
    if let Ok(data_dir) = std::fs::canonicalize(&state.data_dir)
        && canonical.starts_with(&data_dir)
    {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "a project root must not live inside the host data directory",
        ));
    }
    Ok(canonical)
}

/// Update one project's durable settings.
///
/// An absent field leaves the stored value untouched, so an empty body is an idempotent read of
/// the current projection. A body that is not valid JSON or carries a wrong value type is a
/// validation failure rather than a parse error leaking the extractor's own text.
pub(crate) async fn update_project(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
    body: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<Json<Project>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    match body.auto_worktree {
        Some(auto_worktree) => {
            let project = state
                .storage
                .set_project_auto_worktree(&project_id, auto_worktree)
                .await?;
            Ok(Json(project))
        }
        None => {
            let project = state
                .storage
                .list_projects()
                .await?
                .into_iter()
                .find(|project| project.project_id == project_id)
                .ok_or_else(|| ApiError::not_found("project not found"))?;
            Ok(Json(project))
        }
    }
}

/// List the threads of one project.
///
/// An absent identifier that could name a stored project is reported as not found, so a mistyped
/// or stale identifier is distinguishable from a project that simply has no threads yet. The
/// existence check reads the project directly, so the hidden "No Project" space answers with its
/// own (possibly empty) thread list instead of a `404`. A path segment outside the identifier
/// alphabet cannot be a project identifier, so it addresses nothing and is answered with an empty
/// listing.
pub(crate) async fn list_threads(
    State(state): State<Arc<ServerState>>,
    Path(project_id): Path<String>,
) -> Result<Json<ThreadsResponse>, ApiError> {
    let known = state.storage.get_project(&project_id).await?.is_some();
    if !known && is_project_identifier(&project_id) {
        return Err(ApiError::not_found("project not found"));
    }
    let threads = state.storage.list_threads(&project_id).await?;
    Ok(Json(ThreadsResponse { threads }))
}

/// List the most recently updated threads across every project.
///
/// The answer is bounded: an absent `limit` returns the default page size, and a supplied value is
/// clamped into the supported range, so a caller can request neither an unbounded read nor an empty
/// page. A value that is not an integer is a validation failure; the response reuses the existing
/// thread listing shape rather than a bespoke type.
pub(crate) async fn list_recent_threads(
    State(state): State<Arc<ServerState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<ThreadsResponse>, ApiError> {
    let limit = match params.get("limit") {
        None => DEFAULT_RECENT_THREADS,
        Some(raw) => {
            let parsed = raw.trim().parse::<i64>().map_err(|_| {
                ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be an integer")
            })?;
            parsed.clamp(MIN_RECENT_THREADS, MAX_RECENT_THREADS)
        }
    };
    let threads = state.storage.list_recent_threads(limit).await?;
    Ok(Json(ThreadsResponse { threads }))
}

/// List every archived thread across each project, newest archived first.
///
/// Archiving is an explicit separate listing: the ordinary project and recent-thread listings never
/// return an archived row, so this route is the only way to discover one.
pub(crate) async fn list_archived_threads(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ThreadsResponse>, ApiError> {
    let threads = state.storage.list_archived_threads().await?;
    Ok(Json(ThreadsResponse { threads }))
}

/// Whether `value` has the URL-safe token shape a stored project identifier uses.
fn is_project_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// List the turns of one thread.
///
/// Without query parameters the complete ascending history is returned, preserving the legacy
/// behavior. `limit` keeps the newest turns in the page (clamped to `1..=200`); `before_ordinal`
/// restricts the page to turns older than the given ordinal so a client can walk backward through
/// history. Both may be combined for older-page reads.
pub(crate) async fn list_turns(
    State(state): State<Arc<ServerState>>,
    Path(thread_id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<TurnsResponse>, ApiError> {
    let before_ordinal = match params.get("before_ordinal") {
        None => None,
        Some(raw) => Some(raw.trim().parse::<i64>().map_err(|_| {
            ApiError::bad_request(
                ErrorCode::ValidationFailed,
                "before_ordinal must be an integer",
            )
        })?),
    };
    let limit = match params.get("limit") {
        None => None,
        Some(raw) => {
            let parsed = raw.trim().parse::<i64>().map_err(|_| {
                ApiError::bad_request(ErrorCode::ValidationFailed, "limit must be an integer")
            })?;
            Some(parsed.clamp(1, MAX_TURNS_PAGE) as u32)
        }
    };
    let turns = state
        .storage
        .list_turns_page(&thread_id, before_ordinal, limit)
        .await?;
    Ok(Json(TurnsResponse { turns }))
}
