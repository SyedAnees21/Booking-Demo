//! Shared by the unit tests that need a database file.

use {
    crate::{
        config::Config,
        infrastructure::database::Database,
        state::AppState,
    },
    std::{
        env,
        error::Error,
        ffi::OsString,
        fs,
        io::{self, Write},
        path::PathBuf,
        process,
        sync::{
            Arc,
            Mutex,
            OnceLock,
            PoisonError,
            atomic::{AtomicU32, Ordering},
        },
        time::{SystemTime, UNIX_EPOCH},
    },
    tracing::{Dispatch, Level, subscriber::DefaultGuard},
};

pub type TestResult = Result<(), Box<dyn Error>>;

/// A folder of its own for each test, removed at the end.
pub struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Result<Self, Box<dyn Error>> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = env::temp_dir().join(format!(
            "gym-booking-{}-{}-{}",
            process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn file(&self) -> PathBuf {
        self.0.join("gym.db")
    }

    pub fn entries(&self) -> io::Result<usize> {
        Ok(fs::read_dir(&self.0)?.count())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An application state on a new database, which is closed by the caller.
pub struct TestApp {
    pub state: AppState,
    pub database: Database,
    _folder: Folder,
}

impl TestApp {
    /// `environment` is `development` or `production`.
    pub async fn new(environment: &str) -> Result<Self, Box<dyn Error>> {
        let folder = Folder::new()?;
        Database::create(&folder.file()).await?;
        let database = Database::open(&folder.file()).await?;
        let config = Config::from_lookup(|name| match name {
            "GYM_ENV" => Some(OsString::from(environment)),
            "GYM_DATABASE_PATH" => Some(folder.file().into()),
            _ => None,
        })?;
        Ok(Self {
            state: AppState::new(config, database.clone()),
            database,
            _folder: folder,
        })
    }
}

/// Collects what is logged on this thread.
#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    pub fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn capture(&self, level: Level) -> DefaultGuard {
        // While only one subscriber exists, tracing lets whichever thread
        // reaches a log line first decide for all of them whether it is
        // enabled. A second one that always exists prevents that.
        static SECOND: OnceLock<Dispatch> = OnceLock::new();
        SECOND.get_or_init(|| {
            Dispatch::new(
                tracing_subscriber::fmt()
                    .with_max_level(Level::TRACE)
                    .with_writer(io::sink)
                    .finish(),
            )
        });

        let logs = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(level)
                .with_ansi(false)
                .with_writer(move || logs.clone())
                .finish(),
        )
    }
}

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
