//! Shutdown behaviour of the real server over TCP.

use std::{error::Error, net::SocketAddr, time::Duration};

use axum::{Router, routing::get};
use gym_booking::server::{self, Shutdown};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::{sleep, timeout},
};

type TestResult = Result<(), Box<dyn Error>>;

const LIMIT: Duration = Duration::from_secs(10);

struct Running {
    address: SocketAddr,
    stop: oneshot::Sender<()>,
    /// Receives a message when a handler starts.
    entered: tokio::sync::mpsc::Receiver<()>,
    server: JoinHandle<std::io::Result<Shutdown>>,
}

/// Serves `/`, which answers "done" after `work`.
async fn start(work: Duration, grace: Duration) -> std::io::Result<Running> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel::<()>();
    let (enter, entered) = tokio::sync::mpsc::channel(1);
    let router = Router::new().route(
        "/",
        get(async move || {
            let _ = enter.send(()).await;
            sleep(work).await;
            "done"
        }),
    );
    let shutdown = async {
        let _ = stopped.await;
    };
    let server = tokio::spawn(server::serve(listener, router, shutdown, grace));
    Ok(Running {
        address,
        stop,
        entered,
        server,
    })
}

async fn send_request(address: SocketAddr) -> std::io::Result<TcpStream> {
    let mut client = TcpStream::connect(address).await?;
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: test\r\n\r\n")
        .await?;
    Ok(client)
}

#[tokio::test]
async fn shutdown_lets_an_open_request_finish() -> TestResult {
    let mut running = start(Duration::from_millis(300), LIMIT).await?;
    let mut client = send_request(running.address).await?;
    running.entered.recv().await.ok_or("handler not reached")?;
    running.stop.send(()).map_err(|()| "server already gone")?;

    let mut response = String::new();
    timeout(LIMIT, client.read_to_string(&mut response)).await??;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with("done"), "{response}");
    assert_eq!(timeout(LIMIT, running.server).await???, Shutdown::Drained);
    assert!(TcpStream::connect(running.address).await.is_err());
    Ok(())
}

#[tokio::test]
async fn shutdown_does_not_wait_forever_for_a_stuck_request() -> TestResult {
    let mut running = start(Duration::from_secs(3600), Duration::from_millis(200)).await?;
    let _client = send_request(running.address).await?;
    running.entered.recv().await.ok_or("handler not reached")?;
    running.stop.send(()).map_err(|()| "server already gone")?;

    assert_eq!(timeout(LIMIT, running.server).await???, Shutdown::TimedOut);
    Ok(())
}
