//! Reading on while a write is held up.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use reach_proto::limits::READ_AHEAD_LIMIT;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Most bytes taken from the stream in one step.
const STEP: usize = 8 * 1024;

/// A byte stream that goes on taking what arrives while a write or a flush of
/// it has to wait.
///
/// `russh` does not read while it flushes. If both ends of a connection do that
/// and the way between them holds little, each waits for the other to read, for
/// good. With this under one of them, the other's bytes are taken, so that it
/// comes to read again and the write here goes on.
///
/// At most [`READ_AHEAD_LIMIT`] bytes are held; with that many the stream is not
/// read, and whoever sends has to wait as without this. The end of the stream
/// and a failure to read keep their place behind the bytes before them, and
/// neither is ever the result of a write.
///
/// The end read ahead can make the writes after it fail, and `russh` reads no
/// more once a write has failed: what came before the end, the goodbye of the
/// other side perhaps, would be lost. So when a write or a flush fails, what has
/// arrived by then is read ahead too, and while the reader still has something to
/// get, the write is said to be done, and so is every one after it until the
/// reader has got all of it and the end; from then on they fail. The failure is
/// that end if there was none. None of these waits, and none reaches the stream:
/// nothing is written past the gap.
///
/// Lost is what the stream does not give at the moment of the failure, because it
/// has not arrived yet, and what is over the limit.
///
/// Reading and writing must be polled by one task, as `russh` does: a write that
/// waits registers its waker for the read as well.
pub struct ReadAhead<S> {
    inner: S,
    /// Read, and not yet asked for.
    held: VecDeque<u8>,
    /// Why reading is over, once it is. The stream is not read after that.
    end: Option<End>,
    /// Whether the reader knows of the end.
    told: bool,
    /// How a write failed, if that was held back. The stream is not written to
    /// after that.
    failed: Option<io::ErrorKind>,
}

enum End {
    Stream,
    Failed(io::Error),
}

impl<S> fmt::Debug for ReadAhead<S> {
    /// Says nothing about the bytes in flight.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadAhead").finish_non_exhaustive()
    }
}

impl<S> ReadAhead<S> {
    /// Wraps `inner`, of which nothing is read yet.
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            held: VecDeque::new(),
            end: None,
            told: false,
            failed: None,
        }
    }

    #[cfg(test)]
    fn held(&self) -> usize {
        self.held.len()
    }

    /// Holds `bytes`, for which there is room, with a capacity that never exceeds
    /// the limit either.
    fn hold(&mut self, bytes: &[u8]) {
        let wanted = self.held.len().saturating_add(bytes.len());
        if wanted > self.held.capacity() {
            let doubled = self.held.capacity().saturating_mul(2);
            let capacity = doubled.min(READ_AHEAD_LIMIT).max(wanted);
            self.held
                .reserve_exact(capacity.saturating_sub(self.held.len()));
        }
        self.held.extend(bytes);
    }

    /// Whether the reader still has to get something that was read ahead.
    fn owes(&self) -> bool {
        !self.held.is_empty() || (self.end.is_some() && !self.told)
    }

    /// The result of a write or a flush once a failure was held back: `done` for
    /// as long as it still is.
    fn after_failure<T>(&self, done: T) -> Option<io::Result<T>> {
        let kind = self.failed?;
        Some(if self.owes() {
            Ok(done)
        } else {
            Err(kind.into())
        })
    }
}

impl<S: AsyncRead + Unpin> ReadAhead<S> {
    /// Takes what has arrived, up to the limit. Unless that is reached or
    /// reading is over, the stream has then kept the waker.
    fn read_ahead(&mut self, cx: &mut Context<'_>) {
        let mut step = [0; STEP];
        while self.end.is_none() {
            let room = READ_AHEAD_LIMIT.saturating_sub(self.held.len());
            // Also because a read without room for a byte would look like the
            // end of the stream.
            if room == 0 {
                return;
            }
            let mut step = ReadBuf::new(&mut step);
            let mut step = step.take(room);
            match Pin::new(&mut self.inner).poll_read(cx, &mut step) {
                Poll::Pending => return,
                Poll::Ready(Err(error)) => self.end = Some(End::Failed(error)),
                Poll::Ready(Ok(())) if step.filled().is_empty() => self.end = Some(End::Stream),
                Poll::Ready(Ok(())) => self.hold(step.filled()),
            }
        }
    }

    /// What a write or a flush says that the stream answered with `result`:
    /// reads ahead if it waits or failed, and holds a failure back, as `done`,
    /// while the reader still has something to get.
    fn answer<T>(
        &mut self,
        cx: &mut Context<'_>,
        result: Poll<io::Result<T>>,
        done: T,
    ) -> Poll<io::Result<T>> {
        if !matches!(result, Poll::Ready(Ok(_))) {
            self.read_ahead(cx);
        }
        match result {
            Poll::Ready(Err(error)) if self.owes() => {
                self.failed = Some(error.kind());
                self.end.get_or_insert(End::Failed(error));
                Poll::Ready(Ok(done))
            }
            result => result,
        }
    }
}

impl End {
    /// What a read gives from now on: the error itself once, then its kind.
    fn result(&mut self) -> io::Result<()> {
        match self {
            Self::Stream => Ok(()),
            Self::Failed(error) => {
                let kind = error.kind();
                Err(std::mem::replace(error, kind.into()))
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for ReadAhead<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if !self.held.is_empty() {
            let (next, _) = self.held.as_slices();
            let next = next.get(..buf.remaining()).unwrap_or(next);
            buf.put_slice(next);
            let taken = next.len();
            self.held.drain(..taken);
            if self.held.is_empty() {
                // Gives the memory back.
                self.held = VecDeque::new();
            }
            return Poll::Ready(Ok(()));
        }
        let this = &mut *self;
        if let Some(end) = &mut this.end {
            this.told = true;
            return Poll::Ready(end.result());
        }
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.inner).poll_read(cx, buf)).map_err(|error| {
            self.end = Some(End::Failed(error.kind().into()));
            self.told = true;
            error
        })?;
        if buf.filled().len() == before {
            self.end = Some(End::Stream);
            self.told = true;
        }
        Poll::Ready(Ok(()))
    }
}

// A `Pending` below comes from the inner stream, which has then kept the waker
// for the write. The read ahead registers the same one.
impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for ReadAhead<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(result) = self.after_failure(data.len()) {
            return Poll::Ready(result);
        }
        let taken = Pin::new(&mut self.inner).poll_write(cx, data);
        self.answer(cx, taken, data.len())
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if let Some(result) = self.after_failure(()) {
            return Poll::Ready(result);
        }
        let flushed = Pin::new(&mut self.inner).poll_flush(cx);
        self.answer(cx, flushed, ())
    }

    /// Reads nothing ahead: whoever closes does not ask for more.
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
    use tokio::time::{Duration, timeout};

    use super::*;

    /// One thing that a [`Played`] stream has to give.
    enum Step {
        Bytes(&'static [u8]),
        End,
        Fail(io::ErrorKind),
    }

    /// What a [`Played`] stream says to a write.
    enum Writes {
        Wait,
        Taken,
        Fail(io::ErrorKind),
    }

    /// Gives its steps to whoever reads, then nothing more.
    struct Played {
        steps: VecDeque<Step>,
        over: bool,
        writes: Writes,
    }

    impl AsyncRead for Played {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            assert!(!self.over, "read again after it was over");
            match self.steps.pop_front() {
                None => return Poll::Pending,
                Some(Step::Bytes(bytes)) => buf.put_slice(bytes),
                Some(Step::End) => self.over = true,
                Some(Step::Fail(kind)) => {
                    self.over = true;
                    return Poll::Ready(Err(io::Error::new(kind, "as played")));
                }
            }
            Poll::Ready(Ok(()))
        }
    }

    impl Played {
        fn taken<T>(&self, result: T) -> Poll<io::Result<T>> {
            match self.writes {
                Writes::Wait => Poll::Pending,
                Writes::Taken => Poll::Ready(Ok(result)),
                Writes::Fail(kind) => Poll::Ready(Err(io::Error::new(kind, "not written"))),
            }
        }
    }

    impl AsyncWrite for Played {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.taken(data.len())
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.taken(())
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.taken(())
        }
    }

    fn played(steps: impl IntoIterator<Item = Step>) -> ReadAhead<Played> {
        ReadAhead::new(Played {
            steps: steps.into_iter().collect(),
            over: false,
            writes: Writes::Wait,
        })
    }

    fn write<S: AsyncRead + AsyncWrite + Unpin>(
        stream: &mut ReadAhead<S>,
    ) -> Poll<io::Result<usize>> {
        Pin::new(stream).poll_write(&mut Context::from_waker(Waker::noop()), b"mine")
    }

    fn flush<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut ReadAhead<S>) -> Poll<io::Result<()>> {
        Pin::new(stream).poll_flush(&mut Context::from_waker(Waker::noop()))
    }

    /// Checks that a write and a flush are both said to be done.
    fn are_taken(stream: &mut ReadAhead<Played>) {
        assert!(matches!(write(stream), Poll::Ready(Ok(4))));
        assert!(matches!(flush(stream), Poll::Ready(Ok(()))));
    }

    /// Checks that a write and a flush both fail like this.
    fn fail(stream: &mut ReadAhead<Played>, kind: io::ErrorKind) {
        for result in [write(stream).map_ok(|_| ()), flush(stream)] {
            match result {
                Poll::Ready(Err(error)) => assert_eq!(error.kind(), kind),
                other => panic!("expected {kind:?}, got {other:?}"),
            }
        }
    }

    /// What one read with room for `room` bytes gives.
    fn read<S: AsyncRead + AsyncWrite + Unpin>(
        stream: &mut ReadAhead<S>,
        room: usize,
    ) -> Poll<io::Result<Vec<u8>>> {
        let mut bytes = vec![0; room];
        let mut buf = ReadBuf::new(&mut bytes);
        Pin::new(stream)
            .poll_read(&mut Context::from_waker(Waker::noop()), &mut buf)
            .map_ok(|()| buf.filled().to_vec())
    }

    fn gives<S: AsyncRead + AsyncWrite + Unpin>(
        stream: &mut ReadAhead<S>,
        room: usize,
        expected: &[u8],
    ) {
        match read(stream, room) {
            Poll::Ready(Ok(bytes)) => assert_eq!(bytes, expected),
            other => panic!("expected {expected:?}, got {other:?}"),
        }
    }

    #[test]
    fn a_write_that_waits_reads_ahead_and_so_does_a_flush() {
        let mut stream = played([Step::Bytes(b"one"), Step::Bytes(b"two")]);
        assert!(write(&mut stream).is_pending());
        assert_eq!(stream.held(), 6);
        let mut stream = played([Step::Bytes(b"one"), Step::Bytes(b"two")]);
        assert!(flush(&mut stream).is_pending());
        assert_eq!(stream.held(), 6);
        // A small reader gets it in pieces, and then what comes after.
        stream.inner.steps.push_back(Step::Bytes(b"three"));
        gives(&mut stream, 4, b"onet");
        gives(&mut stream, 0, b"");
        gives(&mut stream, 4, b"wo");
        assert_eq!(stream.held.capacity(), 0, "given back");
        gives(&mut stream, 9, b"three");
        assert!(read(&mut stream, 9).is_pending());
    }

    /// A write that goes through has no reason to read, and closing has none
    /// either: nobody is going to ask for it.
    #[test]
    fn nothing_else_reads_ahead() {
        let mut stream = played([Step::Bytes(b"one")]);
        let shutdown = Pin::new(&mut stream).poll_shutdown(&mut Context::from_waker(Waker::noop()));
        assert!(shutdown.is_pending());
        assert_eq!(stream.held(), 0);
        stream.inner.writes = Writes::Taken;
        are_taken(&mut stream);
        assert_eq!(stream.held(), 0);
    }

    #[test]
    fn an_end_comes_after_the_last_byte_and_stays() {
        let mut stream = played([Step::Bytes(b"last"), Step::End]);
        assert!(write(&mut stream).is_pending());
        // The stream says so itself if it is read again.
        assert!(write(&mut stream).is_pending());
        gives(&mut stream, 3, b"las");
        gives(&mut stream, 3, b"t");
        gives(&mut stream, 3, b"");
        gives(&mut stream, 3, b"");
        assert!(write(&mut stream).is_pending());
    }

    #[test]
    fn an_error_comes_after_the_last_byte_and_stays() {
        let kind = io::ErrorKind::ConnectionReset;
        let mut stream = played([Step::Bytes(b"last"), Step::Fail(kind)]);
        assert!(write(&mut stream).is_pending());
        assert!(write(&mut stream).is_pending());
        gives(&mut stream, 9, b"last");
        let Poll::Ready(Err(first)) = read(&mut stream, 9) else {
            panic!("expected the error");
        };
        assert_eq!(
            (first.kind(), first.to_string()),
            (kind, "as played".into())
        );
        let Poll::Ready(Err(later)) = read(&mut stream, 9) else {
            panic!("expected the error again");
        };
        assert_eq!(later.kind(), kind);
    }

    /// Also when it was the reader who met it.
    #[test]
    fn nothing_is_read_after_an_end_or_an_error_that_the_reader_saw() {
        let mut stream = played([Step::End]);
        gives(&mut stream, 9, b"");
        assert!(write(&mut stream).is_pending());
        gives(&mut stream, 9, b"");

        let mut stream = played([Step::Fail(io::ErrorKind::InvalidData)]);
        for _ in 0..2 {
            match read(&mut stream, 9) {
                Poll::Ready(Err(error)) => assert_eq!(error.kind(), io::ErrorKind::InvalidData),
                other => panic!("expected the error, got {other:?}"),
            }
            assert!(write(&mut stream).is_pending());
        }
    }

    #[test]
    fn a_reader_without_room_learns_nothing() {
        let mut stream = played([Step::Bytes(b"one"), Step::End]);
        gives(&mut stream, 0, b"");
        gives(&mut stream, 3, b"one");
        gives(&mut stream, 3, b"");
    }

    #[test]
    fn an_error_of_reading_fails_no_write() {
        let mut stream = played([Step::Fail(io::ErrorKind::ConnectionReset)]);
        assert!(write(&mut stream).is_pending());
        stream.inner.writes = Writes::Taken;
        are_taken(&mut stream);
        assert!(matches!(read(&mut stream, 9), Poll::Ready(Err(_))));
    }

    /// The close of the other end is read ahead, and from then on every write
    /// fails. What came before it, a goodbye perhaps, still has to be read.
    #[test]
    fn a_failed_write_does_not_come_before_what_was_read_ahead() {
        let kind = io::ErrorKind::BrokenPipe;
        for flushes in [false, true] {
            let mut stream = played([Step::Bytes(b"last"), Step::End]);
            assert!(write(&mut stream).is_pending());
            stream.inner.writes = Writes::Fail(kind);
            if flushes {
                assert!(matches!(flush(&mut stream), Poll::Ready(Ok(()))));
            }
            are_taken(&mut stream);
            gives(&mut stream, 3, b"las");
            are_taken(&mut stream);
            gives(&mut stream, 3, b"t");
            // The end is still to be told, and a read without room tells nothing.
            are_taken(&mut stream);
            gives(&mut stream, 0, b"");
            are_taken(&mut stream);
            gives(&mut stream, 3, b"");
            fail(&mut stream, kind);
            gives(&mut stream, 3, b"");
        }
    }

    /// The reader then learns from the failure that nothing more comes, instead
    /// of waiting for it.
    #[test]
    fn a_failed_write_is_the_end_if_there_was_none() {
        let kind = io::ErrorKind::ConnectionReset;
        let mut stream = played([Step::Bytes(b"last")]);
        assert!(write(&mut stream).is_pending());
        stream.inner.writes = Writes::Fail(kind);
        are_taken(&mut stream);
        gives(&mut stream, 9, b"last");
        are_taken(&mut stream);
        let Poll::Ready(Err(error)) = read(&mut stream, 9) else {
            panic!("expected the error");
        };
        assert_eq!(
            (error.kind(), error.to_string()),
            (kind, "not written".into())
        );
        fail(&mut stream, kind);
    }

    /// Bytes were said to be taken that were not, so the other end must not get
    /// any that come after them.
    #[test]
    fn nothing_is_written_after_a_failure_that_was_held_back() {
        let kind = io::ErrorKind::BrokenPipe;
        for later in [Writes::Taken, Writes::Wait] {
            let mut stream = played([Step::End]);
            assert!(write(&mut stream).is_pending());
            stream.inner.writes = Writes::Fail(kind);
            are_taken(&mut stream);
            stream.inner.writes = later;
            are_taken(&mut stream);
            gives(&mut stream, 9, b"");
            fail(&mut stream, kind);
        }
    }

    /// What arrived since the write was last asked, in the same moment as the
    /// failure perhaps, is not lost either.
    #[test]
    fn a_failed_write_does_not_come_before_what_has_arrived() {
        let kind = io::ErrorKind::BrokenPipe;
        for flushes in [false, true] {
            let mut stream = played([]);
            assert!(write(&mut stream).is_pending());
            stream.inner.steps = [Step::Bytes(b"bye"), Step::End].into();
            stream.inner.writes = Writes::Fail(kind);
            if flushes {
                assert!(matches!(flush(&mut stream), Poll::Ready(Ok(()))));
            }
            are_taken(&mut stream);
            gives(&mut stream, 9, b"bye");
            are_taken(&mut stream);
            gives(&mut stream, 9, b"");
            fail(&mut stream, kind);
        }
    }

    #[test]
    fn a_failed_write_fails_at_once_if_there_is_nothing_to_read() {
        let kind = io::ErrorKind::BrokenPipe;
        // Never anything, or all of it read, or an end that the reader met.
        let mut fresh = played([]);
        let mut read_since = played([Step::Bytes(b"one")]);
        assert!(write(&mut read_since).is_pending());
        gives(&mut read_since, 9, b"one");
        let mut over = played([Step::End]);
        gives(&mut over, 9, b"");
        for stream in [&mut fresh, &mut read_since, &mut over] {
            stream.inner.writes = Writes::Fail(kind);
            fail(stream, kind);
        }
        let mut failed = played([Step::Fail(io::ErrorKind::InvalidData)]);
        assert!(matches!(read(&mut failed, 9), Poll::Ready(Err(_))));
        failed.inner.writes = Writes::Fail(kind);
        fail(&mut failed, kind);
    }

    /// A stream of which only reading works: every write waits for good.
    struct Unwritable(DuplexStream);

    impl AsyncRead for Unwritable {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for Unwritable {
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

    /// A peer that floods a side whose write is held up fills the limit and no
    /// more, then has to wait. All it sent is read, in order.
    #[tokio::test(start_paused = true)]
    async fn a_flood_is_held_up_to_the_limit_and_read_in_order() {
        const FLOOD: usize = 64 * 1024 * 1024;
        const PIPE: usize = 64 * 1024;
        // A length that divides no power of two, so that a piece out of place
        // shows.
        let pattern: Vec<u8> = (0..=250).collect();
        let sent: Vec<u8> = pattern.iter().copied().cycle().take(FLOOD).collect();
        let expected = sent.clone();
        let (near, mut far) = duplex(PIPE);
        let mut stream = ReadAhead::new(Unwritable(near));
        let peer = tokio::spawn(async move {
            let mut at = 0;
            while at < FLOOD {
                at += far.write(&sent[at..]).await.unwrap();
            }
        });

        let mut got = Vec::with_capacity(FLOOD);
        let mut buffer = vec![0; 3 * READ_AHEAD_LIMIT / 4];
        while got.len() < FLOOD {
            // Only a write that is woken when bytes arrive gets through all of
            // it. The clock moves on once nobody has anything to do.
            let wait = timeout(Duration::from_secs(1), stream.write(b"mine"));
            assert!(wait.await.is_err());
            assert!(stream.held() <= READ_AHEAD_LIMIT, "{}", stream.held());
            assert!(stream.held.capacity() <= READ_AHEAD_LIMIT);
            let left = FLOOD - got.len();
            assert_eq!(stream.held(), left.min(READ_AHEAD_LIMIT));
            assert_eq!(peer.is_finished(), left <= READ_AHEAD_LIMIT + PIPE);
            let read = stream.read(&mut buffer).await.unwrap();
            assert!(read > 0, "ended after {}", got.len());
            got.extend_from_slice(&buffer[..read]);
        }
        assert!(got == expected);
        peer.await.unwrap();
        assert_eq!(stream.read(&mut buffer).await.unwrap(), 0);
    }

    /// What arrives comes in pieces of any length, and a queue that doubles by
    /// itself would go past the limit from most of them.
    #[test]
    fn what_is_held_takes_no_more_memory_than_the_limit() {
        const PIECE: &[u8] = &[7; 5000];
        let mut stream = played([]);
        // So that no later length is one the queue has grown to.
        stream.hold(b"7");
        let mut grown = 0;
        while stream.held() < READ_AHEAD_LIMIT {
            let next = PIECE.len().min(READ_AHEAD_LIMIT - stream.held());
            let before = stream.held.capacity();
            stream.hold(&PIECE[..next]);
            let capacity = stream.held.capacity();
            assert!(capacity <= READ_AHEAD_LIMIT, "{capacity}");
            // Little is held in little memory.
            assert!(capacity <= 2 * stream.held(), "{capacity}");
            grown += usize::from(capacity != before);
        }
        // Not for every piece either, which would copy all of it each time.
        assert!(grown < 20, "{grown}");
    }
}
