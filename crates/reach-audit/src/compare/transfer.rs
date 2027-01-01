//! The two ends of one transfer: which of them an honest run can leave.

use reach_proto::limits::{MAX_UNACKED_BLOCKS, TRANSFER_BLOCK};
use reach_proto::transfer::{Direction, Failure};

use super::{Difference, Note};
use crate::TransferResult;

#[derive(Clone, Copy)]
pub(super) struct TransferEnd<'a> {
    pub(super) result: &'a TransferResult,
    pub(super) size: u64,
    pub(super) sha256: &'a str,
}

/// Holds the two ends of one transfer against each other: whether an honest run
/// can leave both, and with these sizes and hashes.
///
/// The rules follow the steps of a transfer, and are in the overview, "Comparing
/// the two logs". The sender opens its file, then reads and sends block by block,
/// then sends the hash. A host counts a block as it hands it to the connection,
/// whole or not at all; a helper counts one once all of it is handed over, which
/// it does in pieces. The receiver creates
/// its file, writes and counts block by block, and gives the file its name after
/// the hash. The host records its end before it states it, and the helper gives a
/// file from the host its name only after the host's success.
pub(super) fn judge(
    direction: Direction,
    seq: u64,
    helper: Option<TransferEnd<'_>>,
    host: Option<TransferEnd<'_>>,
) -> Result<Option<Note>, Difference> {
    use TransferResult::{Done, Failed, Replaced};

    let to_host = direction == Direction::ToHost;
    let kind = Err(Difference::Kind { seq });
    let content = Err(Difference::Content { seq });
    let cut_short = Ok(Some(Note::CutShort { seq }));

    // What an honest host never writes, whatever the helper has.
    let step = match host.map(|end| (end.result, end.size)) {
        // It replaces nothing when it sends a file.
        Some((Replaced, _)) if !to_host => return kind,
        Some((Failed(reason), size)) => match host_finds(direction, *reason) {
            Step::Never => return kind,
            Step::First if size != 0 => return kind,
            step => step,
        },
        _ => Step::Any,
    };
    let Some(helper) = helper else {
        return cut_short;
    };
    let (mine, source) = match helper.result {
        Failed(reason) => (*reason, source(direction, *reason)),
        // The helper has its result only after the host's success, which an honest
        // host has recorded before.
        Done | Replaced => {
            return match host.map(|end| (end, end.result)) {
                None | Some((_, Failed(_))) => kind,
                // Of a file from the host only the helper knows what was there.
                Some((_, theirs)) if to_host && theirs != helper.result => kind,
                Some((host, _)) if helper.content() != host.content() => content,
                Some(_) => Ok(None),
            };
        }
    };
    let Some(host) = host else {
        return match source {
            Source::Helper | Source::HelperSending => cut_short,
            // The helper was told the end, which an honest host has recorded before.
            Source::Nobody | Source::Host | Source::HelperNaming | Source::HostOrNaming => kind,
        };
    };
    let (sender, receiver) = if to_host {
        (helper, host)
    } else {
        (host, helper)
    };
    let Failed(theirs) = *host.result else {
        return match source {
            Source::Nobody | Source::Host | Source::HelperSending => kind,
            // Named only once the whole content is there; before that it was the
            // host who refused.
            Source::HelperNaming | Source::HostOrNaming if helper.size < host.size => kind,
            // The host is done only after the hash, which the helper sends last.
            _ if to_host && helper.content() != host.content() => content,
            _ if to_host => Ok(Some(Note::EndUnseen { seq })),
            _ if !receiver.follows(sender, 0) => content,
            _ => Ok(Some(Note::NotKept { seq })),
        };
    };

    // Both failed. A reason that only the host finds is the host's.
    let told = mine == theirs;
    match source {
        Source::Nobody | Source::HelperNaming => return kind,
        Source::Host | Source::HostOrNaming if !told => return kind,
        _ => {}
    }
    // The file beside the target is created before any content, and named after
    // the hash, which the helper sends once it has counted everything.
    if step == Step::FirstOrLast && host.size != 0 && host.size != helper.size {
        return kind;
    }
    // A side that was interrupted or gave up can be anywhere. One that failed at
    // its own file had, as the sender, counted all it sent, and as the receiver
    // failed at a block that had been sent.
    let lost = |reason| matches!(reason, Failure::Mismatch | Failure::Stalled);
    // So with as much written as sent, the receiver had no block to fail at and
    // the sender none to read: two reasons of their own files cannot meet. Only a
    // host can still fail to create its file while the helper reads the first block.
    let creating = to_host && host.size == 0;
    if helper.size == host.size && !told && !lost(mine) && !lost(theirs) && !creating {
        return kind;
    }
    // And only a helper that was interrupted while it sent has sent a block that
    // it did not count, which only a host that was interrupted after it has
    // counted. A host counts every block it sends: one that the helper has and the
    // host's log has not was left out.
    let uncounted = if to_host && lost(mine) && lost(theirs) {
        BLOCK
    } else {
        0
    };
    if !receiver.follows(sender, uncounted) {
        return content;
    }
    let nothing_moved = helper.size == 0 && host.size == 0;
    if told && refusal(mine, nothing_moved) {
        return Ok(None);
    }
    cut_short
}

/// Whether a side says no with this reason, rather than being interrupted or
/// running into trouble. A transfer that both logs have as failed with the same
/// one leaves nothing open: that is how it ended.
///
/// Reading or writing an open file can fail with `denied` too. Only while
/// neither log has any content is it what the system said when the file was to
/// be opened or created.
fn refusal(reason: Failure, nothing_moved: bool) -> bool {
    match reason {
        Failure::Exists
        | Failure::NotFound
        | Failure::NotAFile
        | Failure::IsADirectory
        | Failure::TooLarge
        | Failure::NoParent => true,
        Failure::Denied => nothing_moved,
        Failure::NoSpace
        | Failure::Mismatch
        | Failure::Overrun
        | Failure::Stalled
        | Failure::Io => false,
    }
}

/// Where the reason of a failed transfer in the helper's log can come from. A
/// reason that the host stated is in its log too, and was there first.
#[derive(Clone, Copy)]
enum Source {
    /// Neither side finds it if both keep to the rules.
    Nobody,
    /// Only the host.
    Host,
    /// The helper at any time, or the host.
    Helper,
    /// The helper while it reads the file it sends, or the host. Not once all of it
    /// was sent.
    HelperSending,
    /// The helper when it gives the file its name, which it does only after the
    /// host's success.
    HelperNaming,
    /// Either [`Host`](Self::Host) or [`HelperNaming`](Self::HelperNaming).
    HostOrNaming,
}

/// Has no arm for "any other", so that a new [`Failure`] has to be decided here.
fn source(direction: Direction, reason: Failure) -> Source {
    match (direction, reason) {
        (Direction::ToHost, reason) => match reason {
            // Lost or given up, also after all was sent.
            Failure::Mismatch | Failure::Stalled => Source::Helper,
            // All that reading an open file gives.
            Failure::Denied | Failure::Io => Source::HelperSending,
            // The helper opens its file before the transfer has a number, so
            // `not_found` is of the host's target, like the others.
            Failure::NotFound
            | Failure::Exists
            | Failure::NotAFile
            | Failure::IsADirectory
            | Failure::NoParent
            | Failure::NoSpace => Source::Host,
            // A larger file is refused before it has a number.
            Failure::TooLarge | Failure::Overrun => Source::Nobody,
        },
        (Direction::FromHost, reason) => match reason {
            Failure::Mismatch
            | Failure::Stalled
            | Failure::Denied
            | Failure::NoSpace
            | Failure::Io => Source::Helper,
            Failure::Exists | Failure::IsADirectory => Source::HelperNaming,
            Failure::NotFound | Failure::NotAFile => Source::HostOrNaming,
            Failure::TooLarge => Source::Host,
            // The helper looks for the directory before the transfer has a number.
            Failure::NoParent | Failure::Overrun => Source::Nobody,
        },
    }
}

/// At which step of a transfer an honest host can find a reason.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    /// At none.
    Never,
    /// Only before any content has moved.
    First,
    /// Before any content, or after all of it and the hash.
    FirstOrLast,
    /// At any.
    Any,
}

/// Without "any other", like [`source`].
fn host_finds(direction: Direction, reason: Failure) -> Step {
    match (direction, reason) {
        // Its own disk, the helper or the session, at any time.
        (_, Failure::Denied | Failure::Mismatch | Failure::Stalled | Failure::Io) => Step::Any,
        // An honest helper keeps to what was acknowledged.
        (_, Failure::Overrun) => Step::Never,

        // Writing has no room; so can creating the file and naming it.
        (Direction::ToHost, Failure::NoSpace) => Step::Any,
        // The directory is looked for once, when the file beside the target is
        // created.
        (Direction::ToHost, Failure::NoParent) => Step::First,
        // What is at the target is looked at then, and when the file gets its
        // name. Writing in between fails for no name.
        (
            Direction::ToHost,
            Failure::Exists | Failure::NotFound | Failure::NotAFile | Failure::IsADirectory,
        ) => Step::FirstOrLast,
        // A `push` that states more is refused before it is recorded.
        (Direction::ToHost, Failure::TooLarge) => Step::Never,

        // A file to be sent is looked at when it is opened. Reading it fails for
        // no name.
        (Direction::FromHost, Failure::NotFound | Failure::NotAFile | Failure::TooLarge) => {
            Step::First
        }
        // These are about where a file goes.
        (
            Direction::FromHost,
            Failure::Exists | Failure::IsADirectory | Failure::NoParent | Failure::NoSpace,
        ) => Step::Never,
    }
}

/// Whether the helper can fail with this reason before the host has begun.
fn before_the_host(direction: Direction, reason: Failure) -> bool {
    match source(direction, reason) {
        Source::HelperSending => true,
        // Nothing has come that could be written.
        Source::Helper => matches!(reason, Failure::Mismatch | Failure::Stalled | Failure::Io),
        Source::Nobody | Source::Host | Source::HelperNaming | Source::HostOrNaming => false,
    }
}

/// The most of a file that a helper sends without an acknowledgement. The host
/// takes the request before it records it, so this much can be on its way to a
/// host that then has no record; the first acknowledgement follows the record.
const MAX_UNACKED: u64 = (MAX_UNACKED_BLOCKS * TRANSFER_BLOCK) as u64;

/// A block, in the type of a file's size.
const BLOCK: u64 = TRANSFER_BLOCK as u64;

impl<'a> TransferEnd<'a> {
    fn content(self) -> (u64, &'a str) {
        (self.size, self.sha256)
    }

    /// Whether this record of the helper can only be if the host had begun, and so
    /// recorded, the transfer.
    pub(super) fn shows_a_start(&self, direction: Direction) -> bool {
        let TransferResult::Failed(reason) = *self.result else {
            return true;
        };
        let most = match direction {
            Direction::ToHost => MAX_UNACKED,
            Direction::FromHost => 0,
        };
        self.size > most || !before_the_host(direction, reason)
    }

    /// Whether this can be what the receiver wrote of what `sender` counted. The
    /// sender may be ahead by what it sends without an acknowledgement, which
    /// follows the write; the receiver by `uncounted` bytes. The same size is the
    /// same content.
    fn follows(self, sender: Self, uncounted: u64) -> bool {
        if self.size == sender.size {
            return self.sha256 == sender.sha256;
        }
        self.size <= sender.size.saturating_add(uncounted)
            && sender.size <= self.size.saturating_add(MAX_UNACKED)
    }
}
