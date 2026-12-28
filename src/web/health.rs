//! Liveness and readiness checks.

use axum::{Router, extract::State, routing::get};

use crate::{
    error::{AppError, AppResult},
    state::AppState,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
}

async fn live() -> &'static str {
    "ok"
}

/// Checks that the database can be read. The reason for a failure is only logged.
async fn ready(State(state): State<AppState>) -> AppResult<&'static str> {
    state.database.check().await.map_err(AppError::NotReady)?;
    Ok("ok")
}
