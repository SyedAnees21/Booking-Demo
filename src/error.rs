//! Every error the application defines, in one place.
//!
//! The messages here are for logs: they carry the detail needed to diagnose a problem
//! and must never be sent to a client. What a client sees is decided separately, in
//! `web::error`, from fixed general wording. Do not put passwords, tokens, email
//! addresses or raw user input into an error: logs must not contain them either.

use std::{io, net::SocketAddr, path::PathBuf};

use jiff::{SignedDuration, Timestamp};
use thiserror::Error;

use crate::{
    domain::id::{BookingId, MemberId, SessionId},
    infrastructure::database::is_contention,
};

pub type AppResult<T> = Result<T, AppError>;

/// Failure of an operation while the application is running.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("member {member} cannot book session {session}: {reason}")]
    Booking {
        member: MemberId,
        session: SessionId,
        #[source]
        reason: BookingError,
    },
    #[error("member {member} cannot cancel booking {booking}: {reason}")]
    Cancellation {
        member: MemberId,
        booking: BookingId,
        #[source]
        reason: CancellationError,
    },
    /// The bounded wait for the database ran out. Nothing changed; safe to try again.
    #[error("database stayed busy: {0}")]
    DatabaseBusy(#[source] sqlx::Error),
    #[error("database operation failed: {0}")]
    Database(#[source] sqlx::Error),
    #[error("database is not ready: {0}")]
    NotReady(#[source] sqlx::Error),
    #[error("limit of {limit} concurrent requests reached")]
    Overloaded { limit: usize },
    #[error("cannot render template: {0}")]
    Template(#[from] askama::Error),
    #[error("cannot render metrics: {0}")]
    Metrics(#[from] prometheus::Error),
    /// The panic hook logs the location. The panic message may quote user data.
    #[error("request handler panicked")]
    Panicked,
}

impl From<sqlx::Error> for AppError {
    fn from(error: sqlx::Error) -> Self {
        if is_contention(&error) {
            Self::DatabaseBusy(error)
        } else {
            Self::Database(error)
        }
    }
}

/// Why a member cannot book a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum BookingError {
    #[error("not an active member")]
    MemberNotEligible,
    #[error("session does not exist")]
    SessionNotFound,
    #[error("session is cancelled or completed")]
    SessionNotScheduled,
    #[error("session started at {starts_at}, now {now}")]
    SessionStarted {
        starts_at: Timestamp,
        now: Timestamp,
    },
    #[error("member already has a confirmed booking")]
    AlreadyBooked,
    #[error("session is full: {confirmed} of {capacity} places taken")]
    SessionFull { confirmed: i64, capacity: i64 },
}

/// Why a member cannot cancel a booking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CancellationError {
    #[error("not an active member")]
    MemberNotEligible,
    /// Also covers other members' bookings, so their existence is not revealed.
    #[error("booking does not exist or belongs to someone else")]
    BookingNotFound,
    #[error("booking is already cancelled")]
    AlreadyCancelled,
    #[error("session is cancelled or completed")]
    SessionNotScheduled,
    #[error("cutoff is {cutoff} before the start at {starts_at}, now {now}")]
    CutoffPassed {
        starts_at: Timestamp,
        cutoff: SignedDuration,
        now: Timestamp,
    },
}

/// Failure to create, open or migrate the database.
#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("{} already exists", .0.display())]
    AlreadyExists(PathBuf),
    #[error(
        "database {} does not exist; check the path, or run `init-db` for a new installation",
        .0.display()
    )]
    Missing(PathBuf),
    #[error("{} is not an initialised gym-booking database", .0.display())]
    NotInitialised(PathBuf),
    #[error("cannot create database {}: {source}", path.display())]
    CreateFile { path: PathBuf, source: io::Error },
    #[error("cannot open database: {0}")]
    Connect(#[source] sqlx::Error),
    #[error("cannot migrate database: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// Names the variable at fault but never repeats its value, which may be a secret.
#[derive(Debug, PartialEq, Eq, Error)]
pub enum ConfigError {
    #[error("{0} must be set in production")]
    Missing(&'static str),
    #[error("{name} must be {expected}")]
    Invalid {
        name: &'static str,
        expected: &'static str,
    },
    #[error(".env cannot be read or parsed")]
    UnreadableDotenv,
    #[error("GYM_ENV=production must be a real environment variable; .env is for development only")]
    ProductionInDotenv,
}

/// Failure to install logging.
#[derive(Debug, Error)]
pub enum LoggingError {
    #[error("cannot create log directory {}: {source}", path.display())]
    Directory { path: PathBuf, source: io::Error },
    #[error("cannot open the log file: {0}")]
    File(#[from] tracing_appender::rolling::InitError),
    #[error("cannot install logging: {0}")]
    Subscriber(#[from] tracing_subscriber::util::TryInitError),
}

/// Failure that stops the process. Shown to the operator, never to a client.
#[derive(Debug, Error)]
pub enum StartupError {
    #[error("invalid configuration: {0}")]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Logging(#[from] LoggingError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("cannot create metrics: {0}")]
    Metrics(#[from] prometheus::Error),
    #[error("static asset directory {} does not exist", .0.display())]
    MissingStaticDir(PathBuf),
    #[error("cannot listen on {address}: {source}")]
    Listen {
        address: SocketAddr,
        source: io::Error,
    },
    #[error("server failed: {0}")]
    Serve(#[source] io::Error),
    #[error("unknown command; usage: gym-booking [init-db]")]
    UnknownCommand,
}
