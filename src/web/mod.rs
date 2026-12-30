//! HTTP in, HTML out. Each feature is a module with its own `routes()`.

mod assets;
mod error;
mod health;
mod home;
mod middleware;
mod page;

use {
    crate::{config::REQUEST_TIMEOUT, state::AppState},
    axum::{
        Router,
        http::StatusCode,
        middleware::{from_fn, from_fn_with_state},
    },
    tower_http::{
        catch_panic::CatchPanicLayer,
        limit::RequestBodyLimitLayer,
        timeout::TimeoutLayer,
    },
};

/// The largest request body. Every form fits well within it.
pub const BODY_LIMIT: usize = 64 * 1024;

/// The whole application.
pub fn router(state: AppState) -> Router {
    let features = Router::new().merge(home::routes()).merge(assets::routes());
    with_middleware(features, state)
}

/// Adds the health check and wraps everything in the middleware. A layer added
/// later runs earlier, so read the list from the bottom up.
pub fn with_middleware(features: Router<AppState>, state: AppState) -> Router {
    features
        .layer(from_fn_with_state(state.clone(), middleware::limit_requests))
        // Added after the limit, so it still answers when that is reached.
        .merge(health::routes())
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .layer(CatchPanicLayer::custom(error::panicked))
        .layer(from_fn(error::show_page))
        .layer(from_fn_with_state(
            state.clone(),
            middleware::security_headers,
        ))
        .layer(from_fn(middleware::identify_and_log))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::{
            error::{AppError, DatabaseError},
            test_support::{Logs, TestApp, TestResult},
        },
        axum::{
            body::{Body, Bytes, to_bytes},
            http::{
                HeaderMap,
                Method,
                Request,
                Response,
                header::{
                    ALLOW,
                    CACHE_CONTROL,
                    CONTENT_LENGTH,
                    CONTENT_SECURITY_POLICY,
                    CONTENT_TYPE,
                    STRICT_TRANSPORT_SECURITY,
                },
            },
            routing::{get, post},
        },
        std::{collections::HashSet, future, sync::Arc},
        tokio::sync::Notify,
        tower::ServiceExt,
        tracing::Level,
    };

    const MARKER: &str = "marker-7f3a";

    /// The real application with routes that fail in every known way.
    fn app(state: &AppState) -> Router {
        let failing = Router::new()
            .route(
                "/broken/{value}",
                get(async || {
                    AppError::from(DatabaseError::NotOurs {
                        path: MARKER.into(),
                    })
                }),
            )
            .route(
                "/busy",
                get(async || {
                    AppError::from(DatabaseError::from(
                        sqlx::Error::PoolTimedOut,
                    ))
                }),
            )
            .route("/render", get(async || AppError::from(askama::Error::Fmt)))
            .route("/panic", get(panics))
            .route("/slow", get(future::pending::<()>))
            .route("/echo", post(async |body: Bytes| body))
            .route(
                "/rejected",
                get(async || (StatusCode::UNPROCESSABLE_ENTITY, MARKER)),
            );
        with_middleware(
            home::routes().merge(assets::routes()).merge(failing),
            state.clone(),
        )
    }

    #[allow(clippy::panic)]
    async fn panics() -> &'static str {
        panic!("{MARKER}")
    }

    fn request(method: Method, path: &str) -> Request<Body> {
        let mut request = Request::new(Body::empty());
        *request.method_mut() = method;
        *request.uri_mut() = path.parse().unwrap_or_default();
        request
    }

    async fn send(
        app: &Router,
        request: Request<Body>,
    ) -> Result<Response<Body>, Box<dyn std::error::Error>> {
        Ok(app.clone().oneshot(request).await?)
    }

    async fn text(
        response: Response<Body>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let body = to_bytes(response.into_body(), usize::MAX).await?;
        Ok(String::from_utf8(body.to_vec())?)
    }

    fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    }

    // Paused time jumps over the request timeout for `/slow`.
    #[tokio::test]
    async fn every_response_has_the_headers_and_its_own_request_id()
    -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        let mut ids = HashSet::new();
        for (method, path, status) in [
            (Method::GET, "/", 200),
            (Method::HEAD, "/", 200),
            (Method::GET, "/health", 200),
            (Method::GET, "/static/app.css", 200),
            (Method::GET, "/missing", 404),
            (Method::HEAD, "/missing", 404),
            (Method::POST, "/", 405),
            (Method::GET, "/slow", 408),
            (Method::GET, "/rejected", 422),
            (Method::GET, "/broken/1", 500),
            (Method::GET, "/render", 500),
            (Method::GET, "/panic", 500),
            (Method::GET, "/busy", 503),
        ] {
            if path == "/slow" {
                tokio::time::pause();
            }
            let response = send(&app, request(method, path)).await?;
            if path == "/slow" {
                tokio::time::resume();
            }
            assert_eq!(response.status(), status, "{path}");
            let headers = response.headers();
            for (name, value) in [
                (
                    "content-security-policy",
                    "default-src 'none'; style-src 'self'; form-action \
                     'self'; base-uri 'none'; frame-ancestors 'none'",
                ),
                ("x-content-type-options", "nosniff"),
                ("referrer-policy", "same-origin"),
                ("x-frame-options", "DENY"),
            ] {
                assert_eq!(header(headers, name), value, "{path} {name}");
            }
            assert!(
                header(headers, "permissions-policy").contains("camera=()")
            );
            assert!(!headers.contains_key(STRICT_TRANSPORT_SECURITY));
            let cached = path == "/static/app.css";
            assert_eq!(
                header(headers, CACHE_CONTROL.as_str()),
                if cached {
                    "public, max-age=300"
                } else {
                    "no-store"
                },
                "{path}"
            );
            let id = header(headers, "x-request-id").to_owned();
            assert_eq!(id.len(), 21, "{path}");
            assert!(ids.insert(id), "{path} reused a request ID");
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn production_adds_strict_transport_security() -> TestResult {
        let test = TestApp::new("production").await?;
        for path in ["/", "/missing"] {
            let response =
                send(&app(&test.state), request(Method::GET, path)).await?;
            assert_eq!(
                header(response.headers(), "strict-transport-security"),
                "max-age=31536000"
            );
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_error_page_has_the_request_id_but_no_details() -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        for path in [
            "/broken/1",
            "/busy",
            "/render",
            "/panic",
            "/rejected",
            "/none",
        ] {
            let response = send(&app, request(Method::GET, path)).await?;
            let status = response.status().as_u16();
            let id = header(response.headers(), "x-request-id").to_owned();
            assert_eq!(
                header(response.headers(), CONTENT_TYPE.as_str()),
                "text/html; charset=utf-8"
            );
            let page = text(response).await?;
            assert!(page.contains(&format!("Error {status}.")), "{path}");
            assert!(page.contains(&id), "{path}");
            assert!(!page.contains(MARKER), "{path}");
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_client_cannot_choose_the_request_id() -> TestResult {
        let test = TestApp::new("development").await?;
        let mut request = request(Method::GET, "/missing");
        request
            .headers_mut()
            .insert("x-request-id", MARKER.parse()?);
        let response = send(&app(&test.state), request).await?;
        assert_ne!(header(response.headers(), "x-request-id"), MARKER);
        assert!(!text(response).await?.contains(MARKER));
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_wrong_method_keeps_the_allow_header() -> TestResult {
        let test = TestApp::new("development").await?;
        let response =
            send(&app(&test.state), request(Method::POST, "/")).await?;
        assert_eq!(header(response.headers(), ALLOW.as_str()), "GET,HEAD");
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn head_has_the_headers_of_get_and_no_body() -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        for path in ["/", "/missing", "/health"] {
            let length = text(send(&app, request(Method::GET, path)).await?)
                .await?
                .len();
            let head = send(&app, request(Method::HEAD, path)).await?;
            assert_eq!(
                header(head.headers(), CONTENT_LENGTH.as_str()),
                length.to_string(),
                "{path}"
            );
            assert_eq!(text(head).await?, "", "{path}");
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_body_is_accepted_up_to_the_limit() -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        for (length, status) in [
            (BODY_LIMIT - 1, StatusCode::OK),
            (BODY_LIMIT, StatusCode::OK),
            (BODY_LIMIT + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            for declared in [true, false] {
                let mut request = request(Method::POST, "/echo");
                *request.body_mut() = Body::from(vec![b'a'; length]);
                if declared {
                    request.headers_mut().insert(CONTENT_LENGTH, length.into());
                }
                let response = send(&app, request).await?;
                assert_eq!(response.status(), status, "{length} {declared}");
                assert!(
                    response.headers().contains_key(CONTENT_SECURITY_POLICY)
                );
            }
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_full_server_refuses_at_once_but_reports_its_health() -> TestResult
    {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        let mut slots = Vec::new();
        while let Some(slot) = test.state.try_request_slot() {
            slots.push(slot);
        }

        let refused = send(&app, request(Method::GET, "/")).await?;
        assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(text(refused).await?.contains("Reference:"));
        let health = send(&app, request(Method::GET, "/health")).await?;
        assert_eq!(health.status(), StatusCode::OK);

        slots.pop();
        // Twice, so a request gives its slot back.
        for _ in 0..2 {
            let accepted = send(&app, request(Method::GET, "/")).await?;
            assert_eq!(accepted.status(), StatusCode::OK);
        }
        drop(slots);
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn health_hides_the_reason_for_a_failure() -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        let healthy = send(&app, request(Method::GET, "/health")).await?;
        assert_eq!(healthy.status(), StatusCode::OK);
        assert_eq!(text(healthy).await?, "ok");

        test.database.close().await;
        let logs = Logs::default();
        let guard = logs.capture(Level::ERROR);
        let failed = send(&app, request(Method::GET, "/health")).await?;
        drop(guard);
        assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(text(failed).await?, "unavailable");
        assert!(logs.text().contains("the database failed"));
        Ok(())
    }

    #[tokio::test]
    async fn an_error_is_logged_once_with_the_request_id() -> TestResult {
        let test = TestApp::new("development").await?;
        let logs = Logs::default();
        // Even the strictest level must keep the ID on the line.
        let guard = logs.capture(Level::ERROR);
        let response =
            send(&app(&test.state), request(Method::GET, "/broken/1")).await?;
        drop(guard);

        let id = header(response.headers(), "x-request-id");
        let logs = logs.text();
        assert_eq!(logs.lines().count(), 1, "{logs}");
        assert!(logs.contains(id) && logs.contains(MARKER), "{logs}");
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_request_log_has_the_route_but_nothing_the_client_wrote()
    -> TestResult {
        let test = TestApp::new("development").await?;
        let app = app(&test.state);
        let logs = Logs::default();
        let guard = logs.capture(Level::INFO);
        let odd_method = Method::from_bytes(b"MARKER-7F3A")?;
        for (method, path) in [
            (Method::GET, "/missing/marker-7f3a?q=marker-7f3a"),
            (Method::POST, "/broken/marker-7f3a?q=marker-7f3a"),
            (odd_method, "/"),
        ] {
            let mut request = request(method, path);
            request.headers_mut().insert("user-agent", MARKER.parse()?);
            *request.body_mut() = Body::from(MARKER);
            send(&app, request).await?;
        }
        drop(guard);

        let logs = logs.text();
        assert_eq!(logs.lines().count(), 3, "{logs}");
        assert!(!logs.to_lowercase().contains(MARKER), "{logs}");
        for expected in [
            "method=\"GET\" route=\"none\" status=404",
            "method=\"POST\" route=\"/broken/{value}\" status=405",
            "method=\"other\" route=\"/\" status=405",
        ] {
            assert!(logs.contains(expected), "{expected} not in {logs}");
        }
        test.database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_handler_cannot_weaken_a_security_header() -> TestResult {
        let test = TestApp::new("production").await?;
        let names = [
            "content-security-policy",
            "x-content-type-options",
            "referrer-policy",
            "x-frame-options",
            "permissions-policy",
            "strict-transport-security",
        ];
        let careless = Router::new()
            .route("/", get(async move || names.map(|name| (name, MARKER))));
        let app = with_middleware(careless, test.state.clone());
        let response = send(&app, request(Method::GET, "/")).await?;
        for name in names {
            let values: Vec<_> =
                response.headers().get_all(name).iter().collect();
            assert_eq!(values.len(), 1, "{name}");
            assert_ne!(values, [MARKER], "{name}");
        }
        test.database.close().await;
        Ok(())
    }

    /// Runs one request in its own task and returns the line it logged.
    async fn finished_line(
        app: Router,
        path: &str,
        cancel_when: Option<Arc<Notify>>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let logs = Logs::default();
        let guard = logs.capture(Level::INFO);
        let task = tokio::spawn(app.oneshot(request(Method::GET, path)));
        if let Some(entered) = cancel_when {
            entered.notified().await;
            assert_eq!(logs.text(), "", "logged too early");
            task.abort();
        }
        // An error only says that the task was cancelled or panicked.
        let _ = task.await;
        drop(guard);

        let logs = logs.text();
        let finished: Vec<_> = logs
            .lines()
            .filter(|line| line.contains("request finished"))
            .collect();
        match finished[..] {
            [line] if line.contains("request{id=") => Ok(line.to_owned()),
            _ => Err(format!("expected one line with an ID: {logs}").into()),
        }
    }

    #[tokio::test]
    async fn every_request_is_logged_once_however_it_ends() -> TestResult {
        let test = TestApp::new("development").await?;
        let entered = Arc::new(Notify::new());
        let signal = entered.clone();
        let waiting = Router::new().route(
            "/waiting",
            get(async move || {
                signal.notify_one();
                future::pending::<()>().await;
            }),
        );
        let waiting = with_middleware(waiting, test.state.clone());
        // Here nothing catches the panic before it reaches the log line.
        let uncaught = Router::new()
            .route("/panic", get(panics))
            .layer(from_fn(middleware::identify_and_log));

        let gone = finished_line(waiting, "/waiting", Some(entered)).await?;
        assert!(gone.contains("route=\"/waiting\" status=\"no response\""));
        let lost = finished_line(uncaught, "/panic", None).await?;
        assert!(lost.contains("status=\"no response\""), "{lost}");

        let app = app(&test.state);
        let panicked = finished_line(app.clone(), "/panic", None).await?;
        assert!(panicked.contains("status=500"), "{panicked}");
        tokio::time::pause();
        let late = finished_line(app.clone(), "/slow", None).await?;
        tokio::time::resume();
        assert!(late.contains("status=408"), "{late}");
        let fine = finished_line(app, "/", None).await?;
        assert!(fine.contains("status=200"), "{fine}");
        test.database.close().await;
        Ok(())
    }
}
