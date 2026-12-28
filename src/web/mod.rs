//! HTTP boundary. Each feature module owns its handlers and a `routes()` router;
//! [`router()`] merges them and applies the shared middleware.

mod assets;
mod error;
mod health;
mod home;
mod middleware;
mod observability;
mod page;
mod router;

pub use router::router;
