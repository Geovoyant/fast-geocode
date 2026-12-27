use axum::{extract::State, http::StatusCode};

use crate::http::server::AppState;

/// Check liveness
///
/// Returns `200` while the server is running. The server answers nothing until
/// the Pack is loaded. The body is empty.
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "Operations",
    responses((status = 200, description = "The server is running.")),
)]
pub(crate) async fn healthz() -> StatusCode {
    StatusCode::OK
}

/// Check readiness
///
/// Returns `200` once the Pack is loaded. Before that a probe waits or cannot
/// connect. The body is empty.
#[utoipa::path(
    get,
    path = "/readyz",
    tag = "Operations",
    responses(
        (status = 200, description = "The Pack is loaded."),
        (status = 503, description = "The Pack is not loaded yet."),
    ),
)]
pub(crate) async fn readyz(State(state): State<AppState>) -> StatusCode {
    if state.is_ready() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
