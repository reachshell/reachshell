//! Terminal mode of the host (`host --no-gui`): the live view, the approval
//! prompt and the disconnect control, over the events of `reach-host`.
//!
//! [`run`] drives one host from its invite to its end. Everything the helper or
//! a command wrote is untrusted and passes through the sanitiser before it is
//! shown; its rules for characters are those of `reach-text`. The sanitiser and
//! the form of sizes are public, for what the `reachshell` executable prints on
//! the helper's side.
//!
//! # A terminal that is slow or takes nothing
//!
//! Events are taken from the host at once, whatever the terminal does. A screen
//! that is behind leaves out output, oldest first, and says how much; command
//! texts are always shown whole. If anything but output is not on the screen
//! within [`VIEW_DEADLINE`], or the terminal does not take a piece of text
//! within [`TERMINAL_STALL_TIMEOUT`] or fails, there is no live view and the
//! host is disconnected (security invariant 5). The same happens when the input
//! ends, because nobody can decide or stop anything then.
#![forbid(unsafe_code)]

mod input;
mod sanitize;
mod screen;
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
use crate::screen::{Overfull, Taken, ToScreen, stalled, write_out};

pub use reach_text::{escape_json, in_line, readable_size};
pub use sanitize::name_in_line;
pub use tty::{
    MIN_COLUMNS, NotInteractive, TooNarrow, check_terminal, require_interactive, require_width,
};
pub use view::{View, render};

/// How long the terminal has to take one piece of text, at most 4 KiB.
pub const TERMINAL_STALL_TIMEOUT: Duration = Duration::from_secs(10);

/// How long after it was taken from the host an event other than output has to
/// be on the screen.
pub const VIEW_DEADLINE: Duration = Duration::from_secs(10);

/// How long [`run`] takes at most to return once it closes: for the host to say
/// that it is closed, and for the rest of the text to be shown.
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

/// Events on their way to what waits for the terminal, which takes them at all
/// times.
const HANDOVER: usize = 16;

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
/// While an approval request is open, a line with six digits is the code and
/// `deny` refuses; any other line decides nothing. At other times what is typed
/// is ignored.
///
/// `interrupt` is not polled again after it resolved.
///
/// # Errors
///
/// [`io::ErrorKind::TimedOut`] if the terminal stopped taking text or fell too
/// far behind, or the host did not close in [`CLOSE_TIMEOUT`]; and any error of
/// `input` or `output`.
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
    let (queue, queued) = mpsc::channel(HANDOVER);
    let (close_by, closing) = oneshot::channel();
    let host = handle.clone();
    let front_end = FrontEnd {
        handle,
        queue,
        asking: false,
        close: None,
        close_by: Some(close_by),
    };
    let writer = async {
        let written = async {
            let mut output = output;
            let written = write_out(&mut output, queued).await;
            if let Err(error) = &written
                && error.kind() == io::ErrorKind::TimedOut
            {
                let overfull = error.get_ref().is_some_and(|inner| inner.is::<Overfull>());
                let why = if overfull {
                    view::TOO_MUCH
                } else {
                    view::TOO_SLOW
                };
                say_why(&host, &mut output, why).await;
            }
            written
        };
        tokio::select! {
            biased;
            written = written => written,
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

/// For a screen that could not keep up: disconnects, and says `why` once the host
/// is closed, so that nothing runs behind the sentence.
async fn say_why<W: AsyncWrite + Unpin>(host: &HostHandle, output: &mut W, why: &str) {
    host.disconnect().await;
    host.closed().await;
    let text = format!("\n{why}\n");
    // A screen that takes nothing does not get it.
    let _ = timeout(TERMINAL_STALL_TIMEOUT, async {
        output.write_all(text.as_bytes()).await?;
        output.flush().await
    })
    .await;
}

/// Resolves once the time to close has passed.
async fn overdue(closing: oneshot::Receiver<Instant>) {
    match closing.await {
        Ok(at) => sleep_until(at).await,
        Err(_) => std::future::pending().await,
    }
}

fn taken(what: ToScreen) -> Taken {
    Taken {
        at: Instant::now(),
        what,
    }
}

/// The side of [`run`] that never waits for the terminal to take something.
struct FrontEnd {
    handle: HostHandle,
    queue: mpsc::Sender<Taken>,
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
                // The other side takes from the queue at all times, so waiting
                // for room here is not waiting for the terminal.
                (room, event) = async {
                    let room = queue.reserve().await.ok();
                    (room, events.next_event().await)
                } => {
                    let Some(event) = event else { break };
                    match event {
                        HostEvent::ApprovalRequested { .. } => self.asking = true,
                        HostEvent::SessionActive { .. }
                        | HostEvent::SessionEnded { .. }
                        | HostEvent::InviteSpent { .. } => self.asking = false,
                        _ => {}
                    }
                    if let Some(room) = room {
                        room.send(taken(ToScreen::Event(event)));
                    }
                }
                () = sleep_until(self.close.unwrap_or_else(Instant::now)), if !running => break,
            }
        }
        let by = self.close_by_now();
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
        // A terminal that takes nothing misses a line and nothing else.
        let _ = self.queue.try_send(taken(ToScreen::Notice(view::STOPPING)));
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
            line.parse::<VerificationCode>().ok().map(Decision::Code)
        };
        if let Some(decision) = decision {
            self.asking = false;
            self.handle.decide(decision).await;
        } else {
            let _ = self.queue.try_send(taken(ToScreen::Notice(view::REPROMPT)));
        }
    }
}
