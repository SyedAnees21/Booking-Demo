//! HTTP integration tests: requests through the public router and a real SQLite file.

mod common;

use std::error::Error;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::{TestResult, fresh_database_path};
use gym_booking::{infrastructure::database::Database, state::AppState, web::router};
use tower::ServiceExt;

async fn status_of(database: &Database, path: &str) -> Result<StatusCode, Box<dyn Error>> {
    let request = Request::get(path).body(Body::empty())?;
    let app = router(AppState::new(database.clone()));
    Ok(app.oneshot(request).await?.status())
}

#[tokio::test]
async fn health_is_ok_when_database_is_readable() -> TestResult {
    let database = Database::create(&fresh_database_path("http_health_ok")?).await?;
    assert_eq!(status_of(&database, "/health").await?, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn health_is_unavailable_when_database_is_not() -> TestResult {
    let database = Database::create(&fresh_database_path("http_health_down")?).await?;
    database.close().await;
    assert_eq!(
        status_of(&database, "/health").await?,
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}

#[tokio::test]
async fn unknown_route_is_not_found() -> TestResult {
    let database = Database::create(&fresh_database_path("http_not_found")?).await?;
    assert_eq!(
        status_of(&database, "/missing").await?,
        StatusCode::NOT_FOUND
    );
    Ok(())
}
