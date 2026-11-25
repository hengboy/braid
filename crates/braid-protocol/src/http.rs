//! HTTP request and response bodies for the `/api/*` data plane.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::domain::{Project, Thread, Turn};
use crate::error::ErrorCode;

/// Liveness and compatibility summary returned by `GET /api/health`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub protocol_version: u32,
    pub host_id: String,
}

/// One-time pairing code redemption request.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PairRequest {
    pub pairing_code: String,
    pub device_name: String,
}

/// Device token minted by a successful pairing.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct PairResponse {
    pub token: String,
    pub token_id: String,
    pub device_name: String,
}

/// Public metadata about one persisted device token.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AuthTokenInfo {
    pub token_id: String,
    pub device_name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

/// Device token listing returned by `GET /api/auth/tokens`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct AuthTokensResponse {
    pub tokens: Vec<AuthTokenInfo>,
}

/// Acknowledgement returned by `POST /api/auth/logout`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct LogoutResponse {
    pub ok: bool,
}

/// Request body for registering a local project.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct CreateProjectRequest {
    pub name: String,
    pub root_path: String,
    pub default_branch: String,
}

/// Project listing returned by `GET /api/projects`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ProjectsResponse {
    pub projects: Vec<Project>,
}

/// Thread listing returned by `GET /api/projects/:id/threads`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ThreadsResponse {
    pub threads: Vec<Thread>,
}

/// Turn listing returned by `GET /api/threads/:id/turns`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct TurnsResponse {
    pub turns: Vec<Turn>,
}

/// The structured error body used by every HTTP endpoint.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default, TS)]
#[serde(default)]
#[ts(export_to = "../../packages/protocol-ts/src/http.d.ts")]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    pub detail: Option<String>,
}
