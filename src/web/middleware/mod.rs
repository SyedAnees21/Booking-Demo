//! Middleware shared by the feature routers. Request rate limits and authentication
//! will be added here as `rate` and `auth`.

pub(crate) mod concurrency;
pub(crate) mod error_page;
pub(crate) mod panic;
pub(crate) mod request;
pub(crate) mod security_headers;

/// Turns an async function into a layer, optionally with state:
/// `middleware!(function)` or `middleware!(state, function)`.
#[macro_export]
macro_rules! middleware {
    ($function:expr) => {
        axum::middleware::from_fn($function)
    };
    ($state:expr, $function:expr) => {
        axum::middleware::from_fn_with_state($state, $function)
    };
}
