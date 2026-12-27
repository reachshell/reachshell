//! Terminal mode of the host (`host --no-gui`): the live view, the approval
//! prompt and the disconnect control, over the events of `reach-host`.
//!
//! [`run`] drives one host from its invite to its end. Everything the helper or
//! a command wrote is untrusted and passes through the sanitiser before it is
//! shown.
//!
//! # A terminal that takes nothing
//!
//! Writing never holds up taking events for long: the two run beside each other
//! over a short queue. A slow terminal delays the view; the host core then
//! leaves output out and says how much. A terminal that does not take a piece
//! of text within [`TERMINAL_STALL_TIMEOUT`], or fails, shows nothing any more,
//! so there is no live view and the host is disconnected (security invariant
//! 5). The same happens when the input ends, because nobody can decide or stop
//! anything then.
#![forbid(unsafe_code)]

mod input;
mod sanitize;
mod tty;
mod view;

use std::future::Future;
use std::io;
use std::pin::pin;
use std::time::Duration;

use reach_host::{Decision, HostEvent, HostEvents, HostHandle};
use reach_proto::code::VerificationCode;
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::input::Lines;

pub use tty::{NotInteractive, check_terminal, require_interactive};
pub use view::{View, render};

/// How long the terminal has to take one piece of text, at most 4 KiB.
pub const TERMINAL_STALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long [`run`] takes at most to return once it closes: for the host to say
/// that it is closed, and for the rest of the text to be shown.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

/// Texts, of one event each, that wait for the terminal.
const QUEUED_TEXTS: usize = 8;

/// Most bytes written to the terminal in one piece.
const WRITE_PIECE: usize = 4096;

/// Where [`run`] takes the events from: the [`HostEvents`] of a host.
pub trait Events: Send {
    /// The next event, `None` after the last one. Must be cancel safe.
    fn next_event(&mut self) -> impl Future<Output = Option<HostEvent>> + Send;
}

impl Events for HostEvents {
    async fn next_event(&mut self) -> Option<HostEvent> {
        self.recv().await
    }
}

impl Events for mpsc::Receiver<HostEvent> {
    async fn next_event(&mut self) -> Option<HostEvent> {
        self.recv().await
    }
}

/// Shows the host's events on `output`, takes the person's answers from `input`
/// and disconnects when `interrupt` resolves (Ctrl-C and the signals of the
/// embedding program). Returns once the host is closed.
///
/// While an approval request is open, a line with six digits picks a code and
/// `deny` refuses; any other line decides nothing. At other times what is typed
/// is ignored.
///
/// `interrupt` is not polled again after it resolved.
///
/// # Errors
///
/// [`io::ErrorKind::TimedOut`] if the terminal stopped taking text or the host
/// did not close in [`CLOSE_TIMEOUT`], and any error of `input` or `output`.
/// The host is disconnected in each case.
pub async fn run<E, R, W>(
    handle: HostHandle,
    events: E,
    input: R,
    output: W,
    interrupt: impl Future<Output = ()>,
) -> io::Result<()>
where
    E: Events,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (queue, queued) = mpsc::channel(QUEUED_TEXTS);
    let (close_by, closing) = oneshot::channel();
    let front_end = FrontEnd {
        handle,
        queue,
        view: View::default(),
        asking: false,
        close: None,
        close_by: Some(close_by),
    };
    let writer = async {
        tokio::select! {
            biased;
            written = write_out(output, queued) => written,
            () = overdue(closing) => Err(stalled()),
        }
    };
    // In this order: at the deadline the front end lets go of the queue first,
    // and a writer that has shown everything is not overdue.
    let (front_end, written) = tokio::join!(
        biased;
        front_end.run(events, input, interrupt),
        writer
    );
    written.and(front_end)
}

fn stalled() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "the terminal or the host did not finish in time",
    )
}

/// Resolves once the time to close has passed.
async fn overdue(closing: oneshot::Receiver<Instant>) {
    match closing.await {
        Ok(at) => sleep_until(at).await,
        Err(_) => std::future::pending().await,
    }
}

/// Writes the queued texts until the queue ends.
async fn write_out<W>(mut output: W, mut queued: mpsc::Receiver<String>) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    while let Some(text) = queued.recv().await {
        let mut rest = text.as_str();
        while !rest.is_empty() {
            // Between characters: a Windows console takes no half ones.
            let end = rest.floor_char_boundary(WRITE_PIECE);
            let Some((piece, tail)) = rest.split_at_checked(end) else {
                break;
            };
            let taken = async {
                output.write_all(piece.as_bytes()).await?;
                output.flush().await
            };
            timeout(TERMINAL_STALL_TIMEOUT, taken)
                .await
                .map_err(|_| stalled())??;
            rest = tail;
        }
    }
    Ok(())
}

/// The side of [`run`] that never waits for the terminal to take something.
struct FrontEnd {
    handle: HostHandle,
    queue: mpsc::Sender<String>,
    view: View,
    /// An approval request is open.
    asking: bool,
    /// By when everything has to be over, once closing.
    close: Option<Instant>,
    close_by: Option<oneshot::Sender<Instant>>,
}

impl FrontEnd {
    async fn run<E: Events, R: AsyncBufRead + Unpin>(
        mut self,
        mut events: E,
        input: R,
        interrupt: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let mut lines = Lines::new(input);
        let mut interrupt = pin!(interrupt);
        let mut result = Ok(());
        // Beside `self`, which the other branches change.
        let queue = self.queue.clone();
        loop {
            let running = self.close.is_none();
            tokio::select! {
                () = &mut interrupt, if running => self.stop().await,
                line = lines.next(), if running => match line {
                    Ok(Some(line)) => self.answer(&line).await,
                    Ok(None) => self.stop().await,
                    Err(error) => {
                        result = Err(error);
                        self.stop().await;
                    }
                },
                // The terminal failed.
                () = queue.closed(), if running => self.stop().await,
                // An event is taken only when there is room for its text, so
                // that what waits here stays small.
                (room, event) = async {
                    let room = queue.reserve().await.ok();
                    (room, events.next_event().await)
                } => {
                    let Some(event) = event else { break };
                    match event {
                        HostEvent::ApprovalRequested { .. } => self.asking = true,
                        HostEvent::SessionActive
                        | HostEvent::SessionEnded { .. }
                        | HostEvent::InviteSpent { .. } => self.asking = false,
                        _ => {}
                    }
                    let text = self.view.render(&event);
                    if let Some(room) = room
                        && !text.is_empty()
                    {
                        room.send(text);
                    }
                }
                () = sleep_until(self.close.unwrap_or_else(Instant::now)), if !running => break,
            }
        }
        let by = self.close_by_now();
        let rest = self.view.finish();
        if !rest.is_empty() {
            // A terminal that failed or is overdue gets no more.
            let _ = timeout_at(by, self.queue.send(rest)).await;
        }
        // The host is over already, unless the events came from elsewhere.
        self.handle.disconnect().await;
        timeout_at(by, self.handle.closed())
            .await
            .map_err(|_| stalled())?;
        result
    }

    /// Starts the time to close, if it does not run yet, and says when it ends.
    fn close_by_now(&mut self) -> Instant {
        let by = *self
            .close
            .get_or_insert_with(|| Instant::now() + CLOSE_TIMEOUT);
        if let Some(told) = self.close_by.take() {
            // The writer is gone, which needs no limit.
            let _ = told.send(by);
        }
        by
    }

    /// The disconnect control. The events about the end are still taken.
    async fn stop(&mut self) {
        self.handle.disconnect().await;
        self.asking = false;
        self.close_by_now();
        // A terminal that takes nothing misses a line and nothing else. The
        // view changes only if the line goes out: its newlines must not be lost.
        if let Ok(room) = self.queue.try_reserve() {
            room.send(self.view.notice(view::STOPPING));
        }
    }

    /// What the person typed. Nothing of it is shown again.
    async fn answer(&mut self, line: &str) {
        if !self.asking {
            return;
        }
        let line = line.trim();
        let decision = if line.eq_ignore_ascii_case("deny") {
            Some(Decision::Deny)
        } else {
            line.parse::<VerificationCode>().ok().map(Decision::Pick)
        };
        if let Some(decision) = decision {
            self.asking = false;
            self.handle.decide(decision).await;
        } else {
            let _ = self.queue.try_send(format!("{}\n", view::REPROMPT));
        }
    }
}
