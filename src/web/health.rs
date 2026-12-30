//! Tells a monitor whether the server can work.

use {
    super::error::KeepBody,
    crate::{error::AppError, state::AppState},
    axum::{
        Extension,
        Router,
        extract::State,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::get,
    },
};

pub fn routes() -> Router<AppState> {
    Router::new().route("/health", get(health))
}

async fn health(State(state): State<AppState>) -> Response {
    match state.check_ready().await {
        Ok(()) => "ok".into_response(),
        Err(error) => {
            AppError::from(error).log();
            let status = StatusCode::SERVICE_UNAVAILABLE;
            (status, Extension(KeepBody), "unavailable").into_response()
        }
    }
}
