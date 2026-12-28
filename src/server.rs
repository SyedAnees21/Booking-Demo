//! Serves HTTP until asked to stop, then drains requests for a bounded time.

use std::{future::Future, io, time::Duration};

use axum::Router;
use tokio::{net::TcpListener, sync::oneshot, time::sleep};

/// How a server that was asked to stop finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    Drained,
    /// The grace period ran out with connections still open.
    TimedOut,
}

/// Stops accepting connections once `shutdown` completes, then waits at most `grace`
/// for open requests. Connections left after that end with the runtime.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
    grace: Duration,
) -> io::Result<Shutdown> {
    let (stopping, stopped) = oneshot::channel();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        shutdown.await;
        // The receiver is only gone when the server has already finished.
        let _ = stopping.send(());
    });
    let deadline = async {
        // An error means the server ended by itself, which the other branch reports.
        if stopped.await.is_err() {
            std::future::pending::<()>().await;
        }
        sleep(grace).await;
    };

    tokio::select! {
        served = server.into_future() => served.map(|()| Shutdown::Drained),
        () = deadline => Ok(Shutdown::TimedOut),
    }
}

/// Completes on Ctrl+C or, on Unix, SIGTERM.
pub async fn shutdown_signal() {
    tokio::select! {
        result = tokio::signal::ctrl_c() => log_signal(result),
        result = terminate() => log_signal(result),
    }
}

fn log_signal(result: io::Result<()>) {
    match result {
        Ok(()) => tracing::info!("shutdown requested"),
        Err(error) => tracing::error!(%error, "cannot listen for shutdown signal; stopping"),
    }
}

#[cfg(unix)]
async fn terminate() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    signal(SignalKind::terminate())?.recv().await;
    Ok(())
}

#[cfg(not(unix))]
async fn terminate() -> io::Result<()> {
    std::future::pending().await
}
