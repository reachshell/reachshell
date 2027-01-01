//! One transfer of a session: a file to this computer or from it.
//!
//! The order is that of a command (see [`crate::exec`]): the record of the start,
//! the event of the start, the work, the record of the end, the event of the end,
//! and only then the result for the helper.
//!
//! # Who waits for whom
//!
//! The SSH handler never waits. What it gets from the helper it leaves in an
//! [`Intake`] (the content of a push) or a [`Permits`] (the acknowledgements of a
//! pull), which the transfer's task looks into. Both are bounded by the
//! accounting of [`Credit`], however SSH cuts the stream and whatever the helper
//! makes of the rules.
//!
//! The task waits for the helper and for the disk, each time for at most
//! [`TRANSFER_IDLE_LIMIT`]. The one wait without a limit is the last step of a
//! push, [`Incoming::commit`]: a file that has taken its name must not be
//! reported as failed. What takes long there, writing the content out, is done
//! before it and under the limit.
//!
//! The end of the session, a closed channel and a signal end a transfer between
//! two steps on the disk, so that the file beside the target is gone before the
//! end is recorded. The first look is right before the first step on the disk,
//! the last one right before the commit: only a commit that
//! has begun can still give the file its name after one of them.

use std::collections::VecDeque;
use std::future::ready;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use data_encoding::HEXLOWER;
use reach_audit::{Record, TransferResult};
use reach_proto::limits::{
    EXIT_REACHSHELL_ERROR, EXIT_TRANSFER_FAILED, TRANSFER_BLOCK, TRANSFER_HASH_LEN,
    TRANSFER_IDLE_LIMIT,
};
use reach_proto::transfer::{ACK, Direction, Failure, PullHeader, PushHeader, REPLACED_LINE};
use reach_transfer::{Credit, Incoming, Outgoing, resolve};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, OwnedSemaphorePermit};
use tokio::time::timeout;

use crate::events::HostEvent;
use crate::exec::{Commands, Fault, Moving, Open, Piece, Refusal, Wire, reason, send};
use crate::panics::blocking;
use crate::planted::PanicAt;
use crate::runner::working_directory;

/// The failure of a transfer whose helper, channel or session went away: the
/// content is not all there.
const CUT_SHORT: Failure = Failure::Mismatch;

/// How many bytes of content were written or sent, and their SHA-256.
pub(crate) type Moved = (u64, [u8; TRANSFER_HASH_LEN]);

/// What is next in the stream of a push.
#[derive(Debug, PartialEq, Eq)]
enum Arrival {
    /// The next bytes of the content.
    Content {
        bytes: Vec<u8>,
        /// Whether this is a whole block, or the shorter last one: only then is
        /// it acknowledged.
        block: bool,
    },
    /// The stream ended after all of the content and this hash.
    End([u8; TRANSFER_HASH_LEN]),
}

/// The stream of a push between the SSH handler and the transfer's task.
pub(crate) struct Intake {
    stream: Mutex<Stream>,
    changed: Notify,
}

struct Stream {
    credit: Credit,
    /// Bytes of content that have not arrived.
    left: u64,
    /// What has arrived and was not taken: whole blocks, and at the end one that
    /// is still growing.
    blocks: VecDeque<Vec<u8>>,
    hash: Vec<u8>,
    ended: bool,
    /// The first failure. Nothing is kept after it.
    failed: Option<Failure>,
}

impl Intake {
    pub(crate) fn new(size: u64) -> Self {
        Self {
            stream: Mutex::new(Stream {
                credit: Credit::new(size),
                left: size,
                blocks: VecDeque::new(),
                hash: Vec::new(),
                ended: false,
                failed: None,
            }),
            changed: Notify::new(),
        }
    }

    fn stream(&self) -> MutexGuard<'_, Stream> {
        // Nothing under this lock can leave the stream half changed.
        self.stream.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps what arrived, for as long as the stream is as it has to be. Never
    /// waits.
    pub(crate) fn data(&self, bytes: &[u8]) {
        let mut stream = self.stream();
        if stream.failed.is_some() || stream.ended {
            return;
        }
        if let Err(failure) = stream.keep(bytes) {
            stream.failed = Some(failure);
            stream.blocks = VecDeque::new();
        }
        drop(stream);
        self.changed.notify_one();
    }

    /// The helper ended the stream.
    pub(crate) fn end(&self) {
        self.stream().ended = true;
        self.changed.notify_one();
    }

    /// Waits for the next whole block or the end. Cancel safe.
    async fn next(&self) -> Result<Arrival, Failure> {
        loop {
            if let Some(next) = self.stream().take() {
                return next;
            }
            self.changed.notified().await;
        }
    }

    /// The block taken last is on the disk. To be called before the helper can
    /// learn it, or its next bytes could count as too many.
    fn written(&self) -> Result<(), Failure> {
        self.stream().credit.acknowledged(1)
    }
}

impl Stream {
    fn keep(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        let content = usize::try_from(self.left).map_or(bytes.len(), |left| left.min(bytes.len()));
        let (mut content, hash) = bytes.split_at(content);
        // Before anything of it is kept.
        self.credit.received(content.len() as u64)?;
        if hash.len() > TRANSFER_HASH_LEN.saturating_sub(self.hash.len()) {
            return Err(Failure::Mismatch);
        }
        self.left = self.left.saturating_sub(content.len() as u64);
        while !content.is_empty() {
            let growing = match self.blocks.pop_back() {
                Some(block) if block.len() < TRANSFER_BLOCK => block,
                full => {
                    self.blocks.extend(full);
                    Vec::with_capacity(TRANSFER_BLOCK)
                }
            };
            let mut block = growing;
            let room = TRANSFER_BLOCK.saturating_sub(block.len());
            let (fits, rest) = content.split_at(room.min(content.len()));
            block.extend_from_slice(fits);
            self.blocks.push_back(block);
            content = rest;
        }
        self.hash.extend_from_slice(hash);
        Ok(())
    }

    /// What is next, if it is complete. What was cut off by the end of the stream
    /// is handed out too, so that the record of the transfer covers it.
    fn take(&mut self) -> Option<Result<Arrival, Failure>> {
        if let Some(failure) = self.failed {
            return Some(Err(failure));
        }
        let whole = |block: &Vec<u8>| block.len() == TRANSFER_BLOCK;
        let block = self.left == 0 || self.blocks.front().is_some_and(whole);
        if (block || self.ended)
            && let Some(bytes) = self.blocks.pop_front()
        {
            return Some(Ok(Arrival::Content { bytes, block }));
        }
        // The hash is empty as long as content is missing.
        self.ended.then(|| {
            <[u8; TRANSFER_HASH_LEN]>::try_from(self.hash.as_slice())
                .map(Arrival::End)
                .map_err(|_| CUT_SHORT)
        })
    }
}

/// What the helper has allowed to be sent of a pull, between the SSH handler and
/// the transfer's task.
pub(crate) struct Permits {
    /// The accounting, or how the helper broke it.
    credit: Mutex<Result<Credit, Failure>>,
    changed: Notify,
}

impl Permits {
    /// Before the size is known nothing may be sent or acknowledged.
    pub(crate) fn new() -> Self {
        Self {
            credit: Mutex::new(Ok(Credit::new(0))),
            changed: Notify::new(),
        }
    }

    /// Changes the accounting unless it has failed.
    fn update(
        &self,
        change: impl FnOnce(&mut Credit) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        // Nothing under this lock can leave the accounting half changed.
        let mut held = self.credit.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = match &mut *held {
            Ok(credit) => change(credit),
            Err(failure) => Err(*failure),
        };
        if let Err(failure) = changed {
            *held = Err(failure);
        }
        changed
    }

    /// Takes what the helper sent: acknowledgements and nothing else. Never waits.
    pub(crate) fn data(&self, bytes: &[u8]) {
        // Kept for the task, which finds it at its next step.
        let _ = self.update(|credit| {
            if bytes.iter().any(|&byte| byte != ACK) {
                return Err(Failure::Mismatch);
            }
            credit.acknowledged(bytes.len())
        });
        self.changed.notify_one();
    }

    /// Whether the helper has kept to the rules so far. Does not wait for
    /// acknowledgements that are still to come: the helper may send the last ones
    /// after it has everything.
    fn kept(&self) -> Result<(), Failure> {
        self.update(|_| Ok(()))
    }

    fn opened(&self, size: u64) -> Result<(), Failure> {
        self.update(|credit| {
            *credit = Credit::new(size);
            Ok(())
        })
    }

    /// Waits until something may be sent, and says how much: at most a block.
    /// That is not yet counted as sent, see [`leaves`](Self::leaves). Cancel
    /// safe.
    async fn next(&self) -> Result<usize, Failure> {
        loop {
            let mut most = 0;
            self.update(|credit| {
                let allowed = usize::try_from(credit.may_send()).unwrap_or(TRANSFER_BLOCK);
                most = allowed.min(TRANSFER_BLOCK);
                Ok(())
            })?;
            if most > 0 {
                return Ok(most);
            }
            self.changed.notified().await;
        }
    }

    /// Counts what [`next`](Self::next) allowed as sent. To be called once the
    /// bytes are read and before they are handed to the connection: from then
    /// on the helper can have them, and an acknowledgement that came sooner was
    /// for nothing. Counting only after the hand-over would refuse an honest
    /// acknowledgement that is quicker than this task.
    fn leaves(&self, bytes: usize) -> Result<(), Failure> {
        self.update(|credit| {
            credit.sent(bytes as u64);
            Ok(())
        })
    }
}

/// What a test has put before every step on the disk.
#[cfg(test)]
type SlowDisk = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// Of one test only: a test and the host in it share a thread, and other
    /// tests have others.
    static SLOW_DISK: std::cell::RefCell<Option<SlowDisk>> = const { std::cell::RefCell::new(None) };
}

/// A slow disk for a test: `wait` is called at the start of every step on the
/// disk of the hosts that run on this thread, on the thread of that step, until
/// `None` is given.
#[cfg(test)]
pub(crate) fn before_every_step_on_the_disk(wait: Option<SlowDisk>) {
    SLOW_DISK.set(wait);
}

/// Runs one step on the disk. One that takes longer than the limit is given up:
/// it ends on its own when the disk is back, and what it holds is dropped then,
/// which removes the file beside a target.
pub(crate) async fn on_disk<T: Send + 'static>(
    step: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, Failure> {
    #[cfg(test)]
    let step = {
        let slow = SLOW_DISK.with_borrow(Clone::clone);
        move || {
            if let Some(wait) = slow {
                wait();
            }
            step()
        }
    };
    match timeout(TRANSFER_IDLE_LIMIT, blocking(step)).await {
        Ok(ended) => ended.unwrap_or(Err(Failure::Io)),
        Err(_) => Err(Failure::Stalled),
    }
}

/// Waits for the helper's part of a step: for as long as the session lasts, the
/// helper keeps the channel, and no longer than the limit.
async fn moving<T>(wire: &mut Wire, step: impl Future<Output = T>) -> Result<T, Failure> {
    tokio::select! {
        biased;
        _ = wire.ending.wait_for(|&ending| ending) => Err(CUT_SHORT),
        // Signalled, or closed, which drops the sender.
        _ = wire.cancelled.wait_for(|&signalled| signalled) => Err(CUT_SHORT),
        moved = timeout(TRANSFER_IDLE_LIMIT, step) => moved.map_err(|_| Failure::Stalled),
    }
}

/// A file to be sent or received, with the helper's end of its stream.
pub(crate) enum Transfer {
    Push(PushHeader, Arc<Intake>),
    Pull(PullHeader, Arc<Permits>),
}

/// The path that the helper's `named` means: a relative one starts where commands do.
fn place_of(named: &str) -> Result<PathBuf, Failure> {
    let base = working_directory().map_err(|_| Failure::Io)?;
    Ok(resolve(&base, named))
}

impl Transfer {
    fn seq(&self) -> u64 {
        match self {
            Self::Push(header, _) => header.seq,
            Self::Pull(header, _) => header.seq,
        }
    }

    fn started(&self) -> (Record, HostEvent) {
        let (seq, direction, path, size, force) = match self {
            Self::Push(header, _) => (
                header.seq,
                Direction::ToHost,
                &header.path,
                Some(header.size),
                header.force,
            ),
            Self::Pull(header, _) => (header.seq, Direction::FromHost, &header.path, None, false),
        };
        let record = Record::TransferStarted {
            seq,
            direction,
            path: path.clone(),
            force,
        };
        let event = HostEvent::TransferStarted {
            seq,
            direction,
            path: path.clone(),
            size,
            force,
        };
        (record, event)
    }
}

/// Why a transfer failed, as the helper reads it on standard error.
pub(crate) fn failed(failure: Failure) -> Piece {
    (true, Bytes::from(format!("{}\n", failure.line())))
}

impl Commands {
    /// Runs one transfer to its end. Dropping the future removes the file beside
    /// a target.
    pub(crate) async fn transfer(
        &self,
        transfer: Transfer,
        open: &mut Open,
        mut wire: Wire,
        permit: Arc<OwnedSemaphorePermit>,
    ) {
        let seq = transfer.seq();
        let (record, event) = transfer.started();
        if self.log.append(record).await.is_err() {
            tracing::error!(seq, "no transfer: the audit log cannot be written");
            self.fault(Fault::Audit);
            let rest = vec![reason(Refusal::AuditFailed)];
            return self
                .end(wire, rest, EXIT_REACHSHELL_ERROR.into(), true, permit)
                .await;
        }
        let Moving { moved, .. } = open.transfer.insert(Moving {
            seq,
            moved: (0, Sha256::digest(b"").into()),
        });
        open.shown = self.tell(event).await;
        let shown = open.shown;
        let ended = if !shown {
            // No live view, so nothing is read or written.
            self.fault(Fault::FrontEnd);
            Err(Failure::Io)
        } else {
            tracing::info!(seq, "transfer");
            match transfer {
                Transfer::Push(header, intake) => {
                    self.receive(header, &intake, &mut wire, moved).await
                }
                Transfer::Pull(header, permits) => self
                    .send_file(header, &permits, &mut wire, moved)
                    .await
                    .map(|()| TransferResult::Done),
            }
        };
        let (result, rest, status) = match ended {
            Ok(TransferResult::Replaced) => {
                let line = Bytes::from(format!("{REPLACED_LINE}\n"));
                (TransferResult::Replaced, vec![(false, line)], 0)
            }
            Ok(result) => (result, Vec::new(), 0),
            Err(failure) => {
                tracing::info!(seq, ?failure, "transfer failed");
                let (line, status) = if shown {
                    (failed(failure), EXIT_TRANSFER_FAILED)
                } else {
                    // Not begun, which is no reason a transfer fails for.
                    (reason(Refusal::NoLiveView), EXIT_REACHSHELL_ERROR)
                };
                let result = TransferResult::Failed(failure);
                (result, vec![line], status.into())
            }
        };

        let told = self.transfer_finished(open, result).await;
        self.end(wire, rest, status, !told, permit).await;
    }

    /// The end of the transfer that is open, if one is, as for a command.
    pub(crate) async fn transfer_finished(&self, open: &mut Open, result: TransferResult) -> bool {
        let Some(Moving { seq, moved }) = open.transfer.take() else {
            return true;
        };
        let (size, sha256) = (moved.0, HEXLOWER.encode(&moved.1));
        let record = Record::TransferFinished {
            seq,
            result: result.clone(),
            size,
            sha256: sha256.clone(),
        };
        let event = HostEvent::TransferFinished {
            seq,
            result,
            size,
            sha256,
        };
        self.finished(record, event, open.shown).await
    }

    /// Hands something of a running transfer to the connection: all of it, or on
    /// a failure nothing. It is one message in a queue, and giving up the wait
    /// for a place in the queue takes the message back. The record of a pull
    /// relies on that, see [`send_file`](Self::send_file).
    async fn hand_on(&self, wire: &mut Wire, bytes: Bytes) -> Result<(), Failure> {
        let (handle, channel) = (wire.handle.clone(), wire.channel);
        let progress = wire.progress.clone();
        let piece: Piece = (false, bytes);
        let sent = progress.awaiting(send(&handle, channel, piece));
        match moving(wire, sent).await? {
            Some(true) => Ok(()),
            Some(false) => {
                wire.gone = true;
                Err(CUT_SHORT)
            }
            None => {
                tracing::warn!("the helper takes nothing of a transfer, the session ends");
                wire.gone = true;
                self.fault(Fault::HelperStalled);
                Err(Failure::Stalled)
            }
        }
    }

    /// A push: the file arrives beside its target and takes its name when whole.
    async fn receive(
        &self,
        header: PushHeader,
        intake: &Intake,
        wire: &mut Wire,
        moved: &mut Moved,
    ) -> Result<TransferResult, Failure> {
        let PushHeader {
            path, size, force, ..
        } = header;
        // The record and the event of the start may have taken a while.
        moving(wire, ready(())).await?;
        let mut incoming = on_disk(move || Incoming::create(&place_of(&path)?, force)).await?;
        let arrived = loop {
            // In here nothing fails with the file in hand.
            let (bytes, block) = match moving(wire, intake.next()).await {
                Ok(Ok(Arrival::Content { bytes, block })) => (bytes, block),
                Ok(Ok(Arrival::End(sha256))) => break Ok(sha256),
                Ok(Err(failure)) | Err(failure) => break Err(failure),
            };
            let planted = self.planted.clone();
            (incoming, *moved) = on_disk(move || {
                planted.here(PanicAt::Disk);
                incoming.write(&bytes)?;
                let written = incoming.written();
                Ok((incoming, written))
            })
            .await?;
            self.planted.here(PanicAt::Work);
            if block {
                let told = match intake.written() {
                    Ok(()) => self.hand_on(wire, Bytes::from_static(&[ACK])).await,
                    failed => failed,
                };
                if let Err(failure) = told {
                    break Err(failure);
                }
            }
        };
        let whole = match arrived {
            Ok(sha256) => {
                incoming = on_disk(move || {
                    incoming.sync()?;
                    Ok(incoming)
                })
                .await?;
                // That may have taken a while.
                moving(wire, ready(sha256)).await
            }
            failed => failed,
        };
        let sha256 = match whole {
            Ok(sha256) => sha256,
            Err(failure) => {
                // Gone before the failure is recorded.
                let _ = on_disk(move || {
                    drop(incoming);
                    Ok(())
                })
                .await;
                return Err(failure);
            }
        };
        // Without a limit: given up, it could still give the file its name.
        let replaced = blocking(move || incoming.commit(size, &sha256))
            .await
            .unwrap_or(Err(Failure::Io))?;
        Ok(if replaced {
            TransferResult::Replaced
        } else {
            TransferResult::Done
        })
    }

    /// A pull: size, content and hash.
    ///
    /// `moved` has every block the connection took, and no other: never less
    /// than what left this computer. It can be more if the connection ends,
    /// since what it took may then not have gone out, or not have arrived.
    async fn send_file(
        &self,
        header: PullHeader,
        permits: &Permits,
        wire: &mut Wire,
        moved: &mut Moved,
    ) -> Result<(), Failure> {
        let path = header.path;
        // As in `receive`.
        moving(wire, ready(())).await?;
        let mut outgoing = on_disk(move || Outgoing::open(&place_of(&path)?)).await?;
        let size = outgoing.size();
        permits.opened(size)?;
        self.hand_on(wire, Bytes::copy_from_slice(&size.to_be_bytes()))
            .await?;
        while moved.0 < size {
            let most = moving(wire, permits.next()).await??;
            let (rest, bytes, read) = on_disk(move || {
                let mut bytes = vec![0; most];
                let mut filled = 0;
                while let Some(room) = bytes.get_mut(filled..).filter(|room| !room.is_empty()) {
                    match outgoing.read(room)? {
                        // No more is ever allowed than the file has.
                        0 => return Err(Failure::Mismatch),
                        read => filled = filled.saturating_add(read),
                    }
                }
                let read = outgoing.so_far();
                Ok((outgoing, bytes, read))
            })
            .await?;
            outgoing = rest;
            permits.leaves(bytes.len())?;
            self.hand_on(wire, bytes.into()).await?;
            *moved = read;
            self.planted.here(PanicAt::Work);
        }
        // The last block needed no further permission, so nothing has looked
        // since at what the helper said.
        permits.kept()?;
        self.hand_on(wire, Bytes::copy_from_slice(&outgoing.finish()))
            .await
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::limits::MAX_UNACKED_BLOCKS;

    use super::*;

    const MOST: usize = MAX_UNACKED_BLOCKS * TRANSFER_BLOCK;

    fn content(size: usize) -> Vec<u8> {
        (0..size).map(|at| (at % 251) as u8).collect()
    }

    /// Bytes the host has set aside for a stream.
    fn held(intake: &Intake) -> usize {
        let stream = intake.stream();
        let blocks: usize = stream.blocks.iter().map(Vec::capacity).sum();
        blocks + stream.hash.capacity()
    }

    /// Everything that can be taken now.
    fn taken(intake: &Intake) -> Vec<Result<Arrival, Failure>> {
        let mut taken = Vec::new();
        loop {
            let next = intake.stream().take();
            let last = !matches!(next, Some(Ok(Arrival::Content { .. })));
            taken.extend(next);
            if last {
                return taken;
            }
        }
    }

    #[test]
    fn a_stream_is_read_the_same_however_it_is_cut() {
        let sent = content(2 * TRANSFER_BLOCK + 7);
        let hash = [9; TRANSFER_HASH_LEN];
        let stream = [sent.as_slice(), &hash].concat();
        for cut in [
            1,
            31,
            4096,
            TRANSFER_BLOCK,
            TRANSFER_BLOCK + 1,
            stream.len(),
        ] {
            let intake = Intake::new(sent.len() as u64);
            for piece in stream.chunks(cut) {
                intake.data(piece);
            }
            intake.end();
            let mut expected: Vec<_> = sent
                .chunks(TRANSFER_BLOCK)
                .map(|block| {
                    Ok(Arrival::Content {
                        bytes: block.to_vec(),
                        block: true,
                    })
                })
                .collect();
            expected.push(Ok(Arrival::End(hash)));
            assert!(taken(&intake) == expected, "{cut}");
        }
    }

    #[test]
    fn no_more_than_the_blocks_on_the_way_are_kept() {
        for cut in [1, 1000, 32 * 1024] {
            let intake = Intake::new(100 * TRANSFER_BLOCK as u64);
            for piece in content(MOST).chunks(cut) {
                intake.data(piece);
            }
            assert_eq!(held(&intake), MOST, "{cut}");
            assert_eq!(intake.stream().failed, None);
            intake.data(&[0]);
            assert_eq!(taken(&intake), [Err(Failure::Overrun)]);
            for piece in content(MOST).chunks(cut) {
                intake.data(piece);
            }
            assert_eq!(held(&intake), 0, "nothing is kept after a failure");
        }

        // Also when a block that was on its way to the disk makes room.
        let intake = Intake::new(100 * TRANSFER_BLOCK as u64);
        intake.data(&content(MOST));
        assert!(intake.stream().take().is_some());
        intake.data(&[0]);
        intake.written().unwrap();
        intake.data(&[0]);
        assert_eq!(held(&intake), 0);
    }

    #[test]
    fn a_block_makes_room_only_once_it_is_written() {
        let intake = Intake::new(100 * TRANSFER_BLOCK as u64);
        intake.data(&content(MOST));
        // Taken, but not on the disk yet.
        assert!(matches!(
            intake.stream().take(),
            Some(Ok(Arrival::Content { block: true, .. }))
        ));
        intake.written().unwrap();
        intake.data(&content(TRANSFER_BLOCK));
        assert_eq!(intake.stream().failed, None);
        assert!(intake.stream().take().is_some());
        intake.data(&[0]);
        assert_eq!(intake.stream().failed, Some(Failure::Overrun));
    }

    #[test]
    fn a_stream_that_is_not_whole_is_a_mismatch() {
        let rest = |bytes: usize| {
            let intake = Intake::new(3);
            intake.data(&content(bytes));
            intake.end();
            taken(&intake).pop()
        };
        for bytes in [
            0,
            2,
            3,
            3 + TRANSFER_HASH_LEN - 1,
            3 + TRANSFER_HASH_LEN + 1,
        ] {
            assert_eq!(rest(bytes), Some(Err(Failure::Mismatch)), "{bytes}");
        }
        assert!(matches!(
            rest(3 + TRANSFER_HASH_LEN),
            Some(Ok(Arrival::End(_)))
        ));
    }

    #[test]
    fn nothing_that_comes_after_the_end_counts() {
        let intake = Intake::new(0);
        intake.data(&[7; TRANSFER_HASH_LEN]);
        intake.end();
        intake.data(b"more");
        assert_eq!(taken(&intake), [Ok(Arrival::End([7; TRANSFER_HASH_LEN]))]);
    }

    /// Permission to send a block is not the block: while it is read from the
    /// disk, nothing of it has left.
    #[tokio::test]
    async fn a_block_that_is_only_permitted_cannot_be_acknowledged() {
        let permits = Permits::new();
        permits.opened(2 * TRANSFER_BLOCK as u64).unwrap();
        assert_eq!(permits.next().await, Ok(TRANSFER_BLOCK));
        permits.data(&[ACK]);
        assert_eq!(permits.kept(), Err(Failure::Mismatch));
    }

    #[tokio::test]
    async fn nothing_may_be_acknowledged_before_it_was_sent() {
        let permits = Permits::new();
        permits.data(&[ACK]);
        assert_eq!(permits.opened(5), Err(Failure::Mismatch));

        let permits = Permits::new();
        permits.opened(TRANSFER_BLOCK as u64 + 1).unwrap();
        assert_eq!(permits.next().await, Ok(TRANSFER_BLOCK));
        permits.leaves(TRANSFER_BLOCK).unwrap();
        assert_eq!(permits.next().await, Ok(1));
        permits.leaves(1).unwrap();
        permits.data(&[ACK, ACK]);
        permits.data(&[]);
        permits.data(&[ACK]);
        assert_eq!(permits.next().await, Err(Failure::Mismatch));
    }
}
