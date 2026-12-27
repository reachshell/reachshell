//! The stream under the SSH connection, so that the connection can always be
//! brought to an end.
//!
//! `russh` runs the connection in a task of its own that owns the stream. This
//! wrapper lets the owner of the session cut it off, and bounds the goodbye.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use reach_proto::limits::SHUTDOWN_TIMEOUT;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;
use tokio::time::{Sleep, sleep};

/// Held by the session. Dropping it cuts the stream off.
pub(crate) struct Cord(#[allow(dead_code, reason = "held for its drop")] oneshot::Sender<()>);

pub(crate) struct Cut<S> {
    inner: S,
    cord: oneshot::Receiver<()>,
    cut: bool,
    /// Set once closing has had to wait.
    closing: Option<Pin<Box<Sleep>>>,
}

impl<S> Cut<S> {
    pub(crate) fn new(inner: S) -> (Self, Cord) {
        let (held, cord) = oneshot::channel();
        let stream = Self {
            inner,
            cord,
            cut: false,
            closing: None,
        };
        (stream, Cord(held))
    }

    /// Fails once the cord is pulled. Registers for the wake-up otherwise.
    fn alive(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        // Not polled again once it has resolved.
        self.cut = self.cut || Pin::new(&mut self.cord).poll(cx).is_ready();
        if self.cut {
            Err(io::ErrorKind::ConnectionAborted.into())
        } else {
            Ok(())
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Cut<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.alive(cx)?;
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Cut<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.alive(cx)?;
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.alive(cx)?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    /// Always succeeds, at the latest after [`SHUTDOWN_TIMEOUT`]: `russh`
    /// reports a goodbye from the peer only after this, and not at all if this
    /// fails.
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.alive(cx).is_err() || Pin::new(&mut self.inner).poll_shutdown(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        self.closing
            .get_or_insert_with(|| Box::pin(sleep(SHUTDOWN_TIMEOUT)))
            .as_mut()
            .poll(cx)
            .map(Ok)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::Instant;

    use super::*;

    #[tokio::test]
    async fn dropping_the_cord_cuts_a_waiting_read() {
        let (near, _far) = tokio::io::duplex(8);
        let (mut stream, cord) = Cut::new(near);
        let mut buffer = [0; 8];
        let (read, ()) = tokio::join!(stream.read(&mut buffer), async { drop(cord) });
        assert_eq!(read.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
        assert!(stream.write_all(b"x").await.is_err());
    }

    /// A peer that never takes the goodbye.
    struct Stuck;

    impl AsyncWrite for Stuck {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Pending
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn closing_is_given_up_after_its_limit() {
        let (mut stream, _cord) = Cut::new(Stuck);
        let began = Instant::now();
        stream.shutdown().await.unwrap();
        assert!(began.elapsed() >= SHUTDOWN_TIMEOUT);
    }
}
