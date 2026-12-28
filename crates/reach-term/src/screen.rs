//! What goes to the terminal, and what is left out when it is behind.
//!
//! The view must be timely, not only complete: a helper must not be able to put
//! it so far behind that what it does next is done unseen. So events are taken
//! from the host at once and wait here. Output may be left out, oldest first,
//! and the screen says how much. Everything else has to be on the screen within
//! [`VIEW_DEADLINE`], or there is no live view.
//!
//! Text is made only when it is about to be written, so that the view knows what
//! is on the screen and what was left out.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::pin::pin;
use std::time::Duration;

use bytes::Bytes;
use reach_host::{HostEvent, MAX_EVENT_BACKLOG_BYTES};
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::time::{Instant, sleep_until, timeout};

use crate::view::{STALLED, View};
use crate::{TERMINAL_STALL_TIMEOUT, VIEW_DEADLINE};

/// Output that has waited longer than this is left out.
const OUTPUT_DEADLINE: Duration = Duration::from_secs(5);

/// Most output that waits, in bytes; the oldest is left out first.
const OUTPUT_BACKLOG: usize = 128 * 1024;

/// Most of everything else that waits, in bytes: the longest command text on
/// every place the host runs commands in, and half as much again. More than
/// this cannot be shown in time.
const OTHER_BACKLOG: usize =
    (MAX_CONCURRENT_COMMANDS + MAX_CONCURRENT_COMMANDS / 2) * MAX_COMMAND_LEN;

/// What a waiting entry counts beside its bytes, so that many small ones are
/// bounded too.
const ENTRY: usize = 64;

// What the host accepts at once fits, and the queue stays below what the host
// core itself lets wait.
const _: () = assert!(
    OTHER_BACKLOG > MAX_CONCURRENT_COMMANDS * (MAX_COMMAND_LEN + ENTRY)
        && OTHER_BACKLOG < MAX_EVENT_BACKLOG_BYTES
);

/// Most output bytes that are turned into text in one go. What is not yet text
/// can still be left out.
const SLICE: usize = 512;

/// Most bytes written to the terminal in one piece.
const WRITE_PIECE: usize = 4096;

/// What the front end hands over.
pub(crate) enum ToScreen {
    /// An event of the host.
    Event(HostEvent),
    /// A line of the program's own.
    Notice(&'static str),
}

/// With the time it was taken from the host.
pub(crate) struct Taken {
    pub(crate) at: Instant,
    pub(crate) what: ToScreen,
}

enum Entry {
    Must(Taken),
    Output {
        at: Instant,
        seq: u64,
        stderr: bool,
        bytes: Bytes,
    },
    /// Output that was left out, in bytes for each command.
    Left(BTreeMap<u64, u64>),
}

#[derive(Default)]
struct Backlog {
    entries: VecDeque<Entry>,
    output: usize,
    other: usize,
}

fn weight(what: &ToScreen) -> usize {
    match what {
        ToScreen::Event(HostEvent::CommandStarted { text, .. }) => text.len() + ENTRY,
        ToScreen::Event(HostEvent::TransferStarted { path, .. }) => path.len() + ENTRY,
        _ => ENTRY,
    }
}

impl Backlog {
    fn push(&mut self, taken: Taken) {
        if let ToScreen::Event(HostEvent::CommandOutput { seq, stderr, bytes }) = taken.what {
            self.output += bytes.len() + ENTRY;
            self.entries.push_back(Entry::Output {
                at: taken.at,
                seq,
                stderr,
                bytes,
            });
            while self.output > OUTPUT_BACKLOG {
                self.leave_out_oldest();
            }
        } else {
            self.other += weight(&taken.what);
            self.entries.push_back(Entry::Must(taken));
        }
    }

    fn overfull(&self) -> bool {
        self.other > OTHER_BACKLOG
    }

    fn leave_out_oldest(&mut self) {
        let oldest = self
            .entries
            .iter()
            .position(|entry| matches!(entry, Entry::Output { .. }));
        let Some(oldest) = oldest else {
            self.output = 0;
            return;
        };
        let Some(Entry::Output { seq, bytes, .. }) = self.entries.remove(oldest) else {
            return;
        };
        self.output = self.output.saturating_sub(bytes.len() + ENTRY);
        let before = oldest
            .checked_sub(1)
            .and_then(|at| self.entries.get_mut(at));
        if let Some(Entry::Left(left)) = before {
            *left.entry(seq).or_default() += bytes.len() as u64;
        } else {
            let left = BTreeMap::from([(seq, bytes.len() as u64)]);
            self.entries.insert(oldest, Entry::Left(left));
        }
    }

    /// When the screen is too late: the deadline of the oldest entry that has
    /// to be shown.
    fn due(&self) -> Option<Instant> {
        self.entries.iter().find_map(|entry| match entry {
            Entry::Must(taken) => Some(taken.at + VIEW_DEADLINE),
            _ => None,
        })
    }

    /// What is left out at the front, with the output that is too old by now.
    fn take_left_out(&mut self, now: Instant) -> BTreeMap<u64, u64> {
        let mut total = BTreeMap::new();
        loop {
            match self.entries.front() {
                Some(Entry::Left(left)) => {
                    for (&seq, &bytes) in left {
                        *total.entry(seq).or_default() += bytes;
                    }
                }
                Some(Entry::Output { at, seq, bytes, .. })
                    if now.duration_since(*at) > OUTPUT_DEADLINE =>
                {
                    *total.entry(*seq).or_default() += bytes.len() as u64;
                    self.output = self.output.saturating_sub(bytes.len() + ENTRY);
                }
                _ => return total,
            }
            self.entries.pop_front();
        }
    }

    /// The next text for the screen, and by when it has to be there if it has
    /// to be at all.
    fn next(&mut self, view: &mut View) -> Option<(String, Option<Instant>)> {
        let left_out = self.take_left_out(Instant::now());
        if !left_out.is_empty() {
            let text = left_out
                .into_iter()
                .map(|(seq, bytes)| view.skipped(seq, bytes))
                .collect();
            return Some((text, None));
        }
        match self.entries.pop_front()? {
            Entry::Must(taken) => {
                self.other = self.other.saturating_sub(weight(&taken.what));
                let text = match taken.what {
                    ToScreen::Event(event) => view.render(&event),
                    ToScreen::Notice(notice) => view.notice(notice),
                };
                Some((text, Some(taken.at + VIEW_DEADLINE)))
            }
            Entry::Output {
                at,
                seq,
                stderr,
                mut bytes,
            } => {
                let slice = bytes.split_to(bytes.len().min(SLICE));
                self.output = self.output.saturating_sub(slice.len());
                if bytes.is_empty() {
                    self.output = self.output.saturating_sub(ENTRY);
                } else {
                    self.entries.push_front(Entry::Output {
                        at,
                        seq,
                        stderr,
                        bytes,
                    });
                }
                let event = HostEvent::CommandOutput {
                    seq,
                    stderr,
                    bytes: slice,
                };
                Some((view.render(&event), None))
            }
            // Taken above.
            Entry::Left(_) => Some((String::new(), None)),
        }
    }
}

pub(crate) fn stalled() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, STALLED)
}

/// The error of a queue that holds more than it keeps: what arrived was too
/// much, whether or not the terminal is slow.
#[derive(Debug)]
pub(crate) struct Overfull;

impl std::fmt::Display for Overfull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("more waited for the terminal than is kept")
    }
}

impl std::error::Error for Overfull {}

fn overfull() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, Overfull)
}

/// The queue from the front end, as far as it is still open.
struct Incoming {
    queued: mpsc::Receiver<Taken>,
    open: bool,
    backlog: Backlog,
}

impl Incoming {
    fn take(&mut self, taken: Option<Taken>) {
        match taken {
            Some(taken) => self.backlog.push(taken),
            None => self.open = false,
        }
    }

    /// Takes all that is there, without waiting.
    fn drain(&mut self) {
        while self.open {
            match self.queued.try_recv() {
                Ok(taken) => self.backlog.push(taken),
                Err(TryRecvError::Disconnected) => self.open = false,
                Err(TryRecvError::Empty) => break,
            }
        }
    }
}

/// Writes what the front end queues, until the queue ends. It takes from the
/// queue at all times, also while the terminal keeps it waiting.
///
/// # Errors
///
/// [`io::ErrorKind::TimedOut`] if the terminal takes nothing, is too far
/// behind to be a live view, or [`Overfull`] if more waits than is kept; any
/// error of `output`.
pub(crate) async fn write_out<W>(output: &mut W, queued: mpsc::Receiver<Taken>) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut incoming = Incoming {
        queued,
        open: true,
        backlog: Backlog::default(),
    };
    let mut view = View::default();
    loop {
        incoming.drain();
        if incoming.backlog.overfull() {
            return Err(overfull());
        }
        if let Some((text, due)) = incoming.backlog.next(&mut view) {
            write_text(output, &text, due, &mut incoming).await?;
        } else if incoming.open {
            let taken = incoming.queued.recv().await;
            incoming.take(taken);
        } else {
            break;
        }
    }
    write_text(output, &view.finish(), None, &mut incoming).await
}

async fn write_text<W>(
    output: &mut W,
    text: &str,
    due: Option<Instant>,
    incoming: &mut Incoming,
) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut rest = text;
    while !rest.is_empty() {
        // Between characters: a Windows console takes no half ones.
        let end = rest.floor_char_boundary(WRITE_PIECE);
        let Some((piece, tail)) = rest.split_at_checked(end) else {
            break;
        };
        let mut written = pin!(timeout(TERMINAL_STALL_TIMEOUT, async {
            output.write_all(piece.as_bytes()).await?;
            output.flush().await
        }));
        loop {
            // What is being written comes before all that waits.
            let due = due.or_else(|| incoming.backlog.due());
            tokio::select! {
                biased;
                written = &mut written => {
                    written.map_err(|_| stalled())??;
                    break;
                }
                () = sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                    return Err(stalled());
                }
                taken = incoming.queued.recv(), if incoming.open => {
                    incoming.take(taken);
                    if incoming.backlog.overfull() {
                        return Err(overfull());
                    }
                }
            }
        }
        rest = tail;
        // A terminal that is always ready must not keep the input and the
        // interrupt waiting.
        tokio::task::yield_now().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use reach_proto::exec::Shell;
    use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS};

    use super::*;

    fn started(seq: u64) -> Taken {
        Taken {
            at: Instant::now(),
            what: ToScreen::Event(HostEvent::CommandStarted {
                seq,
                shell: Shell::Sh,
                text: "x".repeat(MAX_COMMAND_LEN),
            }),
        }
    }

    #[test]
    fn a_path_counts_with_its_bytes() {
        let transfer = ToScreen::Event(HostEvent::TransferStarted {
            seq: 1,
            direction: reach_proto::transfer::Direction::FromHost,
            path: "/a/path".to_owned(),
            size: None,
            force: false,
        });
        assert_eq!(weight(&transfer), 7 + ENTRY);
    }

    /// What the host accepts at once, the screen takes: the longest text on
    /// every place there is. More than twice as much it does not keep.
    #[tokio::test]
    async fn the_queue_holds_every_command_the_host_runs_at_once() {
        let mut backlog = Backlog::default();
        let at_once = MAX_CONCURRENT_COMMANDS as u64;
        for seq in 1..=at_once {
            backlog.push(started(seq));
        }
        assert!(!backlog.overfull());
        for seq in at_once..=2 * at_once {
            backlog.push(started(seq));
        }
        assert!(backlog.overfull());
    }
}
