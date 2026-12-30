//! Whether the helper is still taking what the host sends. Every send to it
//! waits in one queue that the SSH connection shares among all channels, so how
//! long one send has waited says nothing. What counts is whether the connection
//! has moved at all:
//!
//! - the queue took a message of any command,
//! - the helper adjusted a channel's window and some of it is still open after
//!   what waited for it was sent,
//! - another [`STREAM_PROGRESS_BYTES`] were written to the stream that the helper
//!   had a part in.
//!
//! The last may come in little pieces over a long time. A keepalive goes out
//! whether the helper takes anything or not, so one that happened to complete
//! them would give a helper that takes nothing its time once more. A write of no
//! more than [`OWN_MESSAGE_BYTES`] therefore counts only if a window adjustment
//! let it go. russh writes what an adjustment lets go before it reads on, and it
//! reads one message at a time: such a write comes between the adjustment and
//! the next read of the stream, and an answer to the helper, or a keepalive,
//! normally after that read. The few bytes that can slip in between, such as a
//! keepalive that is due just then, follow something the helper did.
//!
//! Only when none of these happened for [`HELPER_SEND_TIMEOUT`] is the helper
//! taken to accept nothing. A slow link is not cut off by that. The SSH window
//! is the one limit left: with all of a window on its way, the next sign of life
//! is the helper's adjustment. russh sends one once more than a sixteenth of
//! the window has been read from a channel somebody reads (the helper core), or
//! once less than half is left of one nobody reads as a channel. This catches a
//! helper that is stuck, not one that means to hold the session: it can always
//! take or grant a little.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use reach_proto::limits::HELPER_SEND_TIMEOUT;
use tokio::sync::watch;
use tokio::time::timeout;

/// Bytes written to the stream that count as progress.
pub(crate) const STREAM_PROGRESS_BYTES: usize = 4 * 1024;

/// The largest write that can be a message the SSH connection sends by itself,
/// such as a keepalive (52 bytes, which russh writes alone), and is no progress
/// unless a window adjustment let it go. The start of a key exchange, which russh
/// sends once an hour, is larger and counts: if it falls into the time of a stuck
/// helper and completes the bytes, that begins once more.
pub(crate) const OWN_MESSAGE_BYTES: usize = 128;

/// The signs of progress of one connection.
#[derive(Clone, Default)]
pub(crate) struct Progress {
    moved: Arc<watch::Sender<()>>,
    /// Whether a window was adjusted since the stream was last read.
    adjusted: Arc<AtomicBool>,
}

impl Progress {
    /// The connection has moved.
    pub(crate) fn made(&self) {
        self.moved.send_replace(());
    }

    /// The helper has adjusted a window, of which `left` bytes are open after
    /// russh has sent what waited for it. What is written before the stream is
    /// read again was normally let go by that. An adjustment that leaves none
    /// open moved nothing by itself, such as one of zero bytes; what it let go
    /// counts when it is written to the stream, which is next.
    pub(crate) fn adjusted(&self, left: u32) {
        self.adjusted.store(true, Ordering::Relaxed);
        if left > 0 {
            self.made();
        }
    }

    /// The stream is read again.
    pub(crate) fn reading(&self) {
        self.adjusted.store(false, Ordering::Relaxed);
    }

    /// Whether a write of `length` bytes is one the helper had a part in.
    pub(crate) fn counts(&self, length: usize) -> bool {
        length > OWN_MESSAGE_BYTES || self.adjusted.load(Ordering::Relaxed)
    }

    /// Waits for `send` for as long as the connection moves. `None` once it has
    /// not for [`HELPER_SEND_TIMEOUT`].
    pub(crate) async fn awaiting<T>(&self, send: impl Future<Output = T>) -> Option<T> {
        let mut moved = self.moved.subscribe();
        // Kept across the signs of progress: it keeps its place in the queue.
        let mut send = pin!(send);
        loop {
            tokio::select! {
                biased;
                sent = &mut send => {
                    self.made();
                    return Some(sent);
                }
                // The sender is `self`, so this is a change or the limit.
                waited = timeout(HELPER_SEND_TIMEOUT, moved.changed()) => {
                    if waited.is_err() {
                        return None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::{Instant, sleep};

    use super::*;

    /// The limit is on standing still, not on the whole wait.
    #[tokio::test(start_paused = true)]
    async fn every_sign_of_progress_starts_the_limit_again() {
        let progress = Progress::default();
        let other = progress.clone();
        let signs = tokio::spawn(async move {
            for _ in 0..10 {
                sleep(HELPER_SEND_TIMEOUT - Duration::from_secs(1)).await;
                other.made();
            }
        });
        let began = Instant::now();
        let sent = progress.awaiting(sleep(8 * HELPER_SEND_TIMEOUT)).await;
        assert!(sent.is_some());
        assert!(began.elapsed() >= 8 * HELPER_SEND_TIMEOUT);
        signs.abort();

        let began = Instant::now();
        let sent = progress.awaiting(std::future::pending::<()>()).await;
        assert!(sent.is_none());
        assert_eq!(began.elapsed().as_secs(), HELPER_SEND_TIMEOUT.as_secs());
    }

    /// Whoever grants bytes that nothing uses up takes something; whoever grants
    /// none, or less than was waiting, has yet to show it.
    #[tokio::test(start_paused = true)]
    async fn an_adjustment_is_progress_if_it_leaves_some_of_the_window_open() {
        const LATER: Duration = Duration::from_secs(20);
        for (left, limit) in [(0, HELPER_SEND_TIMEOUT), (1, LATER + HELPER_SEND_TIMEOUT)] {
            let progress = Progress::default();
            let began = Instant::now();
            let adjusted = async {
                sleep(LATER).await;
                progress.adjusted(left);
                std::future::pending::<()>().await;
            };
            tokio::select! {
                waited = progress.awaiting(std::future::pending::<()>()) => {
                    assert!(waited.is_none());
                }
                () = adjusted => {}
            }
            assert_eq!(began.elapsed().as_secs(), limit.as_secs(), "{left}");
            // Either way it lets the next small write count.
            assert!(progress.counts(1));
        }
    }
}
