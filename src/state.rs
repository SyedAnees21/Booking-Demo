//! Long-lived dependencies shared with HTTP handlers.

use crate::infrastructure::database::Database;

#[derive(Debug, Clone)]
pub struct AppState {
    pub(crate) database: Database,
}

impl AppState {
    pub fn new(database: Database) -> Self {
        Self { database }
    }
}
