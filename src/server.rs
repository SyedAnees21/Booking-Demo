//! Runs the HTTP server and stops it within a fixed time.

mod connections;

use {
    self::connections::{BoundedListener, MAX_CONNECTIONS},
    axum::{
        Router,
        extract::{Request, State},
        http::StatusCode,
        middleware::{Next, from_fn_with_state},
        response::{IntoResponse, Response},
    },
    std::{future::Future, io, time::Duration},
    tokio::{
        net::TcpListener,
        sync::{oneshot, watch},
        time,
    },
};

/// How long requests that are already running may take after a shutdown is
/// requested.
pub const DRAIN_LIMIT: Duration = Duration::from_secs(10);

/// How long to wait for cancelled work to end. It ends at its next `.await`, so
/// only a handler that blocks its thread can use this up.
const CANCEL_LIMIT: Duration = Duration::from_secs(2);

/// How a requested shutdown ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub enum Shutdown {
    /// Every connection finished.
    Drained,
    /// The limit passed first, and the remaining work was cancelled.
    LimitReached,
}

/// Becomes `true` when everything must end. Each connection and each request
/// holds one, so the sender also knows when all of them are gone.
type Stop = watch::Receiver<bool>;

async fn stopped(stop: &mut Stop) {
    // An error means that `serve` itself was dropped, which is also a stop.
    let _ = stop.wait_for(|stop| *stop).await;
}

/// Serves `router` until `shutdown` completes, then stops accepting connections
/// and waits at most `drain_limit` for running requests, so a slow client
/// cannot keep the process alive. What is left is cancelled: when this returns,
/// no handler is running and none can start. The exception is a handler that
/// blocks its thread, which cannot be cancelled and is logged.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    drain_limit: Duration,
) -> io::Result<Shutdown> {
    run(listener, MAX_CONNECTIONS, router, shutdown, drain_limit).await
}

async fn run(
    listener: TcpListener,
    connections: usize,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    drain_limit: Duration,
) -> io::Result<Shutdown> {
    // Axum runs each connection in a task of its own and gives no handle to
    // it, so dropping the server would leave those tasks running.
    let (stop, stop_receiver) = watch::channel(false);
    let router =
        router.layer(from_fn_with_state(stop_receiver.clone(), until_stopped));
    let listener = BoundedListener::new(listener, connections, stop_receiver);

    let (drain_started, draining) = oneshot::channel();
    let server =
        axum::serve(listener, router).with_graceful_shutdown(async move {
            shutdown.await;
            tracing::info!("shutting down");
            // Fails only if `serve` was dropped, and then nobody is waiting.
            let _ = drain_started.send(());
        });
    let limit = async {
        // An error means the shutdown future ended without sending, which also
        // starts the drain.
        let _ = draining.await;
        time::sleep(drain_limit).await;
    };

    let outcome = tokio::select! {
        result = async { server.await } => result.map(|()| Shutdown::Drained),
        () = limit => Ok(Shutdown::LimitReached),
    };

    // Also after a complete drain, because Axum reports a connection as
    // finished just before it drops the last parts of it.
    stop.send_replace(true);
    if time::timeout(CANCEL_LIMIT, stop.closed()).await.is_err() {
        tracing::warn!("a handler is blocking its thread and still runs");
    }
    outcome
}

/// Drops the handler as soon as the server must stop, and starts none after
/// that. The connection is stopped too, so the client never sees this answer;
/// it only tells Hyper that the request is over.
async fn until_stopped(
    State(mut stop): State<Stop>,
    request: Request,
    next: Next,
) -> Response {
    tokio::select! {
        biased;
        () = stopped(&mut stop) => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        response = next.run(request) => response,
    }
}

/// Completes on Ctrl+C or SIGTERM. The handlers are installed before this
/// returns, so a failure stops the startup and no signal is missed.
#[cfg(unix)]
pub fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static>
{
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
}

/// Completes on Ctrl+C. The handler is installed before this returns, so a
/// failure stops the startup and no signal is missed.
#[cfg(windows)]
pub fn shutdown_signal() -> io::Result<impl Future<Output = ()> + Send + 'static>
{
    let mut ctrl_c = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        ctrl_c.recv().await;
    })
}

#[cfg(test)]
mod tests {
    use {
        super::{connections::CONNECTION_TIMEOUT, *},
        crate::{
            error::{AppResult, DatabaseError},
            infrastructure::database::Database,
            test_support::{Folder, TestResult},
        },
        axum::{body::Bytes, routing::get},
        std::{
            future,
            net::SocketAddr,
            sync::{
                Arc,
                Mutex,
                atomic::{AtomicBool, AtomicU32, Ordering},
                mpsc,
            },
        },
        tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpStream,
            sync::Notify,
            task::JoinHandle,
            time::Instant,
        },
    };

    struct Running {
        address: SocketAddr,
        stop: oneshot::Sender<()>,
        /// Completes once the server has seen the shutdown request.
        stopping: oneshot::Receiver<()>,
        server: JoinHandle<io::Result<Shutdown>>,
    }

    async fn start(router: Router) -> io::Result<Running> {
        start_with(router, MAX_CONNECTIONS).await
    }

    async fn start_with(
        router: Router,
        connections: usize,
    ) -> io::Result<Running> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (stop, stopped) = oneshot::channel();
        let (seen, stopping) = oneshot::channel();
        let shutdown = async move {
            let _ = stopped.await;
            let _ = seen.send(());
        };
        let server = tokio::spawn(run(
            listener,
            connections,
            router,
            shutdown,
            DRAIN_LIMIT,
        ));
        Ok(Running {
            address,
            stop,
            stopping,
            server,
        })
    }

    #[tokio::test]
    async fn an_idle_server_stops_and_releases_its_port() -> TestResult {
        let running = start(Router::new()).await?;
        assert!(running.stop.send(()).is_ok());
        assert_eq!(running.server.await??, Shutdown::Drained);
        TcpListener::bind(running.address).await?;
        Ok(())
    }

    #[tokio::test]
    async fn a_running_request_finishes_after_shutdown_is_requested()
    -> TestResult {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let handler = {
            let (entered, release) = (entered.clone(), release.clone());
            async move || {
                entered.notify_one();
                release.notified().await;
                "finished"
            }
        };
        let running = start(Router::new().route("/", get(handler))).await?;

        let mut client = TcpStream::connect(running.address).await?;
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
            .await?;
        entered.notified().await;
        assert!(running.stop.send(()).is_ok());
        running.stopping.await?;
        release.notify_one();

        let mut response = String::new();
        client.read_to_string(&mut response).await?;
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.ends_with("finished"), "{response}");
        assert_eq!(running.server.await??, Shutdown::Drained);
        Ok(())
    }

    #[tokio::test]
    async fn a_connection_over_the_limit_is_served_after_another_ends()
    -> TestResult {
        async fn ask(client: &mut TcpStream) -> io::Result<()> {
            client
                .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
                .await
        }
        async fn answer(client: &mut TcpStream) -> TestResult {
            let mut response = Vec::new();
            while !response.ends_with(b"served") {
                if client.read_buf(&mut response).await? == 0 {
                    return Err("closed without an answer".into());
                }
            }
            Ok(())
        }

        let served = Arc::new(AtomicU32::new(0));
        let counter = served.clone();
        let router = Router::new().route(
            "/",
            get(async move || {
                counter.fetch_add(1, Ordering::SeqCst);
                "served"
            }),
        );
        let running = start_with(router, 1).await?;
        let mut first = TcpStream::connect(running.address).await?;
        ask(&mut first).await?;
        answer(&mut first).await?;

        let mut second = TcpStream::connect(running.address).await?;
        ask(&mut second).await?;
        // The server keeps working for the first, which gives it every chance
        // to serve the second as well.
        for count in 2..20 {
            ask(&mut first).await?;
            answer(&mut first).await?;
            assert_eq!(served.load(Ordering::SeqCst), count);
        }
        drop(first);
        answer(&mut second).await?;
        Ok(())
    }

    // Paused time jumps to the next timer when every task is waiting. A server
    // without a limit has no timer, so only the outer one would end this.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_never_finishes_its_headers_is_cut_off() -> TestResult
    {
        let running = start(Router::new()).await?;
        let mut client = TcpStream::connect(running.address).await?;
        client.write_all(b"GET / HTTP/1.1\r\nHost: te").await?;

        let mut response = Vec::new();
        let closed = client.read_to_end(&mut response);
        // Closed or reset; which one depends on the system.
        let _ = time::timeout(CONNECTION_TIMEOUT * 3, closed).await?;
        assert_eq!(response, b"");
        Ok(())
    }

    // Paused time jumps to the next timer whenever every task is waiting. That
    // starts only when no more data is on its way.
    #[tokio::test]
    async fn a_slow_client_is_cut_off_at_the_limit() -> TestResult {
        let entered = Arc::new(Notify::new());
        let handler = {
            let entered = entered.clone();
            async move |request: axum::extract::Request| {
                entered.notify_one();
                // Waits for the body that the client never sends.
                axum::body::to_bytes(request.into_body(), 1024)
                    .await
                    .unwrap_or_else(|_| Bytes::new())
            }
        };
        let running = start(Router::new().route("/", get(handler))).await?;

        let mut client = TcpStream::connect(running.address).await?;
        client
            .write_all(
                b"GET / HTTP/1.1\r\nHost: test\r\nContent-Length: 10\r\n\r\n",
            )
            .await?;
        entered.notified().await;
        time::pause();

        // The limit counts from the shutdown request, not from the start.
        time::advance(DRAIN_LIMIT / 2).await;
        assert!(!running.server.is_finished());

        let requested = Instant::now();
        assert!(running.stop.send(()).is_ok());
        // Without the limit this fails instead of hanging.
        let outcome =
            time::timeout(DRAIN_LIMIT * 2, running.server).await???;
        assert_eq!(outcome, Shutdown::LimitReached);
        let waited = requested.elapsed();
        assert!(
            waited >= DRAIN_LIMIT
                && waited < DRAIN_LIMIT + Duration::from_secs(1),
            "waited {waited:?}"
        );
        Ok(())
    }

    /// Records that the handler holding it was dropped.
    struct OnDrop(Arc<AtomicBool>);

    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn handlers_left_at_the_limit_are_dropped_before_serve_returns()
    -> TestResult {
        for sent in [
            "GET / HTTP/1.1\r\nHost: test\r\n\r\n",
            // With an unread body, Hyper does not look at the connection.
            "GET / HTTP/1.1\r\nHost: test\r\nContent-Length: 10\r\n\r\nabc",
        ] {
            let entered = Arc::new(Notify::new());
            let dropped = Arc::new(AtomicBool::new(false));
            let handler = {
                let (entered, dropped) = (entered.clone(), dropped.clone());
                async move |_unread: Request| {
                    let _guard = OnDrop(dropped);
                    entered.notify_one();
                    future::pending::<()>().await;
                }
            };
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let mut client = TcpStream::connect(listener.local_addr()?).await?;
            client.write_all(sent.as_bytes()).await?;
            let shutdown = async move {
                entered.notified().await;
                time::pause();
            };
            let router = Router::new().route("/", get(handler));
            let outcome =
                run(listener, 1, router, shutdown, DRAIN_LIMIT).await?;
            // Without an `.await` in between, which would give the handler
            // time to end after `run` had returned.
            assert!(dropped.load(Ordering::SeqCst), "still running: {sent}");
            assert_eq!(outcome, Shutdown::LimitReached);
            time::resume();
        }
        Ok(())
    }

    #[tokio::test]
    async fn headers_that_arrive_after_the_limit_start_no_handler() -> TestResult
    {
        let served = Arc::new(AtomicU32::new(0));
        let counter = served.clone();
        let router = Router::new().route(
            "/",
            get(async move || {
                counter.fetch_add(1, Ordering::SeqCst);
                "served"
            }),
        );
        let running = start(router).await?;
        let mut client = TcpStream::connect(running.address).await?;
        client.write_all(b"GET / HTTP/1.1\r\nHo").await?;
        // Connections are accepted in order, so an answer to a later one shows
        // that the first is open as well.
        let mut later = TcpStream::connect(running.address).await?;
        later
            .write_all(
                b"GET / HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n",
            )
            .await?;
        later.read_to_end(&mut Vec::new()).await?;

        time::pause();
        assert!(running.stop.send(()).is_ok());
        assert_eq!(running.server.await??, Shutdown::LimitReached);
        time::resume();

        // The connection is closed or reset, so this may already fail.
        let _ = client.write_all(b"st: test\r\n\r\n").await;
        let mut rest = Vec::new();
        let closed = client.read_to_end(&mut rest);
        let _ = time::timeout(CONNECTION_TIMEOUT / 2, closed).await?;
        assert_eq!(rest, b"");
        assert_eq!(served.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_a_handler_rolls_back_its_transaction() -> TestResult {
        let folder = Folder::new()?;
        Database::create(&folder.file()).await?;
        let database = Database::open(&folder.file()).await?;
        let entered = Arc::new(Notify::new());
        let handler = {
            let (entered, database) = (entered.clone(), database.clone());
            async move || -> AppResult<()> {
                let mut transaction = database.begin_write().await?;
                sqlx::query("CREATE TABLE unfinished (id INTEGER)")
                    .execute(&mut *transaction)
                    .await
                    .map_err(DatabaseError::from)?;
                entered.notify_one();
                future::pending::<()>().await;
                transaction.commit().await.map_err(DatabaseError::from)?;
                Ok(())
            }
        };
        let running = start(Router::new().route("/", get(handler))).await?;
        let mut client = TcpStream::connect(running.address).await?;
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
            .await?;
        entered.notified().await;

        // Only while nothing waits for the threads of the database.
        time::pause();
        assert!(running.stop.send(()).is_ok());
        assert_eq!(running.server.await??, Shutdown::LimitReached);
        time::resume();

        // The only write connection is free again and has kept nothing.
        let mut transaction = database.begin_write().await?;
        let tables: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'unfinished'",
        )
        .fetch_one(&mut *transaction)
        .await?;
        assert_eq!(tables, 0);
        transaction.rollback().await?;
        database.close().await;
        Ok(())
    }

    // A blocked thread is real, so this takes as long as `CANCEL_LIMIT`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_handler_that_blocks_does_not_hold_up_the_shutdown() -> TestResult
    {
        let entered = Arc::new(Notify::new());
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let handler = {
            let entered = entered.clone();
            async move || {
                entered.notify_one();
                // Ends with an error when the test drops the other half.
                let _ = released.lock().map(|released| released.recv());
            }
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let mut client = TcpStream::connect(listener.local_addr()?).await?;
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
            .await?;
        let (stop, stopped) = oneshot::channel::<()>();
        let server = run(
            listener,
            1,
            Router::new().route("/", get(handler)),
            async move {
                let _ = stopped.await;
            },
            Duration::ZERO,
        );
        // Not from the handler itself, whose thread runs nothing else now.
        let request_stop = async {
            entered.notified().await;
            stop.send(())
        };
        let both = async { tokio::join!(server, request_stop) };
        let outcome = time::timeout(CANCEL_LIMIT * 3, both).await;
        drop(release);
        assert_eq!(outcome?.0?, Shutdown::LimitReached);
        Ok(())
    }
}
