//! Official-plan provider quota reads for the local embedded host.
//!
//! Only a local embedded host may read locally authenticated CLI quotas; a remote headless host
//! answers not found. Requests are delegated to the injected quota service, which owns caching,
//! automatic refresh scheduling and failure backoff; manual reads bypass them.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use braid_adapters::quota::{QuotaProvider, QuotaReadMode};
use braid_protocol::error::ErrorCode;
use braid_protocol::host::HostKind;
use braid_protocol::http::{ProviderQuotaRefreshRequest, ProviderQuotasResponse};

use crate::router::ApiError;
use crate::state::ServerState;

fn require_local(state: &ServerState) -> Result<(), ApiError> {
    if state.config.host_kind != HostKind::LocalEmbedded {
        return Err(ApiError::not_found(
            "provider quotas are only available on the local host",
        ));
    }
    Ok(())
}

/// Return cached official-plan quota snapshots, refreshing providers whose schedule is due.
pub(crate) async fn get_provider_quotas(
    State(state): State<Arc<ServerState>>,
) -> Result<Json<ProviderQuotasResponse>, ApiError> {
    require_local(&state)?;
    Ok(Json(
        state.provider_quotas.read(QuotaReadMode::Automatic).await,
    ))
}

/// Manually refresh one provider, or every provider when `provider_id` is absent.
pub(crate) async fn refresh_provider_quotas(
    State(state): State<Arc<ServerState>>,
    body: Result<Json<ProviderQuotaRefreshRequest>, JsonRejection>,
) -> Result<Json<ProviderQuotasResponse>, ApiError> {
    require_local(&state)?;
    let Json(request) = body.map_err(|rejection| {
        ApiError::bad_request(ErrorCode::ValidationFailed, rejection.body_text())
    })?;
    let provider = match request.provider_id.as_deref() {
        None => None,
        Some(id) => Some(QuotaProvider::from_id(id).ok_or_else(|| {
            ApiError::bad_request(ErrorCode::ValidationFailed, "unknown provider_id")
        })?),
    };
    Ok(Json(
        state
            .provider_quotas
            .read(QuotaReadMode::Manual(provider))
            .await,
    ))
}
