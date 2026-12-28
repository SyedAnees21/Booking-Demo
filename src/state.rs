//! Long-lived dependencies shared with HTTP handlers.

use std::sync::Arc;

use crate::{
    config::Config,
    infrastructure::{database::Database, telemetry::metrics::Metrics},
};

/// Every field is a shared handle, so cloning is cheap.
#[derive(Debug, Clone)]
pub struct AppState {
    pub(crate) config: Arc<Config>,
    pub(crate) database: Database,
    pub(crate) metrics: Metrics,
}

impl AppState {
    pub fn new(config: Config, database: Database, metrics: Metrics) -> Self {
        Self {
            config: Arc::new(config),
            database,
            metrics,
        }
    }
}
