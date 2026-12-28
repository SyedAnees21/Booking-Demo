//! The root router: every feature's routes plus the middleware they share.

use std::{sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use tokio::sync::Semaphore;
use tower_http::{
    catch_panic::CatchPanicLayer, limit::RequestBodyLimitLayer, timeout::TimeoutLayer,
};

use crate::{
    middleware,
    state::AppState,
    web::{
        assets, health, home,
        middleware::{concurrency, error_page, panic, request, security_headers},
        observability,
    },
};

const MAX_BODY_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    let features = Router::new()
        .merge(home::routes())
        .merge(assets::routes(&state.config.static_dir));
    let features = if state.config.metrics_enabled {
        features.merge(observability::routes())
    } else {
        features
    };

    // Health checks are merged after the concurrency limit so that a busy server
    // is not mistaken for a dead one.
    let routes = features
        .route_layer(middleware!(
            Arc::new(Semaphore::new(concurrency::MAX_CONCURRENT_REQUESTS)),
            concurrency::limit
        ))
        .merge(health::routes());

    with_shared_middleware(routes, &state).with_state(state)
}

/// The last layer added runs first. From the outside in:
///
/// 1. `request::trace`: request ID, span, metrics. First, so everything is correlated.
/// 2. `security_headers::apply`: covers every response, including errors.
/// 3. `error_page::render`: gives errors from all layers below the same safe page.
/// 4. panic handling, then the timeout, then the body limit.
fn with_shared_middleware(routes: Router<AppState>, state: &AppState) -> Router<AppState> {
    routes
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CatchPanicLayer::custom(panic::respond))
        .layer(middleware!(error_page::render))
        .layer(middleware!(state.clone(), security_headers::apply))
        .layer(middleware!(state.metrics.clone(), request::trace))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, Bytes, to_bytes},
        http::{Request, header},
        response::Response,
        routing::{get, post},
    };
    use tower::ServiceExt;

    use super::*;
    use crate::{
        config::Config,
        domain::id::{MemberId, SessionId},
        error::{AppError, BookingError},
        infrastructure::{database::Database, telemetry::metrics::Metrics},
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn panics() -> StatusCode {
        panic!("secret detail")
    }

    /// Sends one request to throwaway routes behind the real shared middleware.
    async fn send(request: Request<Body>) -> Result<Response, Box<dyn std::error::Error>> {
        let directory = std::env::temp_dir().join(format!("gym-router-{}", nanoid::nanoid!()));
        let database = Database::create(&directory.join("gym.db")).await?;
        let state = AppState::new(
            Config::from_lookup(|_| None)?,
            database.clone(),
            Metrics::new()?,
        );
        let routes = Router::new()
            .route("/panic", get(panics))
            .route("/echo", post(|body: Bytes| async move { body }))
            .route("/slow", get(std::future::pending::<StatusCode>))
            .route(
                "/full",
                get(async || AppError::Booking {
                    member: MemberId::new(7341),
                    session: SessionId::new(7341),
                    reason: BookingError::SessionFull {
                        confirmed: 7341,
                        capacity: 7341,
                    },
                }),
            );
        let app = with_shared_middleware(routes, &state).with_state(state);

        // Virtual time: a request that only waits reaches its timeout at once.
        tokio::time::pause();
        let response = app.oneshot(request).await?;
        tokio::time::resume();
        database.close().await;
        std::fs::remove_dir_all(directory)?;
        Ok(response)
    }

    async fn text(response: Response) -> Result<String, Box<dyn std::error::Error>> {
        let body = to_bytes(response.into_body(), MAX_BODY_BYTES).await?;
        Ok(String::from_utf8(body.to_vec())?)
    }

    #[tokio::test]
    async fn a_panic_becomes_a_safe_error_page() -> TestResult {
        let response = send(Request::get("/panic").body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.headers().contains_key("x-request-id"));
        assert!(!text(response).await?.contains("secret detail"));
        Ok(())
    }

    #[tokio::test]
    async fn a_refusal_is_explained_without_its_details() -> TestResult {
        let response = send(Request::get("/full").body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let page = text(response).await?;
        assert!(page.contains("This class is full."), "{page}");
        assert!(!page.contains("7341"), "{page}");
        Ok(())
    }

    #[tokio::test]
    async fn bodies_are_limited_with_or_without_a_declared_length() -> TestResult {
        let largest = send(Request::post("/echo").body(vec![0; MAX_BODY_BYTES].into())?).await?;
        assert_eq!(largest.status(), StatusCode::OK);

        let too_large = vec![0; MAX_BODY_BYTES + 1];
        let declared = Request::post("/echo")
            .header(header::CONTENT_LENGTH, too_large.len())
            .body(too_large.clone().into())?;
        let undeclared = Request::post("/echo").body(too_large.into())?;
        for request in [declared, undeclared] {
            assert_eq!(send(request).await?.status(), StatusCode::PAYLOAD_TOO_LARGE);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_slow_request_times_out() -> TestResult {
        let response = send(Request::get("/slow").body(Body::empty())?).await?;
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        assert!(response.headers().contains_key("x-request-id"));
        Ok(())
    }
}
