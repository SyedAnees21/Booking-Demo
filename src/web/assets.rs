//! Files that are built into the binary.

use {
    crate::state::AppState,
    axum::{
        Router,
        http::header::{CACHE_CONTROL, CONTENT_TYPE},
        response::IntoResponse,
        routing::get,
    },
};

pub fn routes() -> Router<AppState> {
    Router::new().route("/static/app.css", get(stylesheet))
}

async fn stylesheet() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/css; charset=utf-8"),
            (CACHE_CONTROL, "public, max-age=300"),
        ],
        include_str!("../../static/app.css"),
    )
}
