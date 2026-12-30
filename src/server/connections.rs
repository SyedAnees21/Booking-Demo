//! Limits on connections, which exist before there is a request that a layer
//! could see. `axum::serve` has no such limits of its own.

use {
    super::{Stop, stopped},
    crate::config::REQUEST_TIMEOUT,
    axum::serve::Listener,
    std::{
        future::{self, Future},
        io,
        net::SocketAddr,
        pin::Pin,
        sync::Arc,
        task::{Context, Poll, ready},
        time::Duration,
    },
    tokio::{
        io::{AsyncRead, AsyncWrite, ReadBuf},
        net::{TcpListener, TcpStream},
        sync::{OwnedSemaphorePermit, Semaphore},
        time::{Instant, Sleep},
    },
};

/// How many connections may be open. More wait in the queue of the operating
/// system.
pub const MAX_CONNECTIONS: usize = 512;

/// How long a connection may be idle, and how long it may take from the first
/// byte of a request to the response.
pub const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

// A request that uses all of its own time must still get its error page.
const _: () =
    assert!(CONNECTION_TIMEOUT.as_secs() >= 2 * REQUEST_TIMEOUT.as_secs());

/// Accepts a connection only when one of a fixed number of slots is free.
pub struct BoundedListener {
    listener: TcpListener,
    slots: Arc<Semaphore>,
    stop: Stop,
}

impl BoundedListener {
    pub fn new(listener: TcpListener, connections: usize, stop: Stop) -> Self {
        Self {
            listener,
            stop,
            slots: Arc::new(Semaphore::new(connections)),
        }
    }
}

impl Listener for BoundedListener {
    type Addr = SocketAddr;
    type Io = Connection<TcpStream>;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let Ok(slot) = self.slots.clone().acquire_owned().await else {
            // Only a closed semaphore fails, and this one is never closed.
            return future::pending().await;
        };
        let (stream, address) = Listener::accept(&mut self.listener).await;
        (Connection::new(stream, slot, self.stop.clone()), address)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

/// A connection that fails once its time is up. Receiving data does not extend
/// the time, so sending a byte now and then does not keep it open. It also
/// fails as soon as the server must stop.
pub struct Connection<S> {
    stream: S,
    deadline: Pin<Box<Sleep>>,
    /// `None` once it has completed. `dyn` because the type of an `async`
    /// block has no name, and [`Listener::Io`] needs one.
    stopped: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    /// No byte of the next request has arrived yet.
    idle: bool,
    /// Frees the slot when the connection is dropped.
    _slot: OwnedSemaphorePermit,
}

impl<S> Connection<S> {
    fn new(stream: S, slot: OwnedSemaphorePermit, mut stop: Stop) -> Self {
        Self {
            stream,
            deadline: Box::pin(tokio::time::sleep(CONNECTION_TIMEOUT)),
            stopped: Some(Box::pin(async move { stopped(&mut stop).await })),
            idle: true,
            _slot: slot,
        }
    }

    fn restart(&mut self, idle: bool) {
        self.idle = idle;
        let deadline = Instant::now() + CONNECTION_TIMEOUT;
        self.deadline.as_mut().reset(deadline);
    }

    /// Fails once the server must stop, and wakes the task when that happens.
    fn check_stopped(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if let Some(stopped) = &mut self.stopped
            && stopped.as_mut().poll(cx).is_pending()
        {
            return Ok(());
        }
        self.stopped = None;
        Err(io::ErrorKind::ConnectionAborted.into())
    }

    /// For when the client keeps us waiting. Also wakes the task in time.
    fn poll_expired<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        ready!(self.deadline.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }

    fn after_write(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        match &written {
            Poll::Pending => return self.poll_expired(cx),
            Poll::Ready(Ok(_)) => self.restart(true),
            Poll::Ready(Err(_)) => {}
        }
        written
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Connection<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.check_stopped(cx)?;
        let before = buffer.filled().len();
        let result = Pin::new(&mut self.stream).poll_read(cx, buffer);
        if result.is_pending() {
            return self.poll_expired(cx);
        }
        if self.idle && buffer.filled().len() > before {
            self.restart(false);
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Connection<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.check_stopped(cx)?;
        let written = Pin::new(&mut self.stream).poll_write(cx, bytes);
        self.after_write(cx, written)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        parts: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.check_stopped(cx)?;
        let written = Pin::new(&mut self.stream).poll_write_vectored(cx, parts);
        self.after_write(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use {
        super::*,
        crate::test_support::TestResult,
        tokio::{
            io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
            sync::{TryAcquireError, watch},
            time::{advance, sleep, timeout},
        },
    };

    const SECOND: Duration = Duration::from_secs(1);

    type Parts = (Connection<DuplexStream>, DuplexStream, watch::Sender<bool>);

    /// A connection, its client, and what stops it when set or dropped.
    fn connection() -> Result<Parts, TryAcquireError> {
        let slot = Arc::new(Semaphore::new(1)).try_acquire_owned()?;
        let (server, client) = duplex(4);
        let (stop, receiver) = watch::channel(false);
        Ok((Connection::new(server, slot, receiver), client, stop))
    }

    fn is_timeout<T>(result: &io::Result<T>) -> bool {
        matches!(result, Err(e) if e.kind() == io::ErrorKind::TimedOut)
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_connection_ends_at_the_limit() -> TestResult {
        let (mut server, _client, _stop) = connection()?;
        let started = Instant::now();
        assert!(is_timeout(&server.read_u8().await));
        assert_eq!(started.elapsed().as_secs(), CONNECTION_TIMEOUT.as_secs());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_wakes_a_waiting_connection_and_ends_all_use() -> TestResult
    {
        let (mut server, _client, stop) = connection()?;
        let reading = server.read_u8();
        let stopping = async {
            // Long after the read began to wait.
            sleep(SECOND).await;
            stop.send_replace(true);
        };
        let started = Instant::now();
        let (read, ()) = tokio::join!(reading, stopping);
        assert_eq!(started.elapsed().as_secs(), SECOND.as_secs());
        for result in [
            read.map(|_| 0),
            server.write(b"a").await,
            server.write_vectored(&[io::IoSlice::new(b"a")]).await,
            server.read_u8().await.map(|_| 0),
        ] {
            assert!(matches!(result, Err(error)
                if error.kind() == io::ErrorKind::ConnectionAborted));
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn sending_slowly_does_not_extend_the_time() -> TestResult {
        let (mut server, mut client, _stop) = connection()?;
        let started = Instant::now();
        let receive = async {
            loop {
                if let Err(error) = server.read_u8().await {
                    break error;
                }
            }
        };
        let send_slowly = async {
            while started.elapsed() < CONNECTION_TIMEOUT * 2 {
                client.write_u8(b'a').await?;
                sleep(SECOND).await;
            }
            io::Result::Ok(())
        };
        tokio::select! {
            error = receive => assert_eq!(error.kind(), io::ErrorKind::TimedOut),
            _ = send_slowly => return Err("the connection stayed open".into()),
        }
        assert_eq!(started.elapsed().as_secs(), CONNECTION_TIMEOUT.as_secs());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn each_request_and_each_pause_gets_the_full_time() -> TestResult {
        let (mut server, mut client, _stop) = connection()?;
        let almost = CONNECTION_TIMEOUT - SECOND;
        for _ in 0..3 {
            // Idle for almost the limit, then busy for almost the limit.
            advance(almost).await;
            client.write_u8(b'a').await?;
            assert_eq!(server.read_u8().await?, b'a');
            let waiting = timeout(almost, server.read_u8()).await;
            assert!(waiting.is_err(), "closed during a request");
            let reply = [io::IoSlice::new(b"b")];
            assert_eq!(server.write_vectored(&reply).await?, 1);
            assert_eq!(client.read_u8().await?, b'b');
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_does_not_read_is_cut_off() -> TestResult {
        // Hyper uses vectored writes on a real socket.
        let parts = [io::IoSlice::new(b"fits"), io::IoSlice::new(b"not")];
        for vectored in [false, true] {
            let (mut server, _client, _stop) = connection()?;
            assert!(server.is_write_vectored());
            let write = async {
                loop {
                    let written = if vectored {
                        server.write_vectored(&parts).await
                    } else {
                        server.write(b"more").await
                    };
                    if let Err(error) = written {
                        break error;
                    }
                }
            };
            let error = timeout(CONNECTION_TIMEOUT * 2, write).await?;
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{vectored}");
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_waits_for_a_free_slot() -> TestResult {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let (_stop, receiver) = watch::channel(false);
        let mut listener = BoundedListener::new(listener, 1, receiver);
        let address = listener.local_addr()?;
        let _clients = (
            TcpStream::connect(address).await?,
            TcpStream::connect(address).await?,
        );
        let (first, _) = listener.accept().await;
        assert!(timeout(SECOND, listener.accept()).await.is_err());
        drop(first);
        listener.accept().await;
        Ok(())
    }
}
