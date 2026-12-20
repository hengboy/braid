//! Local CLI control channel toggle and Braid skill status/install endpoints.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::{HeaderMap, StatusCode, header};
use braid_protocol::BRAID_SKILL_MD;
use braid_protocol::error::ErrorCode;
use braid_protocol::http::{BraidSkillTarget, CliControlStatus, UpdateCliControlRequest};
use serde::{Deserialize, Serialize};

use crate::router::ApiError;
use crate::state::ServerState;

const CONTROL_FILE: &str = "cli-control.json";
const CONTROL_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ControlDescriptor {
    version: u32,
    url: String,
    token: String,
    token_id: String,
}

fn control_path(state: &ServerState) -> PathBuf {
    state.data_dir.join(CONTROL_FILE)
}

fn read_control(state: &ServerState) -> Option<ControlDescriptor> {
    let text = std::fs::read_to_string(control_path(state)).ok()?;
    let descriptor: ControlDescriptor = serde_json::from_str(&text).ok()?;
    (descriptor.version == CONTROL_VERSION).then_some(descriptor)
}

fn skill_targets() -> Vec<(&'static str, PathBuf)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    vec![
        ("claude", home.join(".claude/skills/braid/SKILL.md")),
        ("codex", home.join(".agents/skills/braid/SKILL.md")),
        (
            "opencode",
            home.join(".config/opencode/skills/braid/SKILL.md"),
        ),
    ]
}

fn skill_status() -> Vec<BraidSkillTarget> {
    skill_targets()
        .into_iter()
        .map(|(target, path)| {
            let installed = path.is_file();
            let up_to_date = installed
                && std::fs::read_to_string(&path)
                    .map(|text| text == BRAID_SKILL_MD)
                    .unwrap_or(false);
            BraidSkillTarget {
                target: target.to_owned(),
                path: path.to_string_lossy().into_owned(),
                installed,
                up_to_date,
            }
        })
        .collect()
}

fn status_response(state: &ServerState) -> CliControlStatus {
    let descriptor = read_control(state);
    CliControlStatus {
        available: true,
        enabled: descriptor.is_some(),
        url: descriptor.map(|entry| entry.url),
        skill_targets: skill_status(),
    }
}

fn host_base_url(headers: &HeaderMap) -> Result<String, ApiError> {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.contains('/') && !value.contains(' '))
        .ok_or_else(|| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "Host header is required")
        })?;
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("https"));
    Ok(format!(
        "{}://{host}",
        if secure { "https" } else { "http" }
    ))
}

fn write_control(path: &Path, descriptor: &ControlDescriptor) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("create data directory: {error}"),
            )
        })?;
    }
    let bytes = serde_json::to_vec(descriptor).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("serialize CLI control descriptor: {error}"),
        )
    })?;
    let temporary = path.with_extension(format!("json.tmp-{}", uuid::Uuid::now_v7()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| -> std::io::Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            format!("write CLI control descriptor: {error}"),
        ));
    }
    Ok(())
}

pub(crate) async fn get_cli_control(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<CliControlStatus>, ApiError> {
    Ok(Json(status_response(&state)))
}

pub(crate) async fn update_cli_control(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    body: Result<Json<UpdateCliControlRequest>, JsonRejection>,
) -> Result<Json<CliControlStatus>, ApiError> {
    let Json(body) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    let path = control_path(&state);
    if !body.enabled {
        if let Some(descriptor) = read_control(&state) {
            match state.tokens.revoke(&descriptor.token_id).await {
                Ok(()) | Err(braid_core::error::CoreError::NotFound) => {}
                Err(error) => return Err(error.into()),
            }
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!("remove CLI control descriptor: {error}"),
                ));
            }
        }
        return Ok(Json(status_response(&state)));
    }
    let url = host_base_url(&headers)?;
    let descriptor = match read_control(&state) {
        Some(existing) => {
            let updated = ControlDescriptor { url, ..existing };
            write_control(&path, &updated)?;
            updated
        }
        None => {
            let (token, info) = state.tokens.issue_device_token("braid-cli-local").await?;
            let descriptor = ControlDescriptor {
                version: CONTROL_VERSION,
                url,
                token,
                token_id: info.token_id,
            };
            if let Err(error) = write_control(&path, &descriptor) {
                let _ = state.tokens.revoke(&descriptor.token_id).await;
                return Err(error);
            }
            descriptor
        }
    };
    let _ = descriptor;
    Ok(Json(status_response(&state)))
}

pub(crate) async fn get_braid_skill(
    State(state): State<Arc<ServerState>>,
) -> Json<CliControlStatus> {
    Json(status_response(&state))
}

pub(crate) async fn install_braid_skill(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<CliControlStatus>, ApiError> {
    for (_, path) in skill_targets() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    format!("create skill directory: {error}"),
                )
            })?;
        }
        std::fs::write(&path, BRAID_SKILL_MD).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                format!("write Braid skill: {error}"),
            )
        })?;
    }
    Ok(Json(status_response(&state)))
}
