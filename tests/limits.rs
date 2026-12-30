//! The limits and failures of the middleware, shown with small test routes
//! behind `web::with_middleware`.

mod common;

use {
    axum::{
        Router,
        body::{Body, Bytes, HttpBody},
        extract::{Path, Request},
        http::Method,
        routing::{get as on_get, post},
    },
    common::{
        Logs,
        NOT_CACHED,
        Reply,
        TestApp,
        TestResult,
        assert_error_page,
        assert_safe_headers,
        get,
        request,
        send,
        without_log_ids,
    },
    gym_booking::{
        error::{AppError, AppResult, DatabaseError},
        infrastructure::database::Database,
        server::{self, DRAIN_LIMIT, Shutdown},
        web,
    },
    sqlx::{ConnectOptions, Connection, sqlite::SqliteConnectOptions},
    std::{future, io, net::SocketAddr, sync::Arc, time::Duration},
    tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{Notify, Semaphore, oneshot},
        task::{JoinHandle, JoinSet},
        time,
    },
    tracing::Level,
};

/// 64 KiB and 10 seconds, as `docs/ARCHITECTURE.md` section 4 states them.
const BODY_LIMIT: usize = 64 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);
const REQUEST_LIMIT: u32 = 256;

/// Real time, only so that a broken limit fails instead of hanging.
const GIVE_UP: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------- body size

/// The real server on a free port.
struct Serving {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    server: JoinHandle<io::Result<Shutdown>>,
}

/// Dropping the runtime at the end of a test ends a server not stopped before.
async fn serve(app: Router) -> TestResult<Serving> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel::<()>();
    let shutdown = async move {
        let _ = stopped.await;
    };
    let server =
        tokio::spawn(server::serve(listener, app, shutdown, DRAIN_LIMIT));
    Ok(Serving {
        address,
        stop,
        server,
    })
}

/// Answers `/echo` with the length it read and says when the handler of
/// `/upload` has started.
async fn start_server(
    test: &TestApp,
    entered: Arc<Notify>,
) -> TestResult<(SocketAddr, oneshot::Sender<()>)> {
    let echo = async |body: Bytes| body.len().to_string();
    let upload = async move |request: Request| {
        entered.notify_one();
        match axum::body::to_bytes(request.into_body(), usize::MAX).await {
            Ok(body) => body.len().to_string(),
            Err(_) => "unread".to_owned(),
        }
    };
    let app = web::with_middleware(
        Router::new()
            .route("/echo", post(echo))
            .route("/upload", post(upload)),
        test.state.clone(),
    );
    let serving = serve(app).await?;
    Ok((serving.address, serving.stop))
}

async fn read_reply(stream: &mut TcpStream) -> TestResult<Reply> {
    let mut received = Vec::new();
    let mut chunk = [0; 4096];
    while !Reply::is_complete(&received) {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        received.extend_from_slice(&chunk[..read]);
    }
    Reply::parse(&received)
}

async fn exchange(address: SocketAddr, sent: &[u8]) -> TestResult<Reply> {
    let mut stream = TcpStream::connect(address).await?;
    stream.write_all(sent).await?;
    time::timeout(GIVE_UP, read_reply(&mut stream)).await?
}

const HEAD: &str = "POST /echo HTTP/1.1\r\nHost: test\r\nConnection: close\r\n";

fn declared(length: usize, body: usize) -> Vec<u8> {
    let mut sent =
        format!("{HEAD}Content-Length: {length}\r\n\r\n").into_bytes();
    sent.resize(sent.len() + body, b'a');
    sent
}

/// `length` bytes in chunks of at most 10,000. When `finished` is false the
/// request stops right after the last byte, so the server has not seen the end.
fn chunked(length: usize, finished: bool) -> Vec<u8> {
    let mut sent =
        format!("{HEAD}Transfer-Encoding: chunked\r\n\r\n").into_bytes();
    let mut left = length;
    while left > 0 {
        let size = left.min(10_000);
        sent.extend_from_slice(format!("{size:x}\r\n").as_bytes());
        sent.resize(sent.len() + size, b'a');
        left -= size;
        if left > 0 || finished {
            sent.extend_from_slice(b"\r\n");
        }
    }
    if finished {
        sent.extend_from_slice(b"0\r\n\r\n");
    }
    sent
}

#[tokio::test]
async fn a_body_with_a_declared_length_is_accepted_up_to_64_kib() -> TestResult
{
    let test = TestApp::new("development").await?;
    let (address, _stop) = start_server(&test, Arc::default()).await?;

    let at = exchange(address, &declared(BODY_LIMIT, BODY_LIMIT)).await?;
    assert_eq!((at.status, at.body), (200, BODY_LIMIT.to_string()));

    // Refused on the declared length alone: not one byte of the body is sent.
    let over = exchange(address, &declared(BODY_LIMIT + 1, 0)).await?;
    assert_error_page(&over, 413, &test.folder.0);
    assert_safe_headers(&over, false, NOT_CACHED);
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_streamed_body_is_accepted_up_to_64_kib() -> TestResult {
    let test = TestApp::new("development").await?;
    let (address, _stop) = start_server(&test, Arc::default()).await?;

    let at = exchange(address, &chunked(BODY_LIMIT, true)).await?;
    assert_eq!((at.status, at.body), (200, BODY_LIMIT.to_string()));

    // Refused at the byte that is too many, without waiting for the end.
    let over = exchange(address, &chunked(BODY_LIMIT + 1, false)).await?;
    assert_error_page(&over, 413, &test.folder.0);
    assert_safe_headers(&over, false, NOT_CACHED);
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_body_of_unknown_length_is_limited_inside_the_router() -> TestResult {
    let test = TestApp::new("development").await?;
    let app = web::with_middleware(
        Router::new()
            .route("/echo", post(async |body: Bytes| body.len().to_string())),
        test.state.clone(),
    );
    for (length, status) in [(BODY_LIMIT, 200), (BODY_LIMIT + 1, 413)] {
        let stream = Body::from(vec![b'a'; length]).into_data_stream();
        let mut sent = request(Method::POST, "/echo")?;
        *sent.body_mut() = Body::from_stream(stream);
        assert_eq!(sent.body().size_hint().exact(), None);
        let reply = send(&app, sent).await?;
        assert_eq!(reply.status, status, "{length}");
        assert_safe_headers(&reply, false, NOT_CACHED);
    }
    test.close().await;
    Ok(())
}

// ---------------------------------------------------------------- time

/// The page for a request that ran out of time. It must not blame the client's
/// connection, as the server may have been the slow one.
fn assert_timeout_page(reply: &Reply, test: &TestApp) {
    assert_error_page(reply, 408, &test.folder.0);
    assert_safe_headers(reply, false, NOT_CACHED);
    let body = reply.body_without_id();
    for text in [
        "The request took too long",
        "The request could not be finished in time. Please try again later.",
    ] {
        assert!(body.contains(text), "{body}");
    }
    assert!(!body.to_lowercase().contains("connection"), "{body}");
}

#[tokio::test]
async fn a_request_may_take_10_seconds_and_no_longer() -> TestResult {
    let test = TestApp::new("development").await?;
    let sleeping = async |Path(millis): Path<u64>| {
        time::sleep(Duration::from_millis(millis)).await;
        "finished"
    };
    let app = web::with_middleware(
        Router::new().route("/sleep/{millis}", on_get(sleeping)),
        test.state.clone(),
    );
    time::pause();

    let margin = Duration::from_millis(5);
    let just_under = (TIME_LIMIT - margin).as_millis();
    let in_time = get(&app, &format!("/sleep/{just_under}")).await?;
    assert_eq!((in_time.status, in_time.body.as_str()), (200, "finished"));

    let just_over = (TIME_LIMIT + margin).as_millis();
    for millis in [just_over, u128::from(u64::MAX / 2)] {
        let started = time::Instant::now();
        let late = get(&app, &format!("/sleep/{millis}")).await?;
        let waited = started.elapsed();
        assert!(waited >= TIME_LIMIT && waited <= TIME_LIMIT + margin);
        assert_timeout_page(&late, &test);
    }
    time::resume();
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_body_that_never_arrives_ends_in_the_timeout_page() -> TestResult {
    let test = TestApp::new("development").await?;
    let entered = Arc::new(Notify::new());
    let (address, _stop) = start_server(&test, entered.clone()).await?;

    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(
            b"POST /upload HTTP/1.1\r\nHost: test\r\nContent-Length: 10\r\n\r\n",
        )
        .await?;
    time::timeout(GIVE_UP, entered.notified()).await?;

    // Only timers are left to wait for, so paused time jumps to the next one.
    // Only the request's limit answers; the connection's own just closes.
    time::pause();
    let late = read_reply(&mut stream).await?;
    time::resume();

    assert_timeout_page(&late, &test);
    test.close().await;
    Ok(())
}

// ---------------------------------------------------------------- how many

/// Requests to `/hold` say that they are running and then wait to be released.
struct Held {
    app: Router,
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
    running: JoinSet<TestSend>,
}

type TestSend = Result<u16, String>;

impl Held {
    fn new(test: &TestApp) -> Self {
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let hold = {
            let (entered, release) = (entered.clone(), release.clone());
            async move || {
                entered.add_permits(1);
                if let Ok(permit) = release.acquire().await {
                    permit.forget();
                }
                "released"
            }
        };
        let routes = Router::new()
            .route("/hold", on_get(hold))
            .route("/quick", on_get(async || "quick"));
        Self {
            app: web::with_middleware(routes, test.state.clone()),
            entered,
            release,
            running: JoinSet::new(),
        }
    }

    /// Starts `count` requests and returns once every one is in the handler.
    async fn fill(&mut self, count: u32) -> TestResult {
        for _ in 0..count {
            let app = self.app.clone();
            self.running.spawn(async move {
                let reply = get(&app, "/hold").await;
                reply.map(|r| r.status).map_err(|e| e.to_string())
            });
        }
        let all = self.entered.acquire_many(count);
        time::timeout(GIVE_UP, all)
            .await
            .map_err(|_| "not every request was let in")??
            .forget();
        Ok(())
    }

    async fn statuses(&mut self) -> TestResult<Vec<u16>> {
        let mut statuses = Vec::new();
        while let Some(status) = self.running.join_next().await {
            statuses.push(status??);
        }
        Ok(statuses)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exactly_256_requests_run_at_once_and_health_still_answers()
-> TestResult {
    let test = TestApp::new("development").await?;
    let mut held = Held::new(&test);

    // All but one place taken: the last one is still free.
    held.fill(REQUEST_LIMIT - 1).await?;
    assert_eq!(get(&held.app, "/quick").await?.status, 200);
    held.fill(1).await?;

    for _ in 0..3 {
        // Without a limit this request would be held, not refused.
        for path in ["/quick", "/hold"] {
            let refused = time::timeout(GIVE_UP, get(&held.app, path))
                .await
                .map_err(|_| "the request was let in")??;
            assert_error_page(&refused, 503, &test.folder.0);
            assert_safe_headers(&refused, false, NOT_CACHED);
            assert!(refused.body.contains("The server is busy"));
        }
        let health = get(&held.app, "/health").await?;
        assert_eq!((health.status, health.body.as_str()), (200, "ok"));
        assert_safe_headers(&health, false, NOT_CACHED);
    }

    held.release.add_permits(usize::try_from(REQUEST_LIMIT)?);
    assert_eq!(held.statuses().await?, [200; REQUEST_LIMIT as usize]);
    assert_eq!(get(&held.app, "/quick").await?.status, 200);
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn requests_that_time_out_or_are_dropped_give_their_places_back()
-> TestResult {
    let test = TestApp::new("development").await?;
    let mut held = Held::new(&test);

    // Dropped, as when a client goes away.
    held.fill(REQUEST_LIMIT).await?;
    assert_eq!(get(&held.app, "/quick").await?.status, 503);
    held.running.shutdown().await;
    held.fill(REQUEST_LIMIT).await?;

    // Timed out.
    assert_eq!(get(&held.app, "/quick").await?.status, 503);
    time::pause();
    assert_eq!(held.statuses().await?, [408; REQUEST_LIMIT as usize]);
    time::resume();
    held.fill(REQUEST_LIMIT).await?;

    held.running.shutdown().await;
    test.close().await;
    Ok(())
}

// ---------------------------------------------------------------- disconnect

/// Says when the future that holds it is dropped.
struct OnDrop(Arc<Notify>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[tokio::test]
async fn a_client_that_disconnects_leaves_one_finished_line_without_its_text()
-> TestResult {
    let test = TestApp::new("development").await?;
    let entered = Arc::new(Notify::new());
    let gone = Arc::new(Notify::new());
    let handler = {
        let (entered, gone) = (entered.clone(), gone.clone());
        // The body is read first, as an unread one would hide the disconnect.
        async move |_body: Bytes| {
            let _gone = OnDrop(gone);
            entered.notify_one();
            future::pending::<()>().await;
        }
    };
    let app = web::with_middleware(
        Router::new().route("/abandon/{value}", post(handler)),
        test.state.clone(),
    );
    // The test has one thread, so this also captures what the server logs.
    let logs = Logs::default();
    let guard = logs.capture(Level::TRACE);
    let serving = serve(app).await?;

    let mut client = TcpStream::connect(serving.address).await?;
    client
        .write_all(
            b"POST /abandon/zqzq-path?q=zqzq-query HTTP/1.1\r\n\
              Host: zqzq-host\r\nX-Zqzq-Name: zqzq-value\r\n\
              X-Request-Id: zqzq-id\r\nCookie: id=zqzq-cookie\r\n\
              Content-Length: 9\r\n\r\nzqzq-body",
        )
        .await?;
    time::timeout(GIVE_UP, entered.notified()).await?;
    drop(client);
    // Sooner than the request's own limit, so it is the disconnect.
    time::timeout(GIVE_UP, gone.notified())
        .await
        .map_err(|_| "the handler was not dropped")?;

    // Nothing can be logged once the server has ended.
    let _ = serving.stop.send(());
    let outcome = time::timeout(GIVE_UP, serving.server).await???;
    assert_eq!(outcome, Shutdown::Drained);
    drop(guard);

    let logs = logs.text();
    let finished: Vec<_> = logs
        .lines()
        .filter(|line| line.contains("request finished"))
        .collect();
    assert_eq!(finished.len(), 1, "{logs}");
    for expected in [
        "request{id=",
        "method=\"POST\"",
        "route=\"/abandon/{value}\"",
        "status=\"no response\"",
    ] {
        assert!(finished[0].contains(expected), "{expected}: {logs}");
    }
    let searched = without_log_ids(&logs).to_lowercase();
    assert!(!searched.contains("zqzq"), "{logs}");
    test.close().await;
    Ok(())
}

// ---------------------------------------------------------------- database

const MARKER: &str = "marker_7f3a";

/// Writes through the real write pool, as a service would.
async fn write(database: Database) -> AppResult<&'static str> {
    let transaction = database.begin_write().await?;
    transaction.commit().await.map_err(DatabaseError::from)?;
    Ok("written")
}

/// Runs `sql` on the pool that pages read through.
async fn run(database: Database, sql: &'static str) -> AppResult<&'static str> {
    sqlx::query(sql)
        .execute(database.read())
        .await
        .map_err(|error| AppError::from(DatabaseError::from(error)))?;
    Ok("done")
}

fn database_app(test: &TestApp) -> Router {
    let route = |sql: &'static str| {
        let database = test.database.clone();
        on_get(move || run(database.clone(), sql))
    };
    let database = test.database.clone();
    let routes = Router::new()
        .route("/write", on_get(move || write(database.clone())))
        .route("/no-such-table", route("SELECT id FROM marker_7f3a"))
        .route("/read-only", route("CREATE TABLE marker_7f3a (id INTEGER)"));
    web::with_middleware(routes, test.state.clone())
}

/// The safe page, and one log line that has the request ID and the reason.
fn assert_failed(
    reply: &Reply,
    status: u16,
    test: &TestApp,
    logs: &str,
    reason: &str,
) {
    assert_error_page(reply, status, &test.folder.0);
    assert_safe_headers(reply, false, NOT_CACHED);
    // Without the request ID, which is random and could spell a short word.
    let body = reply.body_without_id();
    for detail in [MARKER, reason, "locked", "pool", "readonly", "table"] {
        assert!(!body.contains(detail), "{detail}: {body}");
    }
    let lines: Vec<_> = logs
        .lines()
        .filter(|line| line.contains(reply.request_id()))
        .collect();
    assert_eq!(lines.len(), 1, "{logs}");
    assert!(lines[0].contains(reason), "{logs}");
}

#[tokio::test]
async fn a_full_write_queue_gives_503_without_details() -> TestResult {
    let test = TestApp::new("development").await?;
    let app = database_app(&test);
    let holder = test.database.begin_write().await?;
    let logs = Logs::default();
    let guard = logs.capture(Level::WARN);

    // Only the queue timer is left to wait for, so paused time jumps to it.
    time::pause();
    let busy = get(&app, "/write").await?;
    time::resume();
    drop(guard);

    let reason = "the database is busy";
    assert_failed(&busy, 503, &test, &logs.text(), reason);
    assert!(busy.body.contains("The server is busy"));

    holder.commit().await?;
    assert_eq!(get(&app, "/write").await?.body, "written");
    test.close().await;
    Ok(())
}

// SQLite waits for another process in real time, about two seconds here.
#[tokio::test]
async fn a_lock_held_from_outside_gives_503_without_details() -> TestResult {
    let test = TestApp::new("development").await?;
    let app = database_app(&test);
    let mut outside = SqliteConnectOptions::new()
        .filename(test.folder.file())
        .connect()
        .await?;
    let lock = outside.begin_with("BEGIN IMMEDIATE").await?;
    let logs = Logs::default();
    let guard = logs.capture(Level::WARN);

    let busy = get(&app, "/write").await?;
    drop(guard);

    let reason = "the database is busy";
    assert_failed(&busy, 503, &test, &logs.text(), reason);

    lock.rollback().await?;
    outside.close().await?;
    assert_eq!(get(&app, "/write").await?.body, "written");
    test.close().await;
    Ok(())
}

#[tokio::test]
async fn a_broken_database_gives_500_without_details() -> TestResult {
    let test = TestApp::new("development").await?;
    let app = database_app(&test);
    let logs = Logs::default();
    let guard = logs.capture(Level::ERROR);

    let no_table = get(&app, "/no-such-table").await?;
    let read_only = get(&app, "/read-only").await?;
    assert_eq!(get(&app, "/write").await?.body, "written");
    test.database.close().await;
    let closed = get(&app, "/write").await?;
    drop(guard);

    let logs = logs.text();
    let failed = "the database failed";
    for reply in [&no_table, &read_only, &closed] {
        assert_failed(reply, 500, &test, &logs, failed);
        assert!(reply.body.contains("Something went wrong"));
    }
    // The log has what the client must not see.
    assert!(logs.contains(&format!("no such table: {MARKER}")), "{logs}");
    assert!(logs.contains("readonly"), "{logs}");
    Ok(())
}
