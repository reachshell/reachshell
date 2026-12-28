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
/// can leave both, and with these sizes and hashes. The table is in the overview,
/// "Comparing the two logs".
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
    match host.map(|end| (end.result, end.size)) {
        // It replaces nothing when it sends a file.
        Some((Replaced, _)) if !to_host => return kind,
        Some((Failed(reason), size)) if !host_can_fail(direction, *reason, size) => return kind,
        _ => {}
    }
    let Some(helper) = helper else {
        return cut_short;
    };
    let source = match helper.result {
        Failed(reason) => source(direction, *reason),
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
    // A host that was interrupted can have sent a block that it did not count. One
    // that failed at its own file had counted all it sent.
    let interrupted = matches!(host.result, Failed(Failure::Mismatch | Failure::Stalled));
    let uncounted = if to_host || interrupted { BLOCK } else { 0 };
    // Without any content only the host's disk can have failed.
    let nothing_sent = !to_host && !interrupted && host.size == 0;
    let on_disk = matches!(
        helper.result,
        Failed(Failure::Denied | Failure::NoSpace | Failure::Io)
    );
    match (host.result, source) {
        (_, Source::Nobody) | (Failed(_), Source::HelperNaming) => kind,
        (Failed(_), Source::Host | Source::HostOrNaming) if helper.result != host.result => kind,
        (Failed(_), _) if nothing_sent && on_disk && helper.result != host.result => kind,
        (Failed(_), _) if !receiver.follows(sender, uncounted) => content,
        (Failed(_), _) => cut_short,

        (Done | Replaced, Source::Host | Source::HelperSending) => kind,
        // Named only once the whole content is there; before that it was the host
        // who refused.
        (Done | Replaced, Source::HelperNaming | Source::HostOrNaming)
            if helper.size < host.size =>
        {
            kind
        }
        // The host is done only after the hash, which the helper sends last.
        (Done | Replaced, _) if to_host && helper.content() != host.content() => content,
        (Done | Replaced, _) if to_host => Ok(Some(Note::EndUnseen { seq })),
        (Done | Replaced, _) if !receiver.follows(sender, 0) => content,
        (Done | Replaced, _) => Ok(Some(Note::NotKept { seq })),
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
            Failure::NotFound | Failure::Denied | Failure::Io => Source::HelperSending,
            Failure::Exists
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

/// Whether an honest host can have failed for this reason after `size` bytes.
/// Without "any other", like [`source`].
fn host_can_fail(direction: Direction, reason: Failure, size: u64) -> bool {
    let to_host = direction == Direction::ToHost;
    match reason {
        Failure::Denied | Failure::Mismatch | Failure::Stalled | Failure::Io => true,
        // A file to be sent is looked at only before any of it is.
        Failure::NotFound | Failure::NotAFile => to_host || size == 0,
        // As is the directory that a file is to go to.
        Failure::NoParent => to_host && size == 0,
        Failure::Exists | Failure::IsADirectory | Failure::NoSpace => to_host,
        // Of the file to be sent. A `push` that states more is refused before it is
        // recorded.
        Failure::TooLarge => !to_host && size == 0,
        Failure::Overrun => false,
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

    /// Whether this can be what arrived of what `sender` counted. The sender may be
    /// ahead by what it sends without an acknowledgement, which follows the write;
    /// the receiver by `uncounted` bytes. The same size is the same content.
    fn follows(self, sender: Self, uncounted: u64) -> bool {
        if self.size == sender.size {
            return self.sha256 == sender.sha256;
        }
        self.size <= sender.size.saturating_add(uncounted)
            && sender.size <= self.size.saturating_add(MAX_UNACKED)
    }
}
