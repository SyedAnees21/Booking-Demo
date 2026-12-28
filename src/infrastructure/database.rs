//! SQLite connection pool, schema migrations and transaction entry points.

use std::{
    error::Error,
    fmt,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use sqlx::{
    Sqlite, SqlitePool, Transaction,
    migrate::{MigrateError, Migrator},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

const MAX_CONNECTIONS: u32 = 5;
// Starting a write takes at most (2s + 1s) x 3 attempts + 150ms of delays,
// which stays below the 10s HTTP request timeout.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
const BUSY_TIMEOUT: Duration = Duration::from_secs(1);
const BUSY_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(50), Duration::from_millis(100)];

/// SQLite's primary result code for lock contention.
const SQLITE_BUSY: i32 = 5;

static MIGRATOR: Migrator = sqlx::migrate!();

#[derive(Debug)]
pub enum DatabaseError {
    AlreadyExists(PathBuf),
    Missing(PathBuf),
    NotInitialised(PathBuf),
    CreateFile(PathBuf, io::Error),
    Connect(sqlx::Error),
    Migrate(MigrateError),
}

impl fmt::Display for DatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists(path) => write!(f, "{} already exists", path.display()),
            Self::Missing(path) => write!(
                f,
                "database {} does not exist; check the path, or run `init-db` for a new installation",
                path.display()
            ),
            Self::NotInitialised(path) => write!(
                f,
                "{} is not an initialised gym-booking database",
                path.display()
            ),
            Self::CreateFile(path, error) => {
                write!(f, "cannot create database {}: {error}", path.display())
            }
            Self::Connect(error) => write!(f, "cannot open database: {error}"),
            Self::Migrate(error) => write!(f, "cannot migrate database: {error}"),
        }
    }
}

impl Error for DatabaseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::AlreadyExists(_) | Self::Missing(_) | Self::NotInitialised(_) => None,
            Self::CreateFile(_, error) => Some(error),
            Self::Connect(error) => Some(error),
            Self::Migrate(error) => Some(error),
        }
    }
}

/// Cheaply cloneable handle to the application's bounded SQLite pool.
#[derive(Debug, Clone)]
pub struct Database {
    pool: SqlitePool,
}

impl Database {
    /// Creates a new database. Never touches an existing file.
    pub async fn create(path: &Path) -> Result<Self, DatabaseError> {
        create_file(path)?;
        let database = Self::connect(path).await?;
        database.migrate().await?;
        Ok(database)
    }

    /// Opens an existing database and applies pending migrations.
    ///
    /// A missing or blank file is an error: starting with an empty database
    /// would hide a wrong path or lost data.
    pub async fn open(path: &Path) -> Result<Self, DatabaseError> {
        if !path.is_file() {
            return Err(DatabaseError::Missing(path.to_owned()));
        }
        let database = Self::connect(path).await?;
        if !database.has_migration_history().await? {
            database.close().await;
            return Err(DatabaseError::NotInitialised(path.to_owned()));
        }
        database.migrate().await?;
        Ok(database)
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// Starts a transaction that holds SQLite's write reservation from the start,
    /// so decisions made inside it cannot be invalidated by another writer.
    ///
    /// Retries a bounded number of times while another writer holds the lock. Only
    /// `BEGIN` is retried: it has no effects yet, unlike a failed statement or commit.
    ///
    /// Dropping the transaction without committing rolls it back. Keep it short:
    /// no network calls or password hashing inside.
    pub async fn begin_write(&self) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
        for delay in BUSY_RETRY_DELAYS {
            match self.pool.begin_with("BEGIN IMMEDIATE").await {
                Err(error) if is_busy(&error) => tokio::time::sleep(delay).await,
                result => return result,
            }
        }
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    /// Verifies that application data can be read.
    pub async fn check(&self) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT id FROM gym_settings WHERE id = 1")
            .fetch_one(&self.pool)
            .await
            .map(drop)
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    async fn connect(path: &Path) -> Result<Self, DatabaseError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(BUSY_TIMEOUT)
            .pragma("trusted_schema", "OFF");

        SqlitePoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect_with(options)
            .await
            .map(|pool| Self { pool })
            .map_err(DatabaseError::Connect)
    }

    async fn migrate(&self) -> Result<(), DatabaseError> {
        MIGRATOR
            .run(&self.pool)
            .await
            .map_err(DatabaseError::Migrate)
    }

    async fn has_migration_history(&self) -> Result<bool, DatabaseError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema
             WHERE type = 'table' AND name = '_sqlx_migrations')",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(DatabaseError::Connect)
    }
}

/// True when the database or pool was too busy, rather than broken.
pub(crate) fn is_contention(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::PoolTimedOut) || is_busy(error)
}

fn is_busy(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .and_then(|code| code.parse::<i32>().ok())
        // The low byte of an extended result code is the primary code.
        .is_some_and(|code| code & 0xff == SQLITE_BUSY)
}

/// Atomically creates an empty file, readable only by its owner on Unix.
/// SQLite gives its WAL files the same permissions.
fn create_file(path: &Path) -> Result<(), DatabaseError> {
    let failed = |error: io::Error| match error.kind() {
        io::ErrorKind::AlreadyExists => DatabaseError::AlreadyExists(path.to_owned()),
        _ => DatabaseError::CreateFile(path.to_owned(), error),
    };

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(drop).map_err(failed)
}
