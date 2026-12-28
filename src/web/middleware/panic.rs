//! Answers a request whose handler panicked. Panics are bugs, not an error path.

use std::any::Any;

use axum::response::{IntoResponse, Response};

use crate::web::error::AppError;

/// The panic hook has already logged the location; the payload may quote user data.
pub(crate) fn respond(_payload: Box<dyn Any + Send>) -> Response {
    AppError::Internal.into_response()
}
