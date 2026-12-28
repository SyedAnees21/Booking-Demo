//! The application router over a fresh database.

use std::{error::Error, path::PathBuf};

use axum::{Router, body::to_bytes, response::Response};
use gym_booking::{
    config::Config,
    infrastructure::{database::Database, telemetry::metrics::Metrics},
    state::AppState,
    web::router,
};

use crate::common::fresh_database_path;

pub struct TestApp {
    pub router: Router,
    pub database: Database,
}

/// `name` must be unique across all tests. `configure` adjusts the default configuration.
pub async fn test_app(
    name: &str,
    configure: impl FnOnce(&mut Config),
) -> Result<TestApp, Box<dyn Error>> {
    let database = Database::create(&fresh_database_path(name)?).await?;
    let mut config = Config::from_lookup(|_| None)?;
    config.static_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static");
    configure(&mut config);
    let router = router(AppState::new(config, database.clone(), Metrics::new()?));
    Ok(TestApp { router, database })
}

pub async fn text(response: Response) -> Result<String, Box<dyn Error>> {
    let body = to_bytes(response.into_body(), 1024 * 1024).await?;
    Ok(String::from_utf8(body.to_vec())?)
}
