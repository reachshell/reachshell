//! The stream under the SSH connection, so that the connection can always be
//! brought to an end.
//!
//! `russh` runs the connection in a task of its own that owns the stream. This
//! wrapper lets the owner of the session cut it off, and bounds the goodbye.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};

use reach_proto::limits::SHUTDOWN_TIMEOUT;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;
use tokio::time::{Sleep, sleep};

/// Held by the session. Dropping it cuts the stream off.
pub(crate) struct Cord {
    #[allow(dead_code, reason = "held for its drop")]
    held: oneshot::Sender<()>,
    leaving: Arc<AtomicBool>,
}

impl Cord {
    /// To be called before the goodbye of this side.
    pub(crate) fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Cut<S> {
    inner: S,
    cord: oneshot::Receiver<()>,
    cut: bool,
    /// Whether this side has said that it leaves.
    leaving: Arc<AtomicBool>,
    /// The limit on closing, once that has begun.
    closing: Option<Pin<Box<Sleep>>>,
    /// Whether the inner stream is shut down.
    shut: bool,
}

/// How much is dropped at most before other tasks have their turn.
const DROPPED_AT_ONCE: usize = 64;

impl<S> Cut<S> {
    pub(crate) fn new(inner: S) -> (Self, Cord) {
        let (held, cord) = oneshot::channel();
        let stream = Self {
            inner,
            cord,
            cut: false,
            leaving: Arc::default(),
            closing: None,
            shut: false,
        };
        let leaving = stream.leaving.clone();
        (stream, Cord { held, leaving })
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

impl<S: AsyncRead + Unpin> Cut<S> {
    /// Reads to the end of the stream and drops what comes.
    fn poll_read_out(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let mut dropped = [0; 8 * 1024];
        for _ in 0..DROPPED_AT_ONCE {
            let mut dropped = ReadBuf::new(&mut dropped);
            match ready!(Pin::new(&mut self.inner).poll_read(cx, &mut dropped)) {
                Ok(()) if !dropped.filled().is_empty() => {}
                _ => return Poll::Ready(()),
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Cut<S> {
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
    ///
    /// When it is this side that leaves, it reads to the end of the stream
    /// meanwhile, within the same limit. The other side ends it once it has the
    /// goodbye. A system resets a connection that is closed with something
    /// unread, and drops what it had still to send, and the goodbye with it.
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        // The limit comes first: whoever sends without end must not keep it from
        // being looked at.
        let limit = self
            .closing
            .get_or_insert_with(|| Box::pin(sleep(SHUTDOWN_TIMEOUT)));
        if limit.as_mut().poll(cx).is_ready() || self.alive(cx).is_err() {
            return Poll::Ready(Ok(()));
        }
        self.shut = self.shut || Pin::new(&mut self.inner).poll_shutdown(cx).is_ready();
        let read_out = !self.leaving.load(Ordering::Relaxed) || self.poll_read_out(cx).is_ready();
        if self.shut && read_out {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::{Duration, Instant};

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn dropping_the_cord_cuts_a_waiting_read() {
        let (near, _far) = tokio::io::duplex(8);
        let (mut stream, cord) = Cut::new(near);
        let mut buffer = [0; 8];
        let reading = tokio::time::timeout(SHUTDOWN_TIMEOUT, stream.read(&mut buffer));
        let (read, ()) = tokio::join!(reading, async { drop(cord) });
        let read = read.expect("the read ends").unwrap_err();
        assert_eq!(read.kind(), io::ErrorKind::ConnectionAborted);
        assert!(stream.write_all(b"x").await.is_err());
    }

    /// A peer that never takes the goodbye.
    struct Stuck;

    impl AsyncRead for Stuck {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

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

    /// The stream goes only once all has been read that the other side sends
    /// until it closes, but only if it is this side that leaves.
    #[tokio::test(start_paused = true)]
    async fn who_leaves_reads_to_the_end_first() {
        const MUCH: usize = 100 * 1024;
        for leaves in [true, false] {
            let (near, mut far) = tokio::io::duplex(1024);
            let (mut stream, cord) = Cut::new(near);
            let other = tokio::spawn(async move {
                let sent = far.write_all(&[0; MUCH]).await;
                sleep(SHUTDOWN_TIMEOUT / 2).await;
                sent.is_ok()
            });
            let began = Instant::now();
            if leaves {
                cord.leave();
            }
            stream.shutdown().await.unwrap();
            let took = began.elapsed();
            drop(stream);
            assert_eq!(other.await.unwrap(), leaves, "all of it was taken");
            let expected = if leaves {
                SHUTDOWN_TIMEOUT / 2
            } else {
                Duration::ZERO
            };
            assert_eq!(took.as_millis(), expected.as_millis());
        }
    }

    /// A peer that takes the goodbye, then sends that many bytes, one with each
    /// read, and ends. Or it says nothing.
    struct Staying {
        sends: Option<usize>,
    }

    impl AsyncRead for Staying {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let left = ready!(self.sends.map_or(Poll::Pending, Poll::Ready));
            if left > 0 {
                self.sends = Some(left - 1);
                buf.put_slice(&[0]);
            }
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncWrite for Staying {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// It takes more than it drops at once without waiting for anything else.
    #[tokio::test(start_paused = true)]
    async fn who_leaves_reads_much_without_a_pause() {
        let (mut stream, cord) = Cut::new(Staying {
            sends: Some(3 * DROPPED_AT_ONCE),
        });
        cord.leave();
        let began = Instant::now();
        stream.shutdown().await.unwrap();
        assert_eq!(began.elapsed(), Duration::ZERO);
    }

    /// No peer holds up one that leaves for longer than the limit.
    #[tokio::test(start_paused = true)]
    async fn who_leaves_waits_no_longer_than_the_limit() {
        for sends in [Some(usize::MAX), None] {
            let (mut stream, cord) = Cut::new(Staying { sends });
            cord.leave();
            let closing = tokio::spawn(async move { stream.shutdown().await });
            let step = Duration::from_millis(1);
            tokio::task::yield_now().await;
            tokio::time::advance(SHUTDOWN_TIMEOUT - step).await;
            tokio::task::yield_now().await;
            assert!(!closing.is_finished(), "sends: {sends:?}");
            tokio::time::advance(2 * step).await;
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(closing.is_finished(), "sends: {sends:?}");
        }
    }

    #[tokio::test]
    async fn a_flush_reaches_the_stream_below() {
        let inner = tokio::io::join(tokio::io::empty(), tokio::io::BufWriter::new(Vec::new()));
        let (mut stream, _cord) = Cut::new(inner);
        stream.write_all(b"held").await.unwrap();
        assert!(stream.inner.writer().get_ref().is_empty());
        stream.flush().await.unwrap();
        assert_eq!(stream.inner.writer().get_ref(), b"held");
    }
}
