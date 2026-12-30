//! The single owner of every shared resource.

use {
    crate::{
        config::Config,
        error::DatabaseError,
        infrastructure::database::Database,
    },
    std::sync::Arc,
    tokio::sync::{Semaphore, SemaphorePermit},
};

/// How many requests may run at the same time, not counting health checks.
const MAX_REQUESTS: usize = 256;

/// A cheap handle to the shared resources; clones point to the same ones.
#[derive(Clone)]
pub struct AppState(Arc<Resources>);

struct Resources {
    config: Config,
    /// Reached only through services, so it has no accessor.
    database: Database,
    request_slots: Semaphore,
}

impl AppState {
    pub fn new(config: Config, database: Database) -> Self {
        Self(Arc::new(Resources {
            config,
            database,
            request_slots: Semaphore::new(MAX_REQUESTS),
        }))
    }

    pub fn config(&self) -> &Config {
        &self.0.config
    }

    /// Reserves room for one request until the result is dropped. `None` means
    /// that the server is full.
    pub fn try_request_slot(&self) -> Option<SemaphorePermit<'_>> {
        self.0.request_slots.try_acquire().ok()
    }

    /// Succeeds when the database can answer a read.
    pub async fn check_ready(&self) -> Result<(), DatabaseError> {
        self.0.database.check_ready().await
    }
}
