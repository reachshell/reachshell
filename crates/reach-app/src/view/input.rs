//! What a [`View`] takes, and what a log can make it keep.
//!
//! The events of a host and the records of a helper's audit log both become a
//! [`ViewInput`]. A record is not dressed up as a [`HostEvent`]: the frame watch
//! goes by those. A log promises nothing. Every program of the same user can write
//! one with a good chain, so what bounds the view is checked here and in
//! [`View::take`], and not taken from the record.

use std::borrow::Cow;
use std::time::Instant;

use reach_audit::{DEFAULT_SHELL, Exit, Record, TransferResult, kept_output};
use reach_host::HostEvent;
use reach_proto::exec::Shell;
use reach_proto::limits::{
    MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_IPC_CONNECTIONS, MAX_TRANSFER_PATH_LEN,
};
use reach_proto::transfer::Direction;
use reach_text::{COMMAND_BYTE_COST, TEXT_FIXED_COST};

use super::{ENTRY_COST, MAX_ROW_CHARS, MOST_OF_ONE, ROW_COST, VIEW_KEPT_BYTES, View};

/// How many entries that run the work view keeps in full. More do not run at once in
/// a true log, except for a moment: the next can begin before the end of the last is
/// written.
pub(crate) const WORK_RUNNING_FULL: usize = 8;

/// How many entries that run the work view keeps at all: more than a session process
/// can have. Of a command behind the first [`WORK_RUNNING_FULL`] it is one row of the
/// text, and what is behind these is counted.
pub(crate) const WORK_RUNNING_KEPT: usize = 32;

/// Most that an entry behind the first [`WORK_RUNNING_FULL`] counts for. That is a
/// transfer: a path is short, so it is kept whole.
pub(super) const MOST_OF_A_SHORT_ONE: usize = MAX_TRANSFER_PATH_LEN * COMMAND_BYTE_COST
    + MAX_TRANSFER_PATH_LEN * COMMAND_BYTE_COST / 256
    + TEXT_FIXED_COST
    + ENTRY_COST;

const _: () = assert!(WORK_RUNNING_FULL == MAX_CONCURRENT_COMMANDS);
const _: () = assert!(WORK_RUNNING_KEPT == MAX_IPC_CONNECTIONS);
/// A command there has one row, and a character at most four bytes.
const _: () = assert!(MAX_ROW_CHARS * 4 + ROW_COST + ENTRY_COST <= MOST_OF_A_SHORT_ONE);
/// What runs always fits, whatever a log says. It rests on the two lengths that
/// [`inputs_of`] checks.
const _: () = assert!(
    WORK_RUNNING_FULL * MOST_OF_ONE + (WORK_RUNNING_KEPT - WORK_RUNNING_FULL) * MOST_OF_A_SHORT_ONE
        <= VIEW_KEPT_BYTES
);

/// Whose window a view is in. It chooses the sentences, and what may run at once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Side {
    /// The live view of a host person, over the events of the host core.
    Host,
    /// The work view of a helper, over the records of their own audit log.
    Helper,
}

/// One thing that a view has a row of.
pub(crate) enum ViewInput<'a> {
    CommandStarted {
        seq: u64,
        /// None if the helper named none, which only a log says: a host knows which
        /// one it took.
        shell: Option<Shell>,
        text: &'a str,
        at: Instant,
    },
    /// Of a host as it comes. Of a helper all there is of a stream, at the end of the
    /// command, standard output first.
    Output {
        seq: u64,
        stderr: bool,
        bytes: Cow<'a, [u8]>,
    },
    CommandFinished {
        seq: u64,
        exit: Exit,
        /// Whether the log says that it does not have all of the output.
        cut: bool,
        /// Bytes of output that the host core left out. A log has no such number.
        skipped: u64,
        at: Instant,
    },
    TransferStarted {
        seq: u64,
        to_host: bool,
        path: &'a str,
        /// Only the host core says these two; of a log they are not shown.
        size: Option<u64>,
        force: bool,
        #[expect(dead_code, reason = "no row says when it was")]
        at: Instant,
    },
    TransferFinished {
        seq: u64,
        result: &'a TransferResult,
        size: u64,
        /// Only from the host core: the work view has no row for it.
        sha256: Option<&'a str>,
        at: Instant,
    },
    InfoSent {
        #[expect(dead_code, reason = "no row says when it was")]
        at: Instant,
    },
    /// Everything that ran is over: the host core said so, or a log has its last record.
    SessionEnded { at: Instant },
}

/// What an event of the host core is for a view, if it is of a row.
pub(super) fn input_of(event: &HostEvent, at: Instant) -> Option<ViewInput<'_>> {
    Some(match event {
        HostEvent::CommandStarted { seq, shell, text } => ViewInput::CommandStarted {
            seq: *seq,
            shell: Some(*shell),
            text,
            at,
        },
        HostEvent::CommandOutput { seq, stderr, bytes } => ViewInput::Output {
            seq: *seq,
            stderr: *stderr,
            bytes: Cow::Borrowed(bytes),
        },
        HostEvent::CommandFinished {
            seq,
            exit,
            output_skipped,
        } => ViewInput::CommandFinished {
            seq: *seq,
            exit: exit.clone(),
            cut: false,
            skipped: *output_skipped,
            at,
        },
        HostEvent::TransferStarted {
            seq,
            direction,
            path,
            size,
            force,
        } => ViewInput::TransferStarted {
            seq: *seq,
            to_host: *direction == Direction::ToHost,
            path,
            size: *size,
            force: *force,
            at,
        },
        HostEvent::TransferFinished {
            seq,
            result,
            size,
            sha256,
        } => ViewInput::TransferFinished {
            seq: *seq,
            result,
            size: *size,
            sha256: Some(sha256),
            at,
        },
        HostEvent::InfoSent { .. } => ViewInput::InfoSent { at },
        HostEvent::SessionEnded { .. } => ViewInput::SessionEnded { at },
        _ => return None,
    })
}

/// The record is none that a session process writes. The log stops there for good,
/// as where a line does not verify.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NotOfASession;

/// Adds to `out` what a record of a helper's log is for the work view; `age` turns
/// its time into an instant. Of a record that no session process writes nothing is
/// added.
///
/// The reader of a log bounds only the line, at 8 MiB, and a byte of text can count
/// for seven that are kept. So the lengths are checked here, before anything is.
pub(crate) fn inputs_of<'a>(
    (time, record): &'a (u64, Record),
    age: impl Fn(u64) -> Instant,
    out: &mut Vec<ViewInput<'a>>,
) -> Result<(), NotOfASession> {
    let at = age(*time);
    match record {
        Record::CommandStarted {
            seq, shell, text, ..
        } => {
            if text.len() > MAX_COMMAND_LEN {
                return Err(NotOfASession);
            }
            let shell = match shell.as_str() {
                DEFAULT_SHELL => None,
                named => Some(named.parse().map_err(|_| NotOfASession)?),
            };
            out.push(ViewInput::CommandStarted {
                seq: *seq,
                shell,
                text,
                at,
            });
        }
        Record::CommandFinished {
            seq,
            exit,
            stdout,
            stderr,
            truncated,
            ..
        } => {
            let stdout = kept_output(stdout).ok_or(NotOfASession)?;
            let stderr = kept_output(stderr).ok_or(NotOfASession)?;
            out.extend([(false, stdout), (true, stderr)].map(|(stderr, bytes)| {
                ViewInput::Output {
                    seq: *seq,
                    stderr,
                    bytes: Cow::Owned(bytes),
                }
            }));
            out.push(ViewInput::CommandFinished {
                seq: *seq,
                exit: exit.clone(),
                cut: *truncated,
                skipped: 0,
                at,
            });
        }
        Record::TransferStarted {
            seq,
            direction,
            path,
            force,
        } => {
            if path.len() > MAX_TRANSFER_PATH_LEN {
                return Err(NotOfASession);
            }
            out.push(ViewInput::TransferStarted {
                seq: *seq,
                to_host: *direction == Direction::ToHost,
                path,
                size: None,
                force: *force,
                at,
            });
        }
        Record::TransferFinished {
            seq, result, size, ..
        } => out.push(ViewInput::TransferFinished {
            seq: *seq,
            result,
            size: *size,
            sha256: None,
            at,
        }),
        Record::InfoSent { .. } => out.push(ViewInput::InfoSent { at }),
        Record::SessionOpened { .. } | Record::SessionClosed { .. } => {}
    }
    Ok(())
}

/// The most that the work view of a helper keeps, by [`View::kept_bytes`], while it
/// takes these records of a log, each with its time, up to the first that no session
/// process writes. Only for tests and fuzz targets, which cannot reach the view of a
/// log: nothing is drawn and the times do not count.
#[doc(hidden)]
#[must_use]
pub fn work_view_keeps(records: &[(u64, Record)]) -> usize {
    let now = Instant::now();
    let mut view = View::new(&[], Side::Helper, now);
    let (mut inputs, mut most) = (Vec::new(), 0);
    for record in records {
        if inputs_of(record, |_| now, &mut inputs).is_err() {
            break;
        }
        for input in inputs.drain(..) {
            view.take(&input);
            most = most.max(view.kept_bytes());
        }
    }
    most
}
