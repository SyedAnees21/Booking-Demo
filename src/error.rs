//! Every error type, with the detail a log needs and never a secret or raw
//! input.

use {
    sqlx::migrate::MigrateError,
    std::{io, net::SocketAddr, path::PathBuf},
    thiserror::Error,
    tracing::subscriber::SetGlobalDefaultError,
};

/// A setting that cannot be used. It names the setting and never repeats its
/// value.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{setting} is invalid: expected {expected}")]
    Invalid {
        setting: &'static str,
        expected: &'static str,
    },
    #[error("{setting} must be set in production: expected {expected}")]
    RequiredInProduction {
        setting: &'static str,
        expected: &'static str,
    },
    #[error("cannot read the .env file: {0}")]
    EnvFileRead(#[source] io::Error),
    /// Carries nothing, because the parser's own error quotes the line, which
    /// may hold a secret.
    #[error("the .env file has a line that is not NAME=value")]
    EnvFileSyntax,
}

/// A failure of the database file or of a query. SQLite names tables and
/// columns in its messages, but never the values.
#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("there is no database at {path}; create it with init-db")]
    Missing { path: PathBuf },
    #[error("{path} already exists and was left unchanged")]
    AlreadyExists { path: PathBuf },
    #[error(
        "{path} is empty; move it away, together with any file next to it \
         that has the same name followed by -wal, -shm or -journal, then \
         create the database with init-db"
    )]
    Blank { path: PathBuf },
    #[error("{path} is not a gym-booking database and was left unchanged")]
    NotOurs { path: PathBuf },
    #[error("cannot access {path}: {source}")]
    File { path: PathBuf, source: io::Error },
    #[error(
        "cannot put the new database at {path}, which needs a file system \
         with hard links; nothing was created: {source}"
    )]
    Publish { path: PathBuf, source: io::Error },
    #[error("cannot bring the database up to date: {0}")]
    Migration(#[from] MigrateError),
    /// The wait for a connection or for the write lock was too long. Nothing
    /// was changed, and the same request may succeed later.
    #[error("the database is busy: {0}")]
    Busy(#[source] sqlx::Error),
    #[error("the database failed: {0}")]
    Failed(#[source] sqlx::Error),
}

impl From<sqlx::Error> for DatabaseError {
    fn from(error: sqlx::Error) -> Self {
        const SQLITE_BUSY: i32 = 5;

        let busy = match &error {
            sqlx::Error::PoolTimedOut => true,
            // SQLx gives the extended code. Its low byte is the general one.
            sqlx::Error::Database(database) => database
                .code()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| code & 0xff == SQLITE_BUSY),
            _ => false,
        };
        if busy {
            Self::Busy(error)
        } else {
            Self::Failed(error)
        }
    }
}

/// Why a request failed. What the client sees is decided in `web::error`.
#[derive(Debug, Error)]
pub enum AppError {
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("cannot render a page: {0}")]
    Render(#[from] askama::Error),
    #[error("too many requests are running")]
    Overloaded,
    #[error("a handler panicked")]
    Panicked,
}

pub type AppResult<T> = Result<T, AppError>;

/// Why a command could not start or keep running.
#[derive(Debug, Error)]
pub enum ServerError {
    #[error("configuration error: {0}")]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Database(#[from] DatabaseError),
    #[error("cannot start logging: {0}")]
    Logging(#[from] SetGlobalDefaultError),
    #[error("cannot start the async runtime: {0}")]
    Runtime(#[source] io::Error),
    #[error("cannot listen for the shutdown signal: {0}")]
    ShutdownSignal(#[source] io::Error),
    #[error("cannot listen on {address}: {source}")]
    Bind {
        address: SocketAddr,
        source: io::Error,
    },
    #[error("the server stopped unexpectedly: {0}")]
    Serve(#[source] io::Error),
}
