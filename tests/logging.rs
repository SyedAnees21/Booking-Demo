//! What reaches the logs: correlated requests, and no secrets.

mod app;
mod common;
mod fixtures;

use std::{
    io::{self, Write},
    sync::{Arc, Mutex, PoisonError},
};

use app::{test_app, text};
use axum::{body::Body, http::Request};
use common::{TestResult, fresh_database_path};
use gym_booking::{
    application::{booking::BookingService, clock::Clock},
    domain::id::{MemberId, SessionId},
    infrastructure::{
        database::Database,
        telemetry::logging::{json_layer, level_filter},
    },
};
use jiff::Timestamp;
use tower::ServiceExt;
use tracing::{Level, subscriber::DefaultGuard};
use tracing_subscriber::{Layer, layer::SubscriberExt};

/// Collects log output in memory.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logs {
    /// Captures this thread's logs in the production format until the guard is dropped.
    fn capture(level: Level) -> (Self, DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let layer = json_layer(move || writer.clone()).with_filter(level_filter(level));
        let guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(layer));
        (logs, guard)
    }

    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

#[tokio::test]
async fn a_request_is_logged_with_its_id_route_and_status() -> TestResult {
    let app = test_app("logging_request", |_| ()).await?;
    let (logs, _guard) = Logs::capture(Level::INFO);

    let request = Request::get("/health/live").body(Body::empty())?;
    let response = app.router.oneshot(request).await?;
    let id = response
        .headers()
        .get("x-request-id")
        .ok_or("no request ID")?
        .to_str()?
        .to_owned();

    let logged = logs.text();
    let line = logged
        .lines()
        .find(|line| line.contains("request completed"))
        .ok_or("request not logged")?;
    for field in [
        format!(r#""request.id":"{id}""#),
        r#""http.method":"GET""#.into(),
        r#""http.route":"/health/live""#.into(),
        r#""http.status":200"#.into(),
        r#""duration_ms":"#.into(),
    ] {
        assert!(line.contains(&field), "{field} missing in {line}");
    }
    Ok(())
}

#[tokio::test]
async fn failures_are_logged_with_the_id_shown_to_the_user() -> TestResult {
    let app = test_app("logging_failure", |_| ()).await?;
    app.database.close().await;
    let (logs, _guard) = Logs::capture(Level::INFO);

    let request = Request::get("/health/ready").body(Body::empty())?;
    let response = app.router.oneshot(request).await?;
    let id = response
        .headers()
        .get("x-request-id")
        .ok_or("no request ID")?
        .to_str()?
        .to_owned();
    assert!(text(response).await?.contains(&id));

    let logged = logs.text();
    assert!(
        logged
            .lines()
            .any(|line| line.contains("database is not ready")
                && line.contains("closed pool")
                && line.contains(&id)),
        "{logged}"
    );
    Ok(())
}

#[tokio::test]
async fn request_secrets_are_not_logged_even_at_trace_level() -> TestResult {
    let app = test_app("logging_secrets", |_| ()).await?;
    let (logs, _guard) = Logs::capture(Level::TRACE);

    for path in ["/", "/static/hunter2", "/activate/hunter2"] {
        let request = Request::post(format!("{path}?token=hunter2"))
            .header("authorization", "Bearer hunter2")
            .header("cookie", "session=hunter2")
            .header("x-request-id", "hunter2")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("password=hunter2"))?;
        app.router.clone().oneshot(request).await?;
    }

    let logged = logs.text();
    assert_eq!(logged.matches("request completed").count(), 3, "{logged}");
    assert!(!logged.contains("hunter2"), "{logged}");
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        Timestamp::UNIX_EPOCH
    }
}

#[tokio::test]
async fn service_logs_inherit_the_callers_span() -> TestResult {
    let database = Database::create(&fresh_database_path("logging_service")?).await?;
    fixtures::seed(&database, 1, 1).await?;
    let service = BookingService::new(database.clone(), FixedClock);
    let (logs, _guard) = Logs::capture(Level::INFO);

    let span = tracing::info_span!("http.request", request.id = "abc123");
    tracing::Instrument::instrument(
        service.book(
            MemberId::new(fixtures::FIRST_MEMBER),
            SessionId::new(fixtures::SESSION),
        ),
        span,
    )
    .await?;

    let logged = logs.text();
    assert!(
        logged.lines().any(|line| line.contains("booking created")
            && line.contains(r#""request.id":"abc123""#)
            && line.contains("booking.book")),
        "{logged}"
    );
    assert_eq!(fixtures::confirmed(&database).await?, 1);
    Ok(())
}
