//! Installs the process-wide `tracing` subscriber.

use std::{
    error::Error,
    fmt, fs,
    io::{self, IsTerminal},
    panic,
    path::Path,
};

use time::{format_description::BorrowedFormatItem, macros::format_description};
use tracing::{Level, Subscriber, level_filters::LevelFilter};
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{InitError, RollingFileAppender, Rotation},
};
use tracing_subscriber::{
    Layer,
    filter::Targets,
    fmt::{MakeWriter, time::UtcTime},
    layer::SubscriberExt,
    registry::LookupSpan,
    util::{SubscriberInitExt, TryInitError},
};

use crate::config::{Config, Environment};

/// Dependencies that are never logged below WARN: at DEBUG they are noisy and
/// can print connection details or SQL.
const QUIET_TARGETS: [&str; 5] = ["axum", "hyper", "sqlx", "tower", "tower_http"];

const RETAINED_LOG_FILES: usize = 14;

const CONSOLE_TIME: &[BorrowedFormatItem<'static>] =
    format_description!("[year repr:last_two]-[month]-[day] [hour]:[minute]:[second]");

#[derive(Debug)]
pub enum LoggingError {
    Directory(io::Error),
    File(InitError),
    Subscriber(TryInitError),
}

impl fmt::Display for LoggingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory(error) => write!(f, "cannot create the log directory: {error}"),
            Self::File(error) => write!(f, "cannot open the log file: {error}"),
            Self::Subscriber(error) => write!(f, "cannot install logging: {error}"),
        }
    }
}

impl Error for LoggingError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Directory(error) => Some(error),
            Self::File(error) => Some(error),
            Self::Subscriber(error) => Some(error),
        }
    }
}

/// Flushes buffered log lines when dropped, so it must live as long as the process.
#[derive(Debug)]
#[must_use = "dropping the guard stops file logging"]
pub struct LogGuard {
    _file: Option<WorkerGuard>,
}

/// Development logs to the console. Production also writes daily JSON files, which
/// a collector such as Grafana Alloy can ship to Loki.
pub fn init(config: &Config) -> Result<LogGuard, LoggingError> {
    let level = config.log_level;
    let guard = match config.environment {
        Environment::Development => {
            tracing_subscriber::registry()
                .with(console_layer().with_filter(level_filter(level)))
                .try_init()
                .map_err(LoggingError::Subscriber)?;
            None
        }
        Environment::Production => {
            let (writer, guard) = tracing_appender::non_blocking(log_file(&config.log_dir)?);
            tracing_subscriber::registry()
                .with(json_layer(writer).with_filter(level_filter(level)))
                .with(console_layer().with_filter(level_filter(level.min(Level::INFO))))
                .try_init()
                .map_err(LoggingError::Subscriber)?;
            Some(guard)
        }
    };
    log_panics();
    Ok(LogGuard { _file: guard })
}

/// One JSON object per line, including the fields of every enclosing span.
pub fn json_layer<S, W>(writer: W) -> impl Layer<S>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
    W: for<'writer> MakeWriter<'writer> + 'static,
{
    tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(true)
        .with_ansi(false)
        .with_writer(writer)
}

fn console_layer<S>() -> impl Layer<S>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    tracing_subscriber::fmt::layer()
        .compact()
        .with_timer(UtcTime::new(CONSOLE_TIME))
        .with_target(false)
        .with_ansi(io::stdout().is_terminal())
        .with_writer(io::stdout)
}

/// Applies `level`, holding [`QUIET_TARGETS`] at WARN or stricter.
pub fn level_filter(level: Level) -> Targets {
    let quiet = LevelFilter::from_level(level.min(Level::WARN));
    Targets::new()
        .with_default(level)
        .with_targets(QUIET_TARGETS.map(|target| (target, quiet)))
}

fn log_file(directory: &Path) -> Result<RollingFileAppender, LoggingError> {
    fs::create_dir_all(directory).map_err(LoggingError::Directory)?;
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("gym-booking")
        .filename_suffix("log")
        .max_log_files(RETAINED_LOG_FILES)
        .build(directory)
        .map_err(LoggingError::File)
}

/// Reports where a panic happened. Its message is left out: it may quote user data.
fn log_panics() {
    panic::set_hook(Box::new(|info| {
        let location = info.location().map(tracing::field::display);
        tracing::error!(location, "panic");
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependencies_are_held_at_warn_while_the_application_is_verbose() {
        let filter = level_filter(Level::DEBUG);
        assert!(filter.would_enable("gym_booking::web", &Level::DEBUG));
        assert!(!filter.would_enable("gym_booking::web", &Level::TRACE));
        for target in ["sqlx::query", "hyper::proto", "axum::rejection"] {
            assert!(filter.would_enable(target, &Level::WARN), "{target}");
            assert!(!filter.would_enable(target, &Level::INFO), "{target}");
        }
    }

    #[test]
    fn a_stricter_level_also_applies_to_dependencies() {
        let filter = level_filter(Level::ERROR);
        assert!(filter.would_enable("sqlx::query", &Level::ERROR));
        assert!(!filter.would_enable("sqlx::query", &Level::WARN));
    }
}
