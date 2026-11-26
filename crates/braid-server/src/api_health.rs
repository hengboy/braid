//! Public liveness endpoint.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use braid_protocol::PROTOCOL_VERSION;
use braid_protocol::http::HealthResponse;

use crate::state::ServerState;

/// Report liveness, build version, wire protocol and host identity without authentication.
pub async fn health(State(state): State<Arc<ServerState>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        host_id: state.identity.host_id.clone(),
    })
}
