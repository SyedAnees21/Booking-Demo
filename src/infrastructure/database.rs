//! The SQLite file and its two pools: one connection that writes, and a few
//! that can only read.

use {
    crate::{config::REQUEST_TIMEOUT, error::DatabaseError},
    nanoid::nanoid,
    sqlx::{
        ConnectOptions,
        Connection,
        Sqlite,
        SqlitePool,
        Transaction,
        migrate::Migrator,
        sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    },
    std::{
        ffi::OsString,
        fs::{self, DirBuilder, File, OpenOptions},
        io::{self, Read},
        path::{self, Path, PathBuf},
        time::Duration,
    },
    tokio::time,
};

/// Written into the file header by the first migration: "GYMB" in ASCII.
const APPLICATION_ID: u32 = 0x4759_4D42;

const READ_CONNECTIONS: u32 = 4;
/// How long to wait for a free connection.
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long SQLite waits for a lock held by another process.
const BUSY_TIMEOUT: Duration = Duration::from_secs(1);
const BEGIN_ATTEMPTS: u32 = 2;
/// How long the writer waits for the readers when the database closes. Must
/// leave the writer most of the time that `main` allows for both.
const READ_CLOSE_LIMIT: Duration = Duration::from_secs(2);

// The longest wait in `begin_write` must end before the request times out, so
// that the client gets the "try again" page.
const _: () = assert!(
    (ACQUIRE_TIMEOUT.as_secs() + BUSY_TIMEOUT.as_secs())
        * (BEGIN_ATTEMPTS as u64)
        < REQUEST_TIMEOUT.as_secs()
);

static MIGRATOR: Migrator = sqlx::migrate!();

/// A transaction that already holds the write lock. Dropping it rolls back.
pub type WriteTransaction = Transaction<'static, Sqlite>;

/// A cheap handle; clones share the same pools.
#[derive(Clone)]
pub struct Database {
    read: SqlitePool,
    write: SqlitePool,
}

impl Database {
    /// Creates and migrates a new database file, along with missing parent
    /// folders. Anything already at `path` is left untouched.
    pub async fn create(path: &Path) -> Result<(), DatabaseError> {
        create_with(path, &MIGRATOR).await
    }

    /// Opens an existing database and applies pending migrations. It never
    /// creates a file, and never changes one that is not ours.
    pub async fn open(path: &Path) -> Result<Self, DatabaseError> {
        let path = absolute(path)?;
        check_ours(&path)?;

        // The writer comes first because only it can switch the file to WAL.
        let write = pool(1)
            .connect_with(options(&path).journal_mode(SqliteJournalMode::Wal))
            .await?;
        MIGRATOR.run(&write).await?;
        let read = pool(READ_CONNECTIONS)
            .connect_with(options(&path).read_only(true))
            .await?;
        Ok(Self { read, write })
    }

    /// Connections that cannot change data. Use them for pages, never for a
    /// check that decides a write.
    pub fn read(&self) -> &SqlitePool {
        &self.read
    }

    /// Waits for the only write connection and takes the write lock, so
    /// everything read in the transaction stays true until it ends.
    pub async fn begin_write(&self) -> Result<WriteTransaction, DatabaseError> {
        let mut attempt = 1;
        loop {
            let result = self.write.begin_with("BEGIN IMMEDIATE").await;
            match result.map_err(DatabaseError::from) {
                // Another process has the lock. A full queue is not retried.
                Err(DatabaseError::Busy(sqlx::Error::Database(_)))
                    if attempt < BEGIN_ATTEMPTS =>
                {
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    /// Reads from the file itself; `SELECT 1` alone would not touch it.
    pub async fn check_ready(&self) -> Result<(), DatabaseError> {
        sqlx::query("SELECT 1 FROM sqlite_schema LIMIT 1")
            .fetch_one(&self.read)
            .await?;
        Ok(())
    }

    /// Closes both pools and waits for connections in use. The writer goes
    /// last, because only it can fold the WAL into the main file. Its turn
    /// comes even if a reader is stuck; its own wait has no limit.
    pub async fn close(&self) {
        self.close_within(READ_CLOSE_LIMIT).await;
    }

    async fn close_within(&self, read_limit: Duration) {
        // The call alone already refuses new work on both.
        let (read, write) = (self.read.close(), self.write.close());
        if time::timeout(read_limit, read).await.is_err() {
            tracing::warn!("a read connection is still in use");
        }
        write.await;
    }
}

fn file_error(path: &Path, source: io::Error) -> DatabaseError {
    DatabaseError::File {
        path: path.to_owned(),
        source,
    }
}

/// An absolute path is always a plain file name to SQLite, which would
/// otherwise give `:memory:` and `file:` a special meaning.
fn absolute(path: &Path) -> Result<PathBuf, DatabaseError> {
    path::absolute(path).map_err(|source| file_error(path, source))
}

/// The settings every connection has.
fn options(path: &Path) -> SqliteConnectOptions {
    SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(false)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
        .pragma("trusted_schema", "OFF")
}

fn pool(connections: u32) -> SqlitePoolOptions {
    SqlitePoolOptions::new()
        .max_connections(connections)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        // A local file has no stale connections to replace.
        .idle_timeout(None)
        .max_lifetime(None)
}

/// Builds the database under another name and gives it its real one only when
/// it is complete, so an interruption cannot leave half a database at `path`.
async fn create_with(
    path: &Path,
    migrator: &Migrator,
) -> Result<(), DatabaseError> {
    let path = absolute(path)?;
    refuse_existing(&path)?;
    let staging = staging_path(&path);
    create_private_file(&staging)
        .map_err(|source| file_error(&staging, source))?;

    let result = match initialise(&staging, migrator).await {
        Ok(()) => publish(&staging, &path),
        Err(error) => Err(error),
    };
    // Only the files of this run have this name. After a failure to remove
    // them, the first error is still the one worth reporting, and they do not
    // block another run.
    for file in database_files(&staging) {
        let _ = fs::remove_file(file);
    }
    result
}

/// Fails if there is a database file at `path`, or a journal: that can hold
/// committed data even when the main file is gone.
fn refuse_existing(path: &Path) -> Result<(), DatabaseError> {
    for file in database_files(path) {
        match fs::symlink_metadata(&file) {
            Ok(_) => return Err(DatabaseError::AlreadyExists { path: file }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(file_error(&file, source)),
        }
    }
    Ok(())
}

/// A new name in the same folder for every run, so that neither a run at the
/// same time nor the leftovers of a killed one can be in the way.
fn staging_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(format!(".init-{}.db", nanoid!()));
    name.into()
}

/// Gives the finished database its real name in one step. A hard link never
/// replaces an existing file, which `fs::rename` would do.
fn publish(staging: &Path, path: &Path) -> Result<(), DatabaseError> {
    // SQLite does this when it closes the file, but only as a default setting.
    OpenOptions::new()
        .write(true)
        .open(staging)
        .and_then(|file| file.sync_all())
        .map_err(|source| file_error(staging, source))?;
    // Again, for a journal that appeared in the meantime.
    refuse_existing(path)?;
    link(staging, path)?;

    // Stores the new name too. If that fails, a power cut can at worst undo
    // the creation, and then init-db can simply run again.
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        let _ = File::open(folder).and_then(|folder| folder.sync_all());
    }
    Ok(())
}

fn link(staging: &Path, path: &Path) -> Result<(), DatabaseError> {
    fs::hard_link(staging, path).map_err(|source| {
        let path = path.to_owned();
        match source.kind() {
            io::ErrorKind::AlreadyExists => {
                DatabaseError::AlreadyExists { path }
            }
            _ => DatabaseError::Publish { path, source },
        }
    })
}

/// The main file and every file that SQLite may keep next to it.
fn database_files(path: &Path) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|suffix| {
        let mut name = OsString::from(path);
        name.push(suffix);
        name.into()
    })
}

/// Fills the blank file at `path`, then closes it so that all of it, including
/// our mark, is in the main file.
async fn initialise(
    path: &Path,
    migrator: &Migrator,
) -> Result<(), DatabaseError> {
    let mut connection = options(path)
        .journal_mode(SqliteJournalMode::Wal)
        .connect()
        .await?;
    let migrated = migrator.run(&mut connection).await;
    // Also after a failure, because Windows cannot remove an open file.
    connection.close().await?;
    migrated?;
    check_ours(path)
}

/// Fails if anything is already there. New files and folders are for the
/// current account only; SQLite gives its `-wal` and `-shm` files the same
/// mode.
fn create_private_file(path: &Path) -> io::Result<()> {
    let mut folder = DirBuilder::new();
    folder.recursive(true);
    let mut file = OpenOptions::new();
    file.write(true).create_new(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        folder.mode(0o700);
        file.mode(0o600);
    }

    if let Some(parent) = path.parent() {
        folder.create(parent)?;
    }
    file.open(path).map(drop)
}

/// Reads the mark from the header without SQLite, which could already change
/// the file by opening it. Must run before a pool opens the same file: on Unix,
/// closing this handle would release the locks of the whole process.
fn check_ours(path: &Path) -> Result<(), DatabaseError> {
    const MAGIC: &[u8] = b"SQLite format 3\0";
    const HEADER_LENGTH: u64 = 100;

    let file = File::open(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => DatabaseError::Missing {
            path: path.to_owned(),
        },
        _ => file_error(path, source),
    })?;
    let mut header = Vec::new();
    file.take(HEADER_LENGTH)
        .read_to_end(&mut header)
        .map_err(|source| file_error(path, source))?;

    if header.is_empty() {
        return Err(DatabaseError::Blank {
            path: path.to_owned(),
        });
    }
    let ours = header.starts_with(MAGIC)
        && header.get(68..72) == Some(&APPLICATION_ID.to_be_bytes()[..]);
    if ours {
        Ok(())
    } else {
        Err(DatabaseError::NotOurs {
            path: path.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::test_support::{Folder, TestResult},
        sqlx::{
            SqlSafeStr,
            SqliteConnection,
            migrate::{Migration, MigrationType},
            query,
            query_scalar,
        },
        std::{
            error::Error,
            future::poll_fn,
            pin::pin,
            sync::Arc,
            task::Poll,
            thread,
            time::Instant,
        },
        tokio::{runtime::Builder, sync::Barrier, task::JoinSet},
    };

    /// A migrated database with one table to try things on.
    async fn with_items(folder: &Folder) -> Result<Database, Box<dyn Error>> {
        Database::create(&folder.file()).await?;
        let database = Database::open(&folder.file()).await?;
        let mut transaction = database.begin_write().await?;
        query(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT UNIQUE, \
             parent INTEGER REFERENCES items (id))",
        )
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(database)
    }

    async fn add_item(connection: &mut SqliteConnection) -> sqlx::Result<()> {
        query("INSERT INTO items DEFAULT VALUES")
            .execute(connection)
            .await?;
        Ok(())
    }

    async fn count_items(database: &Database) -> sqlx::Result<i64> {
        query_scalar("SELECT COUNT(*) FROM items")
            .fetch_one(database.read())
            .await
    }

    #[tokio::test]
    async fn create_makes_the_folders_and_a_database_that_opens() -> TestResult
    {
        let folder = Folder::new()?;
        let path = folder.0.join("new").join("folders").join("gym.db");
        Database::create(&path).await?;

        let database = Database::open(&path).await?;
        database.check_ready().await?;
        let mode: String = query_scalar("PRAGMA journal_mode")
            .fetch_one(database.read())
            .await?;
        assert_eq!(mode, "wal");
        database.close().await;
        assert!(database.check_ready().await.is_err());
        // The writer closed last, so the WAL is folded into the main file.
        for journal in &database_files(&path)[1..] {
            assert!(!journal.try_exists()?, "{journal:?}");
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_files_and_folders_are_private() -> TestResult {
        use std::os::unix::fs::PermissionsExt;

        let folder = Folder::new()?;
        let parent = folder.0.join("data");
        let path = parent.join("gym.db");
        Database::create(&path).await?;
        let database = Database::open(&path).await?;
        assert_eq!(fs::metadata(&parent)?.permissions().mode() & 0o777, 0o700);
        for name in ["gym.db", "gym.db-wal", "gym.db-shm"] {
            let mode = fs::metadata(parent.join(name))?.permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn create_leaves_an_existing_file_unchanged() -> TestResult {
        let folder = Folder::new()?;
        for content in ["", "someone's notes"] {
            fs::write(folder.file(), content)?;
            let result = Database::create(&folder.file()).await;
            assert!(matches!(result, Err(DatabaseError::AlreadyExists { .. })));
            assert_eq!(fs::read_to_string(folder.file())?, content);
            assert_eq!(folder.entries()?, 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn create_refuses_a_leftover_journal_and_keeps_it() -> TestResult {
        for suffix in ["-wal", "-shm", "-journal"] {
            let folder = Folder::new()?;
            let leftover = folder.0.join(format!("gym.db{suffix}"));
            fs::write(&leftover, "committed data")?;
            let result = Database::create(&folder.file()).await;
            assert!(
                matches!(&result, Err(DatabaseError::AlreadyExists { path })
                    if *path == leftover),
                "{suffix}: {result:?}"
            );
            assert_eq!(fs::read_to_string(&leftover)?, "committed data");
            assert_eq!(folder.entries()?, 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_create_leaves_nothing_that_blocks_the_next() -> TestResult
    {
        let folder = Folder::new()?;
        // The first breaks off halfway; the second does not set our mark.
        for sql in ["CREATE TABLE a (id); nonsense", "CREATE TABLE a (id)"] {
            let migrator = Migrator::with_migrations(vec![Migration::new(
                1,
                "test".into(),
                MigrationType::Simple,
                sql.into_sql_str(),
                false,
            )]);
            assert!(create_with(&folder.file(), &migrator).await.is_err());
            assert_eq!(folder.entries()?, 0, "{sql}");
        }
        Database::create(&folder.file()).await?;
        Ok(())
    }

    #[tokio::test]
    async fn leftovers_of_a_killed_run_do_not_block_the_next() -> TestResult {
        let folder = Folder::new()?;
        let path = folder.file();
        // What a run leaves behind when it is killed before it finishes.
        let killed = staging_path(&path);
        create_private_file(&killed)?;
        for file in database_files(&killed) {
            fs::write(file, "unfinished")?;
        }
        assert!(matches!(
            Database::open(&path).await,
            Err(DatabaseError::Missing { .. })
        ));

        Database::create(&path).await?;
        Database::open(&path).await?.close().await;
        // The leftovers were not ours to remove in this run.
        for file in database_files(&killed) {
            assert_eq!(fs::read_to_string(file)?, "unfinished");
        }
        assert_eq!(folder.entries()?, 5);
        Ok(())
    }

    #[tokio::test]
    async fn the_real_name_appears_only_when_the_database_is_complete()
    -> TestResult {
        let folder = Folder::new()?;
        let path = folder.file();
        let creating = async {
            Database::create(&path).await?;
            Ok::<_, Box<dyn Error>>(())
        };
        let mut creating = pin!(creating);
        // Looks after every step, which is also where a kill could happen.
        loop {
            let step = poll_fn(|cx| Poll::Ready(creating.as_mut().poll(cx)));
            let step = step.await;
            if path.try_exists()? {
                check_ours(&path)?;
                assert!(step.is_ready());
            }
            match step {
                Poll::Ready(result) => break result,
                Poll::Pending => tokio::task::yield_now().await,
            }
        }
    }

    // Threads of their own, as SQLx cannot move a migration between threads.
    #[tokio::test]
    async fn of_two_creates_at_once_exactly_one_succeeds() -> TestResult {
        for _ in 0..10 {
            let folder = Folder::new()?;
            let start = std::sync::Barrier::new(2);
            let run = || -> io::Result<Result<(), DatabaseError>> {
                let runtime =
                    Builder::new_current_thread().enable_all().build()?;
                start.wait();
                Ok(runtime.block_on(Database::create(&folder.file())))
            };
            let results = thread::scope(|scope| {
                let runs = [scope.spawn(run), scope.spawn(run)];
                runs.map(thread::ScopedJoinHandle::join)
            });

            let mut created = 0;
            for result in results {
                match result.map_err(|_| "a run panicked")?? {
                    Ok(()) => created += 1,
                    Err(DatabaseError::AlreadyExists { .. }) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            assert_eq!(created, 1);
            assert_eq!(folder.entries()?, 1);
            let database = Database::open(&folder.file()).await?;
            database.check_ready().await?;
            database.close().await;
        }
        Ok(())
    }

    #[test]
    fn publishing_never_replaces_a_file() -> TestResult {
        let folder = Folder::new()?;
        let staging = staging_path(&folder.file());
        fs::write(&staging, "new")?;
        fs::write(folder.file(), "theirs")?;
        // `link` itself: the check before it cannot see a file in time.
        for result in [
            link(&staging, &folder.file()),
            publish(&staging, &folder.file()),
        ] {
            assert!(matches!(result, Err(DatabaseError::AlreadyExists { .. })));
            assert_eq!(fs::read_to_string(folder.file())?, "theirs");
        }

        // Any other failure is told apart and leaves nothing either.
        fs::remove_file(folder.file())?;
        let missing = folder.0.join("missing");
        let result = link(&missing, &folder.file());
        assert!(matches!(result, Err(DatabaseError::Publish { .. })));
        assert!(!folder.file().try_exists()?);

        publish(&staging, &folder.file())?;
        assert_eq!(fs::read_to_string(folder.file())?, "new");
        Ok(())
    }

    #[tokio::test]
    async fn a_stuck_reader_does_not_keep_the_writer_from_closing() -> TestResult
    {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut stuck = database.read().acquire().await?;

        // Without a limit for the readers, only the outer one ends this.
        let closing = database.close_within(Duration::from_millis(1));
        time::timeout(ACQUIRE_TIMEOUT, closing).await?;
        assert!(database.read.is_closed() && database.write.is_closed());
        assert_eq!(database.write.size(), 0);

        // The reader was not cut off, only refused as a reason to wait.
        query("SELECT 1").execute(&mut *stuck).await?;
        drop(stuck);
        database.close().await;
        assert_eq!(database.read.size(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn open_refuses_a_missing_file_and_does_not_create_it() -> TestResult
    {
        let folder = Folder::new()?;
        let result = Database::open(&folder.file()).await;
        assert!(matches!(result, Err(DatabaseError::Missing { .. })));
        assert_eq!(folder.entries()?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn open_refuses_a_blank_file() -> TestResult {
        let folder = Folder::new()?;
        fs::write(folder.file(), "")?;
        let result = Database::open(&folder.file()).await;
        assert!(matches!(&result, Err(error @ DatabaseError::Blank { .. })
            if ["-wal", "-shm", "-journal", "init-db"]
                .iter()
                .all(|word| error.to_string().contains(word))));
        assert_eq!(fs::read(folder.file())?, b"");
        Ok(())
    }

    #[tokio::test]
    async fn open_leaves_somebody_elses_file_unchanged() -> TestResult {
        let folder = Folder::new()?;
        let mut other = SqliteConnectOptions::new()
            .filename(folder.file())
            .create_if_missing(true)
            .connect()
            .await?;
        query("CREATE TABLE theirs (id INTEGER)")
            .execute(&mut other)
            .await?;
        other.close().await?;
        let database_file = fs::read(folder.file())?;

        for content in [database_file, b"not a database".to_vec()] {
            fs::write(folder.file(), &content)?;
            let result = Database::open(&folder.file()).await;
            assert!(matches!(result, Err(DatabaseError::NotOurs { .. })));
            assert_eq!(fs::read(folder.file())?, content);
            assert_eq!(folder.entries()?, 1);
        }
        Ok(())
    }

    #[tokio::test]
    async fn opening_again_keeps_data_and_does_not_repeat_migrations()
    -> TestResult {
        async fn applied(
            database: &Database,
        ) -> sqlx::Result<Vec<(i64, String, i64)>> {
            sqlx::query_as(
                "SELECT version, installed_on, execution_time FROM \
                 _sqlx_migrations ORDER BY version",
            )
            .fetch_all(database.read())
            .await
        }

        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut transaction = database.begin_write().await?;
        add_item(&mut transaction).await?;
        transaction.commit().await?;
        let before = applied(&database).await?;
        assert_eq!(before.len(), MIGRATOR.iter().count());
        database.close().await;

        let database = Database::open(&folder.file()).await?;
        assert_eq!(applied(&database).await?, before);
        assert_eq!(count_items(&database).await?, 1);
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_read_pool_cannot_write() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let refused = query("INSERT INTO items DEFAULT VALUES")
            .execute(database.read())
            .await;
        assert!(matches!(
            refused,
            Err(sqlx::Error::Database(error))
                if error.message().contains("readonly")
        ));

        let mut transaction = database.begin_write().await?;
        add_item(&mut transaction).await?;
        transaction.commit().await?;
        assert_eq!(count_items(&database).await?, 1);
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn every_connection_has_the_safe_settings() -> TestResult {
        async fn settings(
            connection: &mut SqliteConnection,
        ) -> sqlx::Result<(i64, i64, i64)> {
            Ok((
                query_scalar("PRAGMA foreign_keys")
                    .fetch_one(&mut *connection)
                    .await?,
                query_scalar("PRAGMA trusted_schema")
                    .fetch_one(&mut *connection)
                    .await?,
                query_scalar("PRAGMA busy_timeout")
                    .fetch_one(&mut *connection)
                    .await?,
            ))
        }

        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut writer = database.begin_write().await?;
        assert_eq!(settings(&mut writer).await?, (1, 0, 1000));
        writer.rollback().await?;

        // Held together, so each one is a different connection.
        let mut readers = Vec::new();
        for _ in 0..READ_CONNECTIONS {
            let mut reader = database.read().acquire().await?;
            assert_eq!(settings(&mut reader).await?, (1, 0, 1000));
            readers.push(reader);
        }
        drop(readers);
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_broken_constraint_is_a_failure_that_hides_the_value()
    -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut transaction = database.begin_write().await?;
        let orphan = query("INSERT INTO items (parent) VALUES (?)")
            .bind(99)
            .execute(&mut *transaction)
            .await;
        assert!(matches!(
            orphan.map_err(DatabaseError::from),
            Err(DatabaseError::Failed(_))
        ));

        let insert = "INSERT INTO items (name) VALUES (?)";
        query(insert)
            .bind("marker")
            .execute(&mut *transaction)
            .await?;
        let duplicate = query(insert)
            .bind("marker")
            .execute(&mut *transaction)
            .await
            .map_err(DatabaseError::from);
        assert!(matches!(&duplicate, Err(DatabaseError::Failed(error))
            if !format!("{error} {error:?}").contains("marker")));
        transaction.rollback().await?;
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn reads_continue_during_a_write_and_do_not_see_it() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut transaction = database.begin_write().await?;
        add_item(&mut transaction).await?;
        assert_eq!(count_items(&database).await?, 0);
        transaction.commit().await?;
        assert_eq!(count_items(&database).await?, 1);
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn dropping_a_transaction_rolls_back() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut transaction = database.begin_write().await?;
        add_item(&mut transaction).await?;
        drop(transaction);

        // Also shows that the connection is usable again.
        database.begin_write().await?.commit().await?;
        assert_eq!(count_items(&database).await?, 0);
        database.close().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_writers_all_succeed_in_turn() -> TestResult {
        const WRITERS: u32 = 40;

        /// Loses an update if two writers can read the same count.
        async fn add_next(database: &Database) -> Result<(), DatabaseError> {
            let mut transaction = database.begin_write().await?;
            let count: i64 = query_scalar("SELECT COUNT(*) FROM items")
                .fetch_one(&mut *transaction)
                .await?;
            query("INSERT INTO items (id) VALUES (?)")
                .bind(count + 1)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            Ok(())
        }

        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let start = Arc::new(Barrier::new(usize::try_from(WRITERS)?));
        let mut writers = JoinSet::new();
        for _ in 0..WRITERS {
            let (database, start) = (database.clone(), start.clone());
            writers.spawn(async move {
                start.wait().await;
                add_next(&database).await
            });
        }
        while let Some(result) = writers.join_next().await {
            result??;
        }
        assert_eq!(count_items(&database).await?, i64::from(WRITERS));
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_cancelled_begin_leaves_the_writer_usable() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut outside = options(&folder.file()).connect().await?;
        let lock = outside.begin_with("BEGIN IMMEDIATE").await?;

        // The lock is never free here, so this always stops during the wait
        // for it. BEGIN itself goes on, and succeeds once the lock is free.
        let cancelled = time::timeout(BUSY_TIMEOUT / 4, database.begin_write());
        assert!(cancelled.await.is_err());
        lock.rollback().await?;

        let mut transaction = database.begin_write().await?;
        add_item(&mut transaction).await?;
        transaction.commit().await?;
        assert_eq!(count_items(&database).await?, 1);
        // The write lock was not left behind either.
        outside
            .begin_with("BEGIN IMMEDIATE")
            .await?
            .rollback()
            .await?;
        outside.close().await?;
        database.close().await;
        Ok(())
    }

    // SQLite waits in real time, so this test takes as long as the retries do.
    #[tokio::test]
    async fn a_lock_held_by_another_process_ends_in_busy() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let mut outside = options(&folder.file()).connect().await?;
        let lock = outside.begin_with("BEGIN IMMEDIATE").await?;

        let started = Instant::now();
        let refused = database.begin_write().await;
        let waited = started.elapsed();
        assert!(matches!(
            refused,
            Err(DatabaseError::Busy(sqlx::Error::Database(_)))
        ));
        // Longer than one wait, so BEGIN was retried.
        assert!(waited > BUSY_TIMEOUT.mul_f32(1.5), "waited {waited:?}");
        assert!(waited < Duration::from_secs(10), "waited {waited:?}");

        lock.rollback().await?;
        outside.close().await?;
        database.begin_write().await?.commit().await?;
        database.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_full_write_queue_ends_in_busy() -> TestResult {
        let folder = Folder::new()?;
        let database = with_items(&folder).await?;
        let holder = database.begin_write().await?;

        // Only the queue timer is left to wait for, so paused time jumps to it.
        time::pause();
        let started = time::Instant::now();
        let refused = database.begin_write().await;
        let waited = started.elapsed();
        time::resume();

        assert!(matches!(
            refused,
            Err(DatabaseError::Busy(sqlx::Error::PoolTimedOut))
        ));
        assert!(
            waited >= ACQUIRE_TIMEOUT && waited < ACQUIRE_TIMEOUT * 2,
            "waited {waited:?}"
        );
        holder.commit().await?;
        database.begin_write().await?.commit().await?;
        database.close().await;
        Ok(())
    }
}
