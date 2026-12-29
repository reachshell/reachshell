//! Whether the helper is still taking what the host sends. Every send to it
//! waits in one queue that the SSH connection shares among all channels, so how
//! long one send has waited says nothing. What counts is whether the connection
//! has moved at all:
//!
//! - the queue took a message of any command,
//! - the helper adjusted a channel's window and some of it is still open after
//!   what waited for it was sent,
//! - another [`STREAM_PROGRESS_BYTES`] were written to the stream. They may
//!   come in little pieces over a long time, so a write of no more than
//!   [`OWN_MESSAGE_BYTES`] is left out: a keepalive that happened to complete
//!   them would give a helper that takes nothing its time once more.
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

use reach_proto::limits::HELPER_SEND_TIMEOUT;
use tokio::sync::watch;
use tokio::time::timeout;

/// Bytes written to the stream that count as progress.
pub(crate) const STREAM_PROGRESS_BYTES: usize = 4 * 1024;

/// The largest write that is taken for a message the SSH connection sends by
/// itself, such as a keepalive (52 bytes, which russh writes alone), and not for
/// progress. Little that a command or a transfer sends is still progress once the
/// queue takes it. Only a helper that opens a used-up window by a few bytes at a
/// time gets nothing but such writes, and is taken to accept nothing.
pub(crate) const OWN_MESSAGE_BYTES: usize = 128;

/// The signs of progress of one connection.
#[derive(Clone, Default)]
pub(crate) struct Progress(Arc<watch::Sender<()>>);

impl Progress {
    /// The connection has moved.
    pub(crate) fn made(&self) {
        self.0.send_replace(());
    }

    /// Waits for `send` for as long as the connection moves. `None` once it has
    /// not for [`HELPER_SEND_TIMEOUT`].
    pub(crate) async fn awaiting<T>(&self, send: impl Future<Output = T>) -> Option<T> {
        let mut moved = self.0.subscribe();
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
}
