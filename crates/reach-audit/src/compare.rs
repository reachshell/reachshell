//! Lining up the two logs of one session.
//!
//! The helper numbers commands, transfers and requests for information in one
//! sequence and records each before it sends it. The host takes the number over,
//! records the start before it does anything, and records the end before it
//! answers. So the numbers line the logs up, and what the helper's record says it
//! had from the host tells which records the host must have.
//!
//! Either log may be a lie, so whatever two honest logs cannot say about one event
//! is a [`Difference`]. What they can say, although something is missing or was
//! not compared, is a [`Note`]. The rules and their reasons are in the
//! architecture overview, "Audit log".

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use data_encoding::{BASE64, HEXLOWER};
use reach_proto::limits::{MAX_REFUSAL_LEN, MAX_UNACKED_BLOCKS, TRANSFER_BLOCK};
use reach_proto::transfer::{Direction, Failure};
use sha2::{Digest, Sha256};

use crate::{Exit, Record, Side, TransferResult, Verified};

/// What comparing two logs found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// What the logs of an honest session do not differ in. None: they agree.
    pub differences: Vec<Difference>,
    /// What the logs leave open.
    pub notes: Vec<Note>,
}

/// Why two logs cannot be compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CompareError {
    /// Both were written by the same side.
    #[error("both logs are from the same side of a session")]
    SameSide,
    /// They name different sessions.
    #[error("the logs are from two different sessions")]
    OtherSession,
    /// One does not begin with the opening of a session, or has a second one.
    #[error("a log does not have exactly one opening of a session, at its start")]
    NoOpening,
}

/// Something two honest logs of one session agree in, and these do not. There is
/// one honest exception: a host that could not write the end of something to its
/// log still answers, and then has ended the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Difference {
    /// The key of the host or of the helper.
    Keys,
    /// The verification code.
    VerificationCode,
    /// The relay.
    Relay,
    /// A record that the other log has to have and has not, or one that a log has
    /// twice or without its start.
    OnlyOn {
        /// The log that has it.
        side: Side,
        /// Its number.
        seq: u64,
    },
    /// Something that a log has after the end of the session.
    AfterClosed {
        /// Whose log it is.
        side: Side,
    },
    /// The text of a command.
    Text {
        /// Number of the command.
        seq: u64,
    },
    /// The shell of a command for which the helper named one.
    Shell {
        /// Number of the command.
        seq: u64,
    },
    /// How a command ended, or that the host's log does not say, or has one that
    /// the helper saw refused.
    Exit {
        /// Number of the command.
        seq: u64,
    },
    /// The output of a command.
    Output {
        /// Number of the command.
        seq: u64,
        /// Whether it is standard error.
        stderr: bool,
    },
    /// The path of a transfer.
    Path {
        /// Number of the transfer.
        seq: u64,
    },
    /// Which way a transfer went.
    Direction {
        /// Number of the transfer.
        seq: u64,
    },
    /// Whether a transfer to the host might replace a file.
    Force {
        /// Number of the transfer.
        seq: u64,
    },
    /// Size or hash of what was transferred.
    Content {
        /// Number of the transfer.
        seq: u64,
    },
    /// What the number stands for, or how a transfer ended.
    Kind {
        /// The number.
        seq: u64,
    },
}

/// Something the two logs of an honest session can leave open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The log does not say how the session ended.
    NotClosed {
        /// Whose log it is.
        side: Side,
    },
    /// Only the helper has it, and nothing in its record shows that the host had
    /// begun.
    RefusedBeforeText {
        /// Its number.
        seq: u64,
    },
    /// It was cut short, or a log does not have its end. The output the helper has
    /// is the start of the host's, if both have an end; size and hash of a failed
    /// transfer were not compared.
    CutShort {
        /// Its number.
        seq: u64,
    },
    /// The host sent the whole file and the helper did not keep it. What the
    /// helper had of it fits: no more than the host sent, and the same if as much.
    NotKept {
        /// Number of the transfer.
        seq: u64,
    },
    /// The host has the file, and the helper did not learn that. Size and hash are
    /// the same.
    EndUnseen {
        /// Number of the transfer.
        seq: u64,
    },
}

/// Whether a log begins with the opening of a session and has no second one, as
/// [`compare`] needs it.
///
/// # Errors
///
/// [`CompareError::NoOpening`] if not.
pub fn check_opening(log: &Verified) -> Result<(), CompareError> {
    Opening::of(log).map(|_| ())
}

/// Compares the two logs of one session, given in either order.
///
/// # Errors
///
/// See [`CompareError`].
pub fn compare(mine: &Verified, theirs: &Verified) -> Result<Comparison, CompareError> {
    let (mine, theirs) = (Log::read(mine)?, Log::read(theirs)?);
    let (helper, host) = match (mine.opening.side, theirs.opening.side) {
        (Side::Helper, Side::Host) => (mine, theirs),
        (Side::Host, Side::Helper) => (theirs, mine),
        _ => return Err(CompareError::SameSide),
    };
    if helper.opening.session_id != host.opening.session_id {
        return Err(CompareError::OtherSession);
    }

    let mut found = Comparison {
        differences: Vec::new(),
        notes: Vec::new(),
    };
    for (same, difference) in [
        (helper.opening.keys == host.opening.keys, Difference::Keys),
        (
            helper.opening.code == host.opening.code,
            Difference::VerificationCode,
        ),
        (
            helper.opening.relay == host.opening.relay,
            Difference::Relay,
        ),
    ] {
        found.unless(same, difference);
    }
    for log in [&helper, &host] {
        let side = log.opening.side;
        for &seq in &log.surplus {
            let side = side.clone();
            found.differences.push(Difference::OnlyOn { side, seq });
        }
        if log.goes_on {
            let side = side.clone();
            found.differences.push(Difference::AfterClosed { side });
        }
        if !log.closed {
            found.notes.push(Note::NotClosed { side: side.clone() });
        }
    }
    for (&seq, event) in &helper.events {
        match host.events.get(&seq) {
            Some(theirs) => found.both(seq, event, theirs),
            None => found.only_helper(seq, event),
        }
    }
    for &seq in host.events.keys() {
        if !helper.events.contains_key(&seq) {
            let side = Side::Host;
            found.differences.push(Difference::OnlyOn { side, seq });
        }
    }
    Ok(found)
}

/// What a log has of one stream of output: its hash and the kept start. `verify`
/// does not look whether they fit.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stream<'a> {
    sha256: &'a str,
    kept: &'a str,
}

impl Stream<'_> {
    /// Whether what is kept of this is the start of what is kept of `whole`.
    fn begins(self, whole: Self) -> bool {
        let kept = |stream: Self| BASE64.decode(stream.kept.as_bytes());
        matches!((kept(self), kept(whole)), (Ok(start), Ok(whole)) if whole.starts_with(&start))
    }
}

#[derive(Clone, Copy)]
struct CommandEnd<'a> {
    exit: &'a Exit,
    stdout: Stream<'a>,
    stderr: Stream<'a>,
    truncated: bool,
}

struct Command<'a> {
    shell: &'a str,
    /// The text and its hash, which `verify` does not compare either.
    text: [&'a str; 2],
    end: Option<CommandEnd<'a>>,
}

#[derive(Clone, Copy)]
struct TransferEnd<'a> {
    result: &'a TransferResult,
    size: u64,
    sha256: &'a str,
}

struct Transfer<'a> {
    direction: Direction,
    path: &'a str,
    force: bool,
    end: Option<TransferEnd<'a>>,
}

/// What a log says about one number.
enum Event<'a> {
    Command(Command<'a>),
    Transfer(Transfer<'a>),
    Info,
}

/// What both sides know about the session from its start.
struct Opening<'a> {
    side: &'a Side,
    session_id: &'a str,
    /// Of the host and of the helper.
    keys: [&'a str; 2],
    code: &'a str,
    relay: &'a str,
}

impl<'a> Opening<'a> {
    /// The first record, which has to be the only one of its kind.
    fn of(log: &'a Verified) -> Result<Self, CompareError> {
        let is_opening = |record: &Record| matches!(record, Record::SessionOpened { .. });
        let mut records = log.records.iter().map(|(_, record)| record);
        match records.next() {
            Some(Record::SessionOpened {
                side,
                session_id,
                host_key,
                device_key,
                verification_code,
                relay,
                ..
            }) if !records.any(is_opening) => Ok(Self {
                side,
                session_id,
                keys: [host_key, device_key],
                code: verification_code,
                relay,
            }),
            _ => Err(CompareError::NoOpening),
        }
    }
}

/// A log sorted by number. It borrows, so its memory is a small part of what
/// `verify` took.
struct Log<'a> {
    opening: Opening<'a>,
    events: BTreeMap<u64, Event<'a>>,
    /// The number of each record that has no place: a second start, a second end,
    /// an end without its start. An honest log has none, and one that is
    /// overlooked could be a command that nobody is told about.
    surplus: Vec<u64>,
    closed: bool,
    /// Whether there is anything after the end of the session. The writers close
    /// the file with that record.
    goes_on: bool,
}

impl<'a> Log<'a> {
    fn read(log: &'a Verified) -> Result<Self, CompareError> {
        let mut read = Self {
            opening: Opening::of(log)?,
            events: BTreeMap::new(),
            surplus: Vec::new(),
            closed: log.closed,
            goes_on: false,
        };
        let mut over = false;
        for (_, record) in &log.records {
            read.goes_on |= over;
            over |= matches!(record, Record::SessionClosed { .. });
            read.add(record);
        }
        Ok(read)
    }

    fn add(&mut self, record: &'a Record) {
        match record {
            Record::SessionOpened { .. } | Record::SessionClosed { .. } => {}
            Record::CommandStarted {
                seq,
                shell,
                text,
                text_sha256,
            } => self.start(
                *seq,
                Event::Command(Command {
                    shell,
                    text: [text, text_sha256],
                    end: None,
                }),
            ),
            Record::TransferStarted {
                seq,
                direction,
                path,
                force,
            } => self.start(
                *seq,
                Event::Transfer(Transfer {
                    direction: *direction,
                    path,
                    force: *force,
                    end: None,
                }),
            ),
            Record::InfoSent { seq } => self.start(*seq, Event::Info),
            Record::CommandFinished {
                seq,
                exit,
                stdout_sha256,
                stderr_sha256,
                stdout,
                stderr,
                truncated,
            } => match self.events.get_mut(seq) {
                Some(Event::Command(Command {
                    end: end @ None, ..
                })) => {
                    *end = Some(CommandEnd {
                        exit,
                        stdout: Stream {
                            sha256: stdout_sha256,
                            kept: stdout,
                        },
                        stderr: Stream {
                            sha256: stderr_sha256,
                            kept: stderr,
                        },
                        truncated: *truncated,
                    });
                }
                _ => self.surplus.push(*seq),
            },
            Record::TransferFinished {
                seq,
                result,
                size,
                sha256,
            } => match self.events.get_mut(seq) {
                Some(Event::Transfer(Transfer {
                    end: end @ None, ..
                })) => {
                    *end = Some(TransferEnd {
                        result,
                        size: *size,
                        sha256,
                    });
                }
                _ => self.surplus.push(*seq),
            },
        }
    }

    /// Never replaces what the number stands for already.
    fn start(&mut self, seq: u64, event: Event<'a>) {
        match self.events.entry(seq) {
            Entry::Vacant(place) => {
                place.insert(event);
            }
            Entry::Occupied(_) => self.surplus.push(seq),
        }
    }
}

impl Comparison {
    fn unless(&mut self, same: bool, difference: Difference) {
        if !same {
            self.differences.push(difference);
        }
    }

    fn both(&mut self, seq: u64, helper: &Event<'_>, host: &Event<'_>) {
        match (helper, host) {
            (Event::Command(helper), Event::Command(host)) => self.commands(seq, helper, host),
            (Event::Transfer(helper), Event::Transfer(host)) => self.transfers(seq, helper, host),
            (Event::Info, Event::Info) => {}
            _ => self.differences.push(Difference::Kind { seq }),
        }
    }

    fn only_helper(&mut self, seq: u64, event: &Event<'_>) {
        let begun = match event {
            // The program ended between the record and the request, or later: the
            // record does not say.
            Event::Command(Command { end: None, .. })
            | Event::Transfer(Transfer { end: None, .. }) => {
                self.notes.push(Note::CutShort { seq });
                return;
            }
            Event::Command(Command { end: Some(end), .. }) => end.shows_a_start(),
            Event::Transfer(Transfer {
                direction,
                end: Some(end),
                ..
            }) => end.shows_a_start(*direction),
            // The record is of the question; there is none of the answer.
            Event::Info => false,
        };
        if begun {
            let side = Side::Helper;
            self.differences.push(Difference::OnlyOn { side, seq });
        } else {
            self.notes.push(Note::RefusedBeforeText { seq });
        }
    }

    fn commands(&mut self, seq: u64, helper: &Command<'_>, host: &Command<'_>) {
        self.unless(helper.text == host.text, Difference::Text { seq });
        // Without a named one the host takes its own.
        let same = helper.shell == "default" || helper.shell == host.shell;
        self.unless(same, Difference::Shell { seq });
        let Some(helper) = helper.end else {
            self.notes.push(Note::CutShort { seq });
            return;
        };
        let lost = *helper.exit == Exit::Killed;
        let Some(host) = host.end else {
            if lost {
                self.notes.push(Note::CutShort { seq });
            } else {
                // The helper was told the exit, which an honest host has recorded
                // before.
                self.differences.push(Difference::Exit { seq });
            }
            return;
        };
        let timed_out = |exit: &Exit| matches!(exit, Exit::TimedOut | Exit::Code(124));
        if lost || (timed_out(helper.exit) && timed_out(host.exit)) {
            // The helper may lack the rest of the output, but the host records
            // every piece before it sends it, and both keep as much of the start.
            let streams = [
                (helper.stdout.begins(host.stdout), false),
                (helper.stderr.begins(host.stderr), true),
            ];
            if streams.iter().all(|(same, _)| *same) {
                self.notes.push(Note::CutShort { seq });
            }
            for (same, stderr) in streams {
                self.unless(same, Difference::Output { seq, stderr });
            }
            return;
        }
        // Also a helper's 125: the host refused the request, which it does only
        // before it has begun, and it has a record.
        if helper.exit != host.exit || *helper.exit == Exit::Code(125) {
            self.differences.push(Difference::Exit { seq });
            return;
        }
        for (same, stderr) in [
            (helper.stdout == host.stdout, false),
            (helper.stderr == host.stderr, true),
        ] {
            self.unless(same, Difference::Output { seq, stderr });
        }
    }

    fn transfers(&mut self, seq: u64, helper: &Transfer<'_>, host: &Transfer<'_>) {
        use TransferResult::{Done, Failed, Replaced};

        let direction = helper.direction;
        self.unless(helper.path == host.path, Difference::Path { seq });
        if direction != host.direction {
            // The ends mean different things then.
            self.differences.push(Difference::Direction { seq });
            return;
        }
        let to_host = direction == Direction::ToHost;
        // Of a file from the host it is not on the wire.
        let same = !to_host || helper.force == host.force;
        self.unless(same, Difference::Force { seq });

        let kind = Difference::Kind { seq };
        if !to_host && host.end.is_some_and(|end| *end.result == Replaced) {
            // The host replaces nothing when it sends a file.
            self.differences.push(kind);
            return;
        }
        let Some(helper) = helper.end else {
            self.notes.push(Note::CutShort { seq });
            return;
        };
        let host = host.end;
        match (helper.result, host.map(|end| end.result)) {
            // The helper has its result only after the host's success, which an
            // honest host has recorded before.
            (Done | Replaced, None | Some(Failed(_))) => self.differences.push(kind),
            (mine @ (Done | Replaced), Some(theirs)) => {
                // Only the helper knows what was on its own disk.
                self.unless(!to_host || mine == theirs, kind);
                let same = host.is_some_and(|host| helper.content() == host.content());
                self.unless(same, Difference::Content { seq });
            }
            (Failed(reason), None | Some(Failed(_))) => {
                // Such a reason is the host's, which has recorded it before.
                let same = host.is_some_and(|host| host.result == helper.result);
                if to_host && said_by_host(*reason) && !same {
                    self.differences.push(kind);
                } else {
                    self.notes.push(Note::CutShort { seq });
                }
            }
            (Failed(reason), Some(Done | Replaced)) => {
                let (can_be, note) = if to_host {
                    // The host is done only after the hash, which the helper sends
                    // last: after that it can only lose or give up the host.
                    let can_be = matches!(reason, Failure::Mismatch | Failure::Stalled);
                    (can_be, Note::EndUnseen { seq })
                } else {
                    // The host is not done if it broke one of these limits.
                    let can_be = !matches!(reason, Failure::TooLarge | Failure::Overrun);
                    (can_be, Note::NotKept { seq })
                };
                let fits = host.is_some_and(|host| {
                    // The helper may lack the end of what it was sent.
                    let less = !to_host && helper.size < host.size;
                    less || helper.content() == host.content()
                });
                if !can_be {
                    self.differences.push(kind);
                } else if !fits {
                    self.differences.push(Difference::Content { seq });
                } else {
                    self.notes.push(note);
                }
            }
        }
    }
}

impl CommandEnd<'_> {
    /// Whether the helper was not told an exit: it records an exit status of 125
    /// and a lost command as killed, and a refused request as 125.
    fn unlearned(&self) -> bool {
        matches!(self.exit, Exit::Killed | Exit::Code(125))
    }

    /// Whether this record of the helper can only be if the host had begun, and so
    /// recorded, the command: it gave an exit, or output that is no refusal.
    fn shows_a_start(&self) -> bool {
        !self.unlearned()
            || self.stdout.sha256 != sha256_of(b"")
            || !(self.stderr.sha256 == sha256_of(b"") || self.is_refusal())
    }

    /// Whether standard error is one line as the host refuses a request with,
    /// before it has recorded anything.
    fn is_refusal(&self) -> bool {
        let Ok(said) = BASE64.decode(self.stderr.kept.as_bytes()) else {
            return false;
        };
        let line = said
            .strip_prefix(b"reachshell: ")
            .and_then(|line| line.strip_suffix(b"\n"));
        !self.truncated
            && sha256_of(&said) == self.stderr.sha256
            && said.len() <= MAX_REFUSAL_LEN
            && line.is_some_and(|line| !line.contains(&b'\n'))
    }
}

/// The most of a file that a helper sends without an acknowledgement. The host
/// takes the request before it records it, so this much can be on its way to a
/// host that then has no record; the first acknowledgement follows the record.
const MAX_UNACKED: u64 = (MAX_UNACKED_BLOCKS * TRANSFER_BLOCK) as u64;

impl<'a> TransferEnd<'a> {
    fn content(self) -> (u64, &'a str) {
        (self.size, self.sha256)
    }

    /// Whether this record of the helper can only be if the host had begun, and so
    /// recorded, the transfer.
    fn shows_a_start(&self, direction: Direction) -> bool {
        let TransferResult::Failed(reason) = *self.result else {
            return true;
        };
        match direction {
            Direction::ToHost => self.size > MAX_UNACKED || said_by_host(reason),
            // Until something has come from the host, a helper can only find that
            // it was lost, that it stalled, or that the request was refused.
            Direction::FromHost => {
                self.size > 0
                    || !matches!(reason, Failure::Mismatch | Failure::Stalled | Failure::Io)
            }
        }
    }
}

/// Whether the reason of a transfer to the host that failed for the helper can
/// only be the host's. The others the helper also finds itself, when it reads its
/// file or waits.
fn said_by_host(reason: Failure) -> bool {
    match reason {
        Failure::Exists
        | Failure::NotAFile
        | Failure::IsADirectory
        | Failure::TooLarge
        | Failure::NoParent
        | Failure::NoSpace
        | Failure::Overrun => true,
        Failure::NotFound
        | Failure::Denied
        | Failure::Mismatch
        | Failure::Stalled
        | Failure::Io => false,
    }
}

fn sha256_of(bytes: &[u8]) -> String {
    HEXLOWER.encode(&Sha256::digest(bytes))
}
