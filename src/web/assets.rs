//! Static files: CSS and minimal JavaScript.

use std::path::Path;

use axum::{
    Router,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use tower_http::services::ServeDir;

use crate::{middleware, state::AppState};

pub(crate) const PREFIX: &str = "/static";

pub(crate) fn routes(directory: &Path) -> Router<AppState> {
    let files = ServeDir::new(directory).append_index_html_on_directories(false);
    Router::new()
        .nest_service(PREFIX, files)
        .route_layer(middleware!(cache))
}

/// File names carry no version, so browsers may keep a copy but must check that it
/// is current. An unchanged file costs one empty 304 response.
async fn cache(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    if response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    }
    response
}
