//! Logs, trace spans and metrics.
//!
//! Logs and spans go through `tracing`; metrics use a Prometheus registry. A future
//! OpenTelemetry exporter is one more layer in [`logging::init`]: no call site changes.

pub mod logging;
pub mod metrics;

/// Fills in a field that `#[instrument]` declared as `tracing::field::Empty`.
#[macro_export]
macro_rules! record {
    ($field:expr, $value:expr) => {
        tracing::Span::current().record($field, $value)
    };
}
