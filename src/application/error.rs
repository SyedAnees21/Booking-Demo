use std::{error::Error, fmt};

use crate::infrastructure::database::is_contention;

/// Failure of a use case whose business rules can reject it with `R`.
#[derive(Debug)]
pub enum ServiceError<R> {
    /// A business rule said no. Nothing was changed.
    Rejected(R),
    /// The database stayed busy for the whole bounded wait. Safe to try again later.
    Busy,
    /// Unexpected storage failure. Details are for logs, not for users.
    Storage(sqlx::Error),
}

impl<R> From<sqlx::Error> for ServiceError<R> {
    fn from(error: sqlx::Error) -> Self {
        if is_contention(&error) {
            Self::Busy
        } else {
            Self::Storage(error)
        }
    }
}

impl<R: fmt::Display> fmt::Display for ServiceError<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(rejection) => rejection.fmt(f),
            Self::Busy => f.write_str("the database is busy"),
            Self::Storage(error) => write!(f, "storage failure: {error}"),
        }
    }
}

impl<R: Error + 'static> Error for ServiceError<R> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Rejected(rejection) => Some(rejection),
            Self::Busy => None,
            Self::Storage(error) => Some(error),
        }
    }
}
