//! Bounds the number of requests handled at once.

use std::sync::Arc;

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use tokio::sync::Semaphore;

use crate::error::{AppError, AppResult};

pub(crate) const MAX_CONCURRENT_REQUESTS: usize = 100;

/// Refuses work over the limit at once: queueing it would only use more memory.
pub(crate) async fn limit(
    State(slots): State<Arc<Semaphore>>,
    request: Request,
    next: Next,
) -> AppResult<Response> {
    let Ok(_slot) = slots.try_acquire() else {
        return Err(AppError::Overloaded {
            limit: MAX_CONCURRENT_REQUESTS,
        });
    };
    Ok(next.run(request).await)
}

#[cfg(test)]
mod tests {
    use axum::{Router, body::Body, http::StatusCode, routing::get};
    use tower::ServiceExt;

    use super::*;
    use crate::middleware;

    #[tokio::test]
    async fn refuses_requests_over_the_limit_and_frees_slots() -> Result<(), axum::http::Error> {
        let slots = Arc::new(Semaphore::new(1));
        let app = Router::new()
            .route("/", get(StatusCode::OK))
            .route_layer(middleware!(slots.clone(), limit));
        let status = async || {
            let request = Request::get("/").body(Body::empty())?;
            let Ok(response) = app.clone().oneshot(request).await;
            Ok::<_, axum::http::Error>(response.status())
        };

        assert_eq!(status().await?, StatusCode::OK);
        assert_eq!(status().await?, StatusCode::OK);
        let _taken = slots.try_acquire();
        assert_eq!(status().await?, StatusCode::SERVICE_UNAVAILABLE);
        Ok(())
    }
}
