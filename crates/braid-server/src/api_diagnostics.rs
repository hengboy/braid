//! Redacted diagnostics export for support requests.
//!
//! The bundle is offered as a download because it is meant to be attached to an issue rather than
//! read in the workbench. Everything it carries is collected and redacted by
//! [`braid_core::diagnostics`]; the transport only supplies the host descriptor and the host's own
//! start time so the reported uptime is measured from the running listener.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use braid_protocol::http::DiagnosticsBundle;

use crate::router::ApiError;
use crate::state::ServerState;
use crate::ws_rpc;

/// File name suggested for a downloaded bundle.
const ATTACHMENT: &str = "attachment; filename=\"braid-diagnostics.json\"";

/// Collect and return the redacted diagnostics bundle of this host.
pub(crate) async fn export(State(state): State<Arc<ServerState>>) -> Result<Response, ApiError> {
    let bundle = braid_core::diagnostics::collect(
        &state.data_dir,
        ws_rpc::host_descriptor(&state),
        &state.storage,
        state.started_at_ms,
    )
    .await?;
    Ok(attachment(bundle))
}

/// Render the bundle as a JSON download.
fn attachment(bundle: DiagnosticsBundle) -> Response {
    let mut response = Json(bundle).into_response();
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(ATTACHMENT),
    );
    response
}
