//! A stop while requests are still at work, with the real middleware, database
//! and server.

mod common;

use {
    axum::{Router, extract::Request, routing::post},
    common::{TestApp, TestResult},
    gym_booking::{
        error::{AppResult, DatabaseError},
        infrastructure::database::Database,
        server::{self, Shutdown},
        web,
    },
    std::{
        future,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    },
    tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::Notify,
        time,
    },
};

/// Short, as the requests here never finish by themselves.
const DRAIN_LIMIT: Duration = Duration::from_millis(100);
/// Real time, only so that a broken server fails instead of hanging.
const GIVE_UP: Duration = Duration::from_secs(5);

/// Records that the handler holding it was dropped.
struct OnDrop(Arc<AtomicBool>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct Unfinished {
    database: Database,
    entered: Arc<Notify>,
    dropped: Arc<AtomicBool>,
}

impl Unfinished {
    /// Changes a row in a write transaction and never gets to the commit.
    async fn write(self) -> AppResult<()> {
        let _guard = OnDrop(self.dropped);
        let mut transaction = self.database.begin_write().await?;
        sqlx::query("INSERT INTO notes VALUES ('unfinished')")
            .execute(&mut *transaction)
            .await
            .map_err(DatabaseError::from)?;
        self.entered.notify_one();
        future::pending::<()>().await;
        transaction.commit().await.map_err(DatabaseError::from)?;
        Ok(())
    }
}

async fn run(database: &Database, sql: &'static str) -> TestResult {
    let mut transaction = database.begin_write().await?;
    sqlx::query(sql).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok(())
}

/// Serves `sent`, asks for a stop once its handler holds the write lock, and
/// then closes and reopens the database.
async fn stop_during_a_write(sent: &str) -> TestResult {
    let test = TestApp::new("development").await?;
    let journal = test.folder.0.join("gym.db-wal");
    run(&test.database, "CREATE TABLE notes (text TEXT)").await?;
    run(&test.database, "INSERT INTO notes VALUES ('committed')").await?;

    let unfinished = Unfinished {
        database: test.database.clone(),
        entered: Arc::default(),
        dropped: Arc::default(),
    };
    let (entered, dropped) =
        (unfinished.entered.clone(), unfinished.dropped.clone());
    let without_body = {
        let unfinished = unfinished.clone();
        post(move || unfinished.clone().write())
    };
    // The handler gets the request and never reads its body.
    let unread_body = post(move |_unread: Request| unfinished.clone().write());
    let app = web::with_middleware(
        Router::new()
            .route("/write", without_body)
            .route("/unread", unread_body),
        test.state.clone(),
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let mut client = TcpStream::connect(listener.local_addr()?).await?;
    client.write_all(sent.as_bytes()).await?;
    let shutdown = async move { entered.notified().await };
    let served = server::serve(listener, app, shutdown, DRAIN_LIMIT);
    let outcome = time::timeout(GIVE_UP, served).await??;
    // Without an `.await` in between, which would give the handler time to end
    // after `serve` had returned.
    assert!(dropped.load(Ordering::SeqCst), "still running: {sent}");
    assert_eq!(outcome, Shutdown::LimitReached);

    time::timeout(GIVE_UP, test.database.close())
        .await
        .map_err(|_| "the database did not close")?;
    assert!(!journal.try_exists()?, "a journal is left: {sent}");
    // The connection was cut without an answer.
    let mut answer = Vec::new();
    let _ = time::timeout(GIVE_UP, client.read_to_end(&mut answer)).await?;
    assert_eq!(answer, b"", "{sent}");

    let reopened = Database::open(&test.folder.file()).await?;
    let notes: Vec<String> = sqlx::query_scalar("SELECT text FROM notes")
        .fetch_all(reopened.read())
        .await?;
    assert_eq!(notes, ["committed"], "{sent}");
    reopened.close().await;
    assert!(!journal.try_exists()?, "a journal is left: {sent}");
    Ok(())
}

#[tokio::test]
async fn a_write_still_open_at_the_limit_is_cancelled_and_rolled_back()
-> TestResult {
    stop_during_a_write("POST /write HTTP/1.1\r\nHost: test\r\n\r\n").await
}

// With an unread body, Hyper does not look at the connection any more.
#[tokio::test]
async fn a_write_with_an_unread_body_is_cancelled_at_the_limit_too()
-> TestResult {
    stop_during_a_write(
        "POST /unread HTTP/1.1\r\nHost: test\r\nContent-Length: 10\r\n\r\nabc",
    )
    .await
}
