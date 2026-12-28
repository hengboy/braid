//! Trailing-period usage aggregation across Main Session turns and Agent Team workers.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use braid_protocol::error::ErrorCode;
use braid_protocol::http::UsageSummary;

use crate::router::ApiError;
use crate::state::ServerState;

/// Period answered when the caller names no `days`.
const DEFAULT_USAGE_DAYS: i64 = 7;

/// Report token and cost usage for the trailing `days` period, split by source and agent.
///
/// Storage clamps the period into `1..=365`, and a non-numeric value is a validation failure rather
/// than an implicit default so a mistyped period never silently shows another window.
pub(crate) async fn usage(
    State(state): State<Arc<ServerState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<UsageSummary>, ApiError> {
    let days = match params.get("days") {
        None => DEFAULT_USAGE_DAYS,
        Some(raw) => raw.trim().parse::<i64>().map_err(|_| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "days must be an integer")
        })?,
    };
    let summary = state.storage.usage_summary(days).await?;
    Ok(Json(summary))
}
