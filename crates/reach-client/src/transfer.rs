//! One file to the host or from it, and the question what the host is.
//!
//! The host may be hostile, so all it sends is checked and bounded here: sizes,
//! content, acknowledgements, reasons and the line about itself. Nothing it
//! sends names a file, and no text of its own is passed on for a failure, only
//! one of the closed set [`Failure`].
//!
//! # Reading never stops
//!
//! While a transfer waits for the disk or for a place to send, it goes on taking
//! what the host sends. So a host that does not wait for acknowledgements is
//! noticed, and what is kept of it is bounded by [`Credit`]; and the task of the
//! connection, which waits for the reader of a full channel, is never held up.
//!
//! # No waiting without end
//!
//! Each wait for the host and each step on the disk has [`TRANSFER_IDLE_LIMIT`].
//! Only whole blocks, acknowledgements, the hash and the result count as
//! something that moved. The commit of a pull has no limit: one that was given
//! up could still give the file its name.

use std::path::Path;
use std::pin::pin;
use std::sync::Arc;

use bytes::{Bytes, BytesMut};
use data_encoding::HEXLOWER;
use reach_audit::{Record, TransferResult};
use reach_proto::limits::{
    EXIT_REACHSHELL_ERROR, EXIT_TRANSFER_FAILED, MAX_TRANSFER_PATH_LEN, MAX_TRANSFER_SIZE,
    TRANSFER_BLOCK, TRANSFER_HASH_LEN, TRANSFER_IDLE_LIMIT,
};
use reach_proto::transfer::{
    ACK, Direction, Failure, HostInfo, InfoHeader, PullHeader, PushHeader, REPLACED_LINE, Request,
    encode_request,
};
use reach_transfer::{Credit, Incoming, Outgoing};
use russh::client::Msg;
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use sha2::{Digest, Sha256};
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep_until, timeout};

use crate::ssh::{Abandon, ActiveSession, ExecError, Link, STDERR};

/// Most bytes the host may say on standard error. The longest honest line is
/// far below.
const MAX_ERROR_LINE: usize = 256;

/// Most bytes of the host's answer about itself.
const MAX_INFO_ANSWER: usize = 16 * 1024;

/// Longest single text in that answer, in bytes.
const MAX_INFO_TEXT: usize = 1024;

/// Most shells in that answer. There are fewer kinds.
const MAX_INFO_SHELLS: usize = 16;

/// How many bytes of content were sent or written, and their SHA-256.
type Moved = (u64, [u8; TRANSFER_HASH_LEN]);

/// A transfer that is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transferred {
    /// Bytes of content.
    pub size: u64,
    /// Their SHA-256, in lowercase hex.
    pub sha256: String,
    /// Whether a file that was there was replaced. For a push the host says so.
    pub replaced: bool,
}

/// Why a file was not transferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    /// No session is active. An [`ActiveSession`] never says this.
    #[error("no session is active")]
    NotActive,
    /// The connection or the channel ended before the result was here. A file
    /// to the host may have arrived; one from it did not.
    #[error(
        "the session ended or the connection to the host was lost before the result was here; \
         how the transfer ended is unknown"
    )]
    Lost,
    /// The host did not begin the transfer, or the path on the host is none.
    #[error("the transfer was not accepted")]
    Refused,
    /// The helper's audit log cannot be written. Without the record of its start
    /// a transfer is not begun.
    #[error("the audit log cannot be written")]
    AuditLog,
    /// The transfer is done and the file is in place, at the local path of a
    /// pull or on the host after a push, perhaps instead of one that was there.
    /// But the helper's audit log could not be written: it has the start of this
    /// transfer and no record of its end, and the session ends. Nothing is taken
    /// back: removing the file could remove one that is wanted.
    #[error(
        "the file was transferred and is in place, but the audit log cannot be written: \
         it has no record of the end of this transfer, and the session ends"
    )]
    Unrecorded,
    /// What this side found, about its own file or about what the host sent. A
    /// host that broke the rules is a [`Failure::Mismatch`]. After
    /// [`Failure::Stalled`] a file to the host may have arrived all the same.
    #[error("{}", .0.line())]
    Local(Failure),
    /// What the host stated, or [`Failure::Io`] if it failed for a reason that is
    /// none of the closed set.
    #[error("on the host: {}", .0.line())]
    Remote(Failure),
}

impl From<ExecError> for TransferError {
    fn from(error: ExecError) -> Self {
        match error {
            ExecError::NotActive => Self::NotActive,
            ExecError::Lost => Self::Lost,
            ExecError::Refused => Self::Refused,
            ExecError::AuditLog => Self::AuditLog,
            ExecError::BadAnswer => BROKEN,
        }
    }
}

/// The host broke the rules of a transfer. That is found here, not stated by the
/// host, and says nothing about its disk.
const BROKEN: TransferError = TransferError::Local(Failure::Mismatch);

/// Whether `path` can name a file on the host at all.
pub(crate) fn is_remote_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= MAX_TRANSFER_PATH_LEN && !path.contains('\0')
}

/// Runs one step on the disk. One that takes longer than the limit is given up:
/// it ends on its own when the disk is back, and what it holds is dropped then,
/// which removes the file beside a target.
async fn on_disk<T: Send + 'static>(
    step: impl FnOnce() -> Result<T, Failure> + Send + 'static,
) -> Result<T, TransferError> {
    match timeout(TRANSFER_IDLE_LIMIT, spawn_blocking(step)).await {
        Ok(ended) => ended.unwrap_or(Err(Failure::Io)),
        Err(_) => Err(Failure::Stalled),
    }
    .map_err(TransferError::Local)
}

/// What the host's standard output means on one kind of channel.
trait Output {
    /// The acknowledgements that are still to come. Each one is something that
    /// moved.
    fn due(&self) -> u64 {
        0
    }

    /// Takes the next bytes, however they were cut.
    fn take(&mut self, bytes: &[u8]) -> Result<(), TransferError>;
}

/// The stream of a pull: size, content, hash.
struct Arriving {
    /// The bytes that state the size, as far as they are here.
    prefix: Vec<u8>,
    /// From the moment the size is known.
    credit: Option<Credit>,
    /// The size the host stated.
    size: u64,
    /// Bytes of content that have not arrived.
    left: u64,
    /// Content that has arrived and was not taken.
    content: BytesMut,
    hash: Vec<u8>,
}

impl Arriving {
    fn new() -> Self {
        Self {
            prefix: Vec::new(),
            credit: None,
            size: 0,
            left: 0,
            content: BytesMut::new(),
            hash: Vec::new(),
        }
    }

    /// The next whole block, or the shorter last one.
    fn block(&mut self) -> Option<Bytes> {
        let most = self.content.len().min(TRANSFER_BLOCK);
        let whole = most == TRANSFER_BLOCK || (self.left == 0 && most > 0);
        whole.then(|| self.content.split_to(most).freeze())
    }

    fn has_size(&self) -> bool {
        self.credit.is_some()
    }

    /// The hash, once all of it is here.
    fn hash(&self) -> Option<[u8; TRANSFER_HASH_LEN]> {
        self.hash.as_slice().try_into().ok()
    }

    /// A block taken before is on the disk. To be called before the host can
    /// learn it, or its next bytes could count as too many.
    fn written(&mut self) -> Result<(), Failure> {
        let credit = self.credit.as_mut();
        credit.map_or(Ok(()), |credit| credit.acknowledged(1))
    }

    fn keep(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        let mut rest = bytes;
        if self.credit.is_none() {
            let missing = size_of::<u64>().saturating_sub(self.prefix.len());
            let (size, more) = rest.split_at(missing.min(rest.len()));
            self.prefix.extend_from_slice(size);
            rest = more;
            let Ok(size) = self.prefix.as_slice().try_into() else {
                return Ok(());
            };
            let size = u64::from_be_bytes(size);
            if size > MAX_TRANSFER_SIZE {
                return Err(Failure::TooLarge);
            }
            self.size = size;
            self.left = size;
            self.credit = Some(Credit::new(size));
        }
        let content = usize::try_from(self.left).map_or(rest.len(), |left| left.min(rest.len()));
        let (content, hash) = rest.split_at(content);
        // Both before anything is kept.
        if let Some(credit) = &mut self.credit {
            credit.received(content.len() as u64)?;
        }
        if hash.len() > TRANSFER_HASH_LEN.saturating_sub(self.hash.len()) {
            return Err(Failure::Mismatch);
        }
        self.left = self.left.saturating_sub(content.len() as u64);
        self.content.extend_from_slice(content);
        self.hash.extend_from_slice(hash);
        Ok(())
    }
}

impl Output for Arriving {
    fn take(&mut self, bytes: &[u8]) -> Result<(), TransferError> {
        self.keep(bytes).map_err(TransferError::Local)
    }
}

/// What the host says to a push: an acknowledgement for each block, and after
/// the last one perhaps [`REPLACED_LINE`].
struct Acknowledged {
    credit: Credit,
    /// Acknowledgements that are still to come.
    due: u64,
    line: Vec<u8>,
}

impl Acknowledged {
    fn new(size: u64) -> Self {
        Self {
            credit: Credit::new(size),
            due: size.div_ceil(TRANSFER_BLOCK as u64),
            line: Vec::new(),
        }
    }

    /// How much may be sent now: at most a block. It is not yet counted as
    /// sent, see [`leaves`](Self::leaves).
    fn next(&mut self) -> Option<usize> {
        let allowed = usize::try_from(self.credit.may_send()).unwrap_or(TRANSFER_BLOCK);
        let most = allowed.min(TRANSFER_BLOCK);
        (most > 0).then_some(most)
    }

    /// Counts what [`next`](Self::next) allowed as sent. To be called once the
    /// bytes are read and before they are handed to the connection: from then
    /// on the host can have them, and an acknowledgement that came sooner was
    /// for nothing.
    fn leaves(&mut self, bytes: usize) {
        self.credit.sent(bytes as u64);
    }

    /// Whether the host says it replaced a file, once it has said that the file
    /// is in place.
    fn replaced(&self) -> Result<bool, TransferError> {
        if self.due > 0 {
            return Err(BROKEN);
        }
        match self.line.strip_suffix(b"\n") {
            Some(line) if line == REPLACED_LINE.as_bytes() => Ok(true),
            None if self.line.is_empty() => Ok(false),
            _ => Err(BROKEN),
        }
    }
}

impl Output for Acknowledged {
    fn due(&self) -> u64 {
        self.due
    }

    fn take(&mut self, bytes: &[u8]) -> Result<(), TransferError> {
        for &byte in bytes {
            if byte == ACK {
                self.credit.acknowledged(1).map_err(TransferError::Local)?;
                self.due = self.due.saturating_sub(1);
            } else if self.due > 0 {
                return Err(TransferError::Local(Failure::Mismatch));
            } else if self.line.len() > REPLACED_LINE.len() {
                return Err(BROKEN);
            } else {
                self.line.push(byte);
            }
        }
        Ok(())
    }
}

/// The host's answer about itself.
struct Answer(Vec<u8>);

impl Output for Answer {
    fn take(&mut self, bytes: &[u8]) -> Result<(), TransferError> {
        if bytes.len() > MAX_INFO_ANSWER.saturating_sub(self.0.len()) {
            return Err(BROKEN);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }
}

/// The channel of one transfer or question.
struct Talk<'a, O> {
    link: &'a Link,
    read: ChannelReadHalf,
    write: Arc<ChannelWriteHalf<Msg>>,
    /// Closes the channel with this, unless the host has.
    abandon: Abandon,
    output: O,
    /// How the host broke the rules first, or that nothing was sent. Nothing the
    /// host sends is kept after it.
    broken: Option<TransferError>,
    error: Vec<u8>,
    /// The host has taken the header.
    accepted: bool,
    status: Option<u32>,
    /// End of file or close has followed the status.
    ended: bool,
    refused: bool,
    /// The channel is over: closed by the host, or gone with the connection.
    over: bool,
}

impl<O: Output> Talk<'_, O> {
    fn apply(&mut self, message: Option<ChannelMsg>) {
        match message {
            Some(ChannelMsg::Data { data }) if self.broken.is_none() => {
                self.broken = self.output.take(&data).err();
            }
            Some(ChannelMsg::ExtendedData { data, ext: STDERR }) if self.broken.is_none() => {
                if data.len() > MAX_ERROR_LINE.saturating_sub(self.error.len()) {
                    self.broken = Some(BROKEN);
                } else {
                    self.error.extend_from_slice(&data);
                }
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => {
                // An honest host states one. Two, alike or not, are no result.
                if self.status.replace(exit_status).is_some() {
                    self.broken.get_or_insert(BROKEN);
                }
            }
            Some(ChannelMsg::Eof) => self.ended |= self.status.is_some(),
            Some(ChannelMsg::Success) => self.accepted = true,
            Some(ChannelMsg::Failure) => self.refused = true,
            Some(ChannelMsg::Close) => {
                self.ended |= self.status.is_some();
                self.over = true;
                self.abandon.0 = None;
            }
            // The channel is gone with the connection, which is no word of the
            // host's: a status that nothing followed stays unconfirmed.
            None => {
                self.over = true;
                self.abandon.0 = None;
            }
            Some(_) => {}
        }
    }

    /// Whether the host has nothing more to say that matters.
    fn settled(&self) -> bool {
        self.broken.is_some() || self.refused || self.ended || self.over
    }

    /// How it was settled. Success is exit status 0 from a host that took the
    /// header, and no reason of a failure.
    fn outcome(&self) -> Result<(), TransferError> {
        if let Some(broken) = self.broken {
            return Err(broken);
        }
        if self.refused {
            return Err(TransferError::Refused);
        }
        Err(match self.status.filter(|_| self.ended) {
            None => TransferError::Lost,
            Some(0) if self.error.is_empty() && self.accepted => return Ok(()),
            Some(0) => BROKEN,
            Some(status) if status == u32::from(EXIT_REACHSHELL_ERROR) => TransferError::Refused,
            Some(status) if status == u32::from(EXIT_TRANSFER_FAILED) => {
                std::str::from_utf8(&self.error)
                    .ok()
                    .and_then(|said| Failure::from_line(said.strip_suffix('\n')?))
                    .map_or(TransferError::Remote(Failure::Io), TransferError::Remote)
            }
            Some(_) => BROKEN,
        })
    }

    /// Waits for the next message.
    async fn hear(&mut self, deadline: Instant) -> Result<(), TransferError> {
        tokio::select! {
            biased;
            // First, or messages that mean nothing could put it off for ever.
            () = sleep_until(deadline) => Err(TransferError::Local(Failure::Stalled)),
            message = self.read.wait() => {
                self.apply(message);
                Ok(())
            }
            // Not tested, no test fails without this: a cut connection has always
            // reported its end so far, since every reader it could be stuck behind
            // lets go (tried with a command whose output nobody takes). It is here
            // so that the end does not depend on that.
            () = self.link.severed() => Err(TransferError::Lost),
        }
    }

    /// [`hear`](Self::hear), after which an acknowledgement starts the time anew.
    async fn hear_on(&mut self, deadline: &mut Instant) -> Result<(), TransferError> {
        let due = self.output.due();
        self.hear(*deadline).await?;
        if self.output.due() < due {
            *deadline = Instant::now() + TRANSFER_IDLE_LIMIT;
        }
        Ok(())
    }

    /// Waits until `look` finds something in the output.
    async fn until<T>(
        &mut self,
        mut look: impl FnMut(&mut O) -> Option<T>,
    ) -> Result<T, TransferError> {
        let deadline = Instant::now() + TRANSFER_IDLE_LIMIT;
        loop {
            if let Some(broken) = self.broken {
                return Err(broken);
            }
            if let Some(found) = look(&mut self.output) {
                return Ok(found);
            }
            if self.settled() {
                return Err(self.outcome().err().unwrap_or(BROKEN));
            }
            self.hear(deadline).await?;
        }
    }

    /// Waits until the host has taken the header, which an honest one says before
    /// anything else.
    async fn accepted(&mut self) -> Result<(), TransferError> {
        let deadline = Instant::now() + TRANSFER_IDLE_LIMIT;
        while !self.accepted {
            if self.settled() {
                return Err(self.outcome().err().unwrap_or(BROKEN));
            }
            self.hear(deadline).await?;
        }
        Ok(())
    }

    /// Waits for the end.
    async fn end(&mut self) -> Result<(), TransferError> {
        let mut deadline = Instant::now() + TRANSFER_IDLE_LIMIT;
        while !self.settled() {
            self.hear_on(&mut deadline).await?;
        }
        self.outcome()
    }

    /// Runs a step on the disk to its end, whatever the host does meanwhile: the
    /// step holds the file.
    async fn during<T>(&mut self, step: impl Future<Output = T>) -> T {
        let mut step = pin!(step);
        loop {
            tokio::select! {
                biased;
                done = &mut step => return done,
                message = self.read.wait(), if !self.over => self.apply(message),
            }
        }
    }

    /// Sends something. False if the host has ended the channel instead of
    /// taking it.
    async fn send(
        &mut self,
        sending: impl Future<Output = Result<(), russh::Error>>,
    ) -> Result<bool, TransferError> {
        let mut sending = pin!(sending);
        let mut deadline = Instant::now() + TRANSFER_IDLE_LIMIT;
        loop {
            if let Some(broken) = self.broken {
                return Err(broken);
            }
            if self.settled() {
                return Ok(false);
            }
            tokio::select! {
                biased;
                sent = &mut sending => return Ok(sent.is_ok()),
                heard = self.hear_on(&mut deadline) => heard?,
            }
        }
    }

    /// [`send`](Self::send) of what the host has to take.
    async fn must_send(
        &mut self,
        sending: impl Future<Output = Result<(), russh::Error>>,
    ) -> Result<(), TransferError> {
        if self.send(sending).await? {
            return Ok(());
        }
        // The host's success before it has everything is none.
        Err(self.end().await.err().unwrap_or(BROKEN))
    }
}

/// Sends the file and waits for the result. Returns whether one was replaced.
async fn send_file(
    talk: &mut Talk<'_, Acknowledged>,
    mut outgoing: Outgoing,
    moved: &mut Moved,
) -> Result<bool, TransferError> {
    let write = talk.write.clone();
    // Without this, an answer given before the host had anything could not be told
    // from the result of an empty file, which has no acknowledgements.
    talk.accepted().await?;
    while moved.0 < outgoing.size() {
        let most = talk.until(Acknowledged::next).await?;
        let read = on_disk(move || {
            let mut bytes = vec![0; most];
            let mut filled = 0;
            while let Some(room) = bytes.get_mut(filled..).filter(|room| !room.is_empty()) {
                match outgoing.read(room)? {
                    // No more is ever allowed than the file has.
                    0 => return Err(Failure::Mismatch),
                    read => filled = filled.saturating_add(read),
                }
            }
            let so_far = outgoing.so_far();
            Ok((outgoing, bytes, so_far))
        });
        let (rest, bytes, so_far) = talk.during(read).await?;
        outgoing = rest;
        talk.output.leaves(bytes.len());
        talk.must_send(write.data_bytes(bytes)).await?;
        *moved = so_far;
    }
    let hash = Bytes::copy_from_slice(&outgoing.finish());
    talk.must_send(write.data_bytes(hash)).await?;
    talk.must_send(write.eof()).await?;
    talk.end().await?;
    talk.output.replaced()
}

/// Receives the file into `slot` up to the host's word that this was all.
/// Returns the hash the host stated. The file is in `slot` afterwards unless the
/// disk failed, which has removed it.
async fn receive_file(
    talk: &mut Talk<'_, Arriving>,
    slot: &mut Option<Incoming>,
    moved: &mut Moved,
) -> Result<[u8; TRANSFER_HASH_LEN], TransferError> {
    let write = talk.write.clone();
    talk.until(|stream| stream.has_size().then_some(())).await?;
    loop {
        let next = |stream: &mut Arriving| match stream.block() {
            Some(block) => Some(Ok(block)),
            None => stream.hash().map(Err),
        };
        let block = match talk.until(next).await? {
            Ok(block) => block,
            Err(hash) => {
                // Only this says that nothing follows the hash.
                talk.end().await?;
                return Ok(hash);
            }
        };
        let Some(mut incoming) = slot.take() else {
            return Err(TransferError::Local(Failure::Io));
        };
        let write_block = on_disk(move || {
            incoming.write(&block)?;
            let written = incoming.written();
            Ok((incoming, written))
        });
        let (incoming, written) = talk.during(write_block).await?;
        *slot = Some(incoming);
        *moved = written;
        talk.output.written().map_err(TransferError::Local)?;
        // A host that has said everything no longer waits for it.
        talk.send(write.data_bytes(Bytes::from_static(&[ACK])))
            .await?;
    }
}

/// Gives the file its name. Returns whether it replaced one.
async fn keep(
    mut incoming: Incoming,
    size: u64,
    sha256: [u8; TRANSFER_HASH_LEN],
) -> Result<bool, TransferError> {
    // What can take long, under the limit.
    let incoming = on_disk(move || {
        incoming.sync()?;
        Ok(incoming)
    })
    .await?;
    spawn_blocking(move || incoming.commit(size, &sha256))
        .await
        .unwrap_or(Err(Failure::Io))
        .map_err(TransferError::Local)
}

/// Removes the file beside the target.
async fn discard(incoming: Option<Incoming>) {
    let _ = on_disk(move || {
        drop(incoming);
        Ok(())
    })
    .await;
}

/// The answer, if it is one and within the bounds.
fn host_info(answer: &[u8]) -> Option<HostInfo> {
    let info: HostInfo = serde_json::from_slice(answer).ok()?;
    let texts = [&info.version, &info.os, &info.arch, &info.user];
    let short = |text: &String| text.len() <= MAX_INFO_TEXT;
    let short = texts.into_iter().all(short) && info.release.as_ref().is_none_or(short);
    (short && info.shells.len() <= MAX_INFO_SHELLS).then_some(info)
}

impl ActiveSession {
    /// Sends the file `local` to the path `remote` on the host. Only with
    /// `force` is a file that is there replaced.
    ///
    /// A transfer takes one of the host's places and the next number, like a
    /// command. Dropping the future ends the transfer and leaves it without a
    /// finished record.
    ///
    /// # Errors
    ///
    /// See [`TransferError`]. A failure of the local file that is known before
    /// anything is sent takes no number and is not recorded.
    pub async fn push(
        &self,
        local: &Path,
        remote: &str,
        force: bool,
    ) -> Result<Transferred, TransferError> {
        if !is_remote_path(remote) {
            return Err(TransferError::Refused);
        }
        let local = local.to_owned();
        let outgoing = on_disk(move || Outgoing::open(&local)).await?;
        let size = outgoing.size();
        let _running = self.commands.read().await;
        let begin = |seq| {
            let record = started(seq, Direction::ToHost, remote, force);
            let path = remote.to_owned();
            let header = PushHeader {
                seq,
                path,
                size,
                force,
            };
            (record, Request::Push(header))
        };
        let (seq, mut talk) = self.begin(Acknowledged::new(size), begin).await?;
        let mut moved = nothing();
        let result = match send_file(&mut talk, outgoing, &mut moved).await {
            // It was not asked to.
            Ok(true) if !force => Err(BROKEN),
            result => result,
        };
        self.finish(seq, result, moved).await
    }

    /// Fetches the file `remote` of the host to the path `local`, which is the
    /// only path written, and only once the whole content is here. Only with
    /// `force` is a file that is there replaced.
    ///
    /// For places, numbers and dropping the future see [`push`](Self::push).
    ///
    /// # Errors
    ///
    /// See [`TransferError`]. The target is as it was then, but for
    /// [`TransferError::Unrecorded`]: then the file is in place.
    pub async fn pull(
        &self,
        remote: &str,
        local: &Path,
        force: bool,
    ) -> Result<Transferred, TransferError> {
        if !is_remote_path(remote) {
            return Err(TransferError::Refused);
        }
        let local = local.to_owned();
        let mut slot = Some(on_disk(move || Incoming::create(&local, force)).await?);
        let _running = self.commands.read().await;
        let begin = |seq| {
            let record = started(seq, Direction::FromHost, remote, force);
            let path = remote.to_owned();
            (record, Request::Pull(PullHeader { seq, path }))
        };
        let (seq, mut talk) = match self.begin(Arriving::new(), begin).await {
            Ok(begun) => begun,
            Err(error) => {
                discard(slot).await;
                return Err(error);
            }
        };
        let mut moved = nothing();
        let received = receive_file(&mut talk, &mut slot, &mut moved).await;
        let size = talk.output.size;
        // Closes the channel if the host has not: nobody reads it any more.
        drop(talk);
        let result = match (received, slot) {
            (Ok(sha256), Some(incoming)) => keep(incoming, size, sha256).await,
            (received, slot) => {
                // Gone before the failure is recorded.
                discard(slot).await;
                Err(received.err().unwrap_or(TransferError::Local(Failure::Io)))
            }
        };
        self.finish(seq, result, moved).await
    }

    /// Asks the host what it is. Everything in the answer is untrusted data; its
    /// size is bounded, its text is not cleaned.
    ///
    /// # Errors
    ///
    /// See [`ExecError`]; [`ExecError::BadAnswer`] leaves the session as it was.
    pub async fn info(&self) -> Result<HostInfo, ExecError> {
        let _running = self.commands.read().await;
        let begin = |seq| (Record::InfoSent { seq }, Request::Info(InfoHeader { seq }));
        let ended = async {
            let (_, mut talk) = self.begin(Answer(Vec::new()), begin).await?;
            talk.end().await?;
            Ok(talk.output.0)
        };
        match ended.await {
            Ok(answer) => host_info(&answer).ok_or(ExecError::BadAnswer),
            Err(TransferError::NotActive) => Err(ExecError::NotActive),
            Err(TransferError::Refused) => Err(ExecError::Refused),
            Err(TransferError::AuditLog | TransferError::Unrecorded) => Err(ExecError::AuditLog),
            Err(TransferError::Lost | TransferError::Local(Failure::Stalled)) => {
                Err(ExecError::Lost)
            }
            Err(TransferError::Local(_) | TransferError::Remote(_)) => Err(ExecError::BadAnswer),
        }
    }

    /// Opens a channel, numbers and records what `begin` makes of the number and
    /// sends its header.
    async fn begin<O: Output>(
        &self,
        output: O,
        begin: impl FnOnce(u64) -> (Record, Request),
    ) -> Result<(u64, Talk<'_, O>), TransferError> {
        self.usable()?;
        let (read, write) = self.open_channel().await?.split();
        let write = Arc::new(write);
        let abandon = Abandon(Some(write.clone()));
        let announced = self.announce(&write, |seq| {
            let (record, request) = begin(seq);
            (record, encode_request(&request))
        });
        let (seq, sent) = announced.await?;
        let talk = Talk {
            link: &self.link,
            read,
            write,
            abandon,
            output,
            broken: (!sent).then_some(TransferError::Lost),
            error: Vec::new(),
            accepted: false,
            status: None,
            ended: false,
            refused: false,
            over: false,
        };
        Ok((seq, talk))
    }

    /// Records the end of a transfer and returns its result.
    async fn finish(
        &self,
        seq: u64,
        result: Result<bool, TransferError>,
        (size, sha256): Moved,
    ) -> Result<Transferred, TransferError> {
        let sha256 = HEXLOWER.encode(&sha256);
        let recorded = self
            .record(Record::TransferFinished {
                seq,
                result: match result {
                    Ok(true) => TransferResult::Replaced,
                    Ok(false) => TransferResult::Done,
                    Err(TransferError::Local(failure) | TransferError::Remote(failure)) => {
                        TransferResult::Failed(failure)
                    }
                    // As the host records a transfer whose helper went away.
                    Err(TransferError::Lost) => TransferResult::Failed(Failure::Mismatch),
                    // As the host records one that it does not begin. Nothing
                    // comes here as `Unrecorded`, which only this function says.
                    Err(_) => TransferResult::Failed(Failure::Io),
                },
                size,
                sha256: sha256.clone(),
            })
            .await;
        if let Err(error) = recorded {
            // The file is where it was to go, and the caller has to know.
            let done = result.is_ok();
            return Err(if done {
                TransferError::Unrecorded
            } else {
                error.into()
            });
        }
        result.map(|replaced| Transferred {
            size,
            sha256,
            replaced,
        })
    }
}

fn started(seq: u64, direction: Direction, path: &str, force: bool) -> Record {
    Record::TransferStarted {
        seq,
        direction,
        path: path.to_owned(),
        force,
    }
}

fn nothing() -> Moved {
    (0, Sha256::digest(b"").into())
}

#[cfg(test)]
mod tests {
    use reach_proto::limits::MAX_UNACKED_BLOCKS;

    use super::*;

    const MOST: usize = MAX_UNACKED_BLOCKS * TRANSFER_BLOCK;

    fn arriving(size: u64) -> Arriving {
        let mut stream = Arriving::new();
        stream.take(&size.to_be_bytes()).unwrap();
        stream
    }

    #[test]
    fn a_stream_is_read_the_same_however_it_is_cut() {
        let content: Vec<u8> = (0..2 * TRANSFER_BLOCK + 7)
            .map(|at| (at % 251) as u8)
            .collect();
        let size = (content.len() as u64).to_be_bytes();
        let sent = [size.as_slice(), &content, &[9; TRANSFER_HASH_LEN]].concat();
        for cut in [1, 7, 4096, TRANSFER_BLOCK, sent.len()] {
            let mut stream = Arriving::new();
            let mut blocks = Vec::new();
            for piece in sent.chunks(cut) {
                stream.take(piece).unwrap();
                while let Some(block) = stream.block() {
                    // Else one that is always there fills the memory of the
                    // machine instead of failing here.
                    assert!(!block.is_empty(), "an empty block, {cut}");
                    blocks.push(block);
                }
            }
            assert!(blocks.iter().eq(content.chunks(TRANSFER_BLOCK)), "{cut}");
            assert_eq!(stream.hash(), Some([9; TRANSFER_HASH_LEN]));
        }
    }

    #[test]
    fn a_size_up_to_the_limit_is_taken() {
        assert!(arriving(MAX_TRANSFER_SIZE).has_size());
        let over = Arriving::new().take(&(MAX_TRANSFER_SIZE + 1).to_be_bytes());
        assert_eq!(over, Err(TransferError::Local(Failure::TooLarge)));
    }

    #[test]
    fn no_more_than_the_blocks_on_the_way_are_kept() {
        let mut stream = arriving(MAX_TRANSFER_SIZE);
        stream.take(&vec![0; MOST]).unwrap();
        let overrun = Err(TransferError::Local(Failure::Overrun));
        assert_eq!(stream.take(&[0]), overrun);
        assert_eq!(stream.content.len(), MOST);
        // A block on its way to the disk makes no room, one that is there does.
        assert!(stream.block().is_some());
        assert_eq!(stream.take(&[0]), overrun);
        stream.written().unwrap();
        stream.take(&vec![0; TRANSFER_BLOCK]).unwrap();
        assert_eq!(stream.take(&[0]), overrun);
    }

    /// Without a block to send the push waits for the host, and does not send
    /// empty ones.
    #[test]
    fn a_block_may_be_sent_for_each_acknowledgement_once_the_window_is_full() {
        const BLOCKS: u64 = 1000;
        let mut said = Acknowledged::new(BLOCKS * TRANSFER_BLOCK as u64);
        let mut sent = 0;
        while let Some(block) = said.next() {
            assert_eq!(block, TRANSFER_BLOCK);
            said.leaves(block);
            sent += 1;
            assert!(sent < BLOCKS, "no window");
        }
        for acknowledged in 1..=3 {
            said.take(&[ACK]).unwrap();
            assert_eq!(said.due(), BLOCKS - acknowledged);
            assert_eq!(said.next(), Some(TRANSFER_BLOCK));
            said.leaves(TRANSFER_BLOCK);
            assert_eq!(said.next(), None);
        }
        // The line comes after the last one.
        assert!(said.take(b"x").is_err());
        assert_eq!(said.replaced(), Err(BROKEN));
    }

    #[test]
    fn no_more_than_one_line_is_kept_after_the_acknowledgements() {
        let mut said = Acknowledged::new(0);
        said.take(&vec![b'x'; 100_000]).unwrap_err();
        assert!(said.line.len() <= REPLACED_LINE.len() + 1);
    }

    #[test]
    fn what_follows_the_hash_is_not_kept() {
        let mut stream = arriving(0);
        stream.take(&[7; TRANSFER_HASH_LEN - 1]).unwrap();
        let mismatch = Err(TransferError::Local(Failure::Mismatch));
        assert_eq!(stream.take(&[7; 2]), mismatch);
        assert_eq!(stream.hash.len(), TRANSFER_HASH_LEN - 1);
    }

    #[test]
    fn an_answer_about_the_host_has_a_longest() {
        let mut answer = Answer(Vec::new());
        answer.take(&[b'x'; 1024]).unwrap();
        answer.take(&vec![b'x'; 15 * 1024]).unwrap();
        assert_eq!(answer.take(b"x"), Err(BROKEN));
        assert_eq!(answer.0.len(), 16 * 1024);
    }

    /// What the host says on a channel, told without a host. Each line is a
    /// channel of its own: what was said, and how it is settled by that.
    #[tokio::test]
    async fn what_the_host_says_settles_a_channel_once_and_for_all() {
        use ChannelMsg::{Close, Eof, Success};

        let data = |bytes: &[u8]| ChannelMsg::Data {
            data: Bytes::copy_from_slice(bytes),
        };
        let line = |length: usize| ChannelMsg::ExtendedData {
            data: vec![b'x'; length].into(),
            ext: STDERR,
        };
        let status = |exit_status| ChannelMsg::ExitStatus { exit_status };
        let failed = u32::from(EXIT_TRANSFER_FAILED);
        let io = TransferError::Remote(Failure::Io);
        let mismatch = TransferError::Local(Failure::Mismatch);
        let cases = [
            // The end of the output confirms a status, and so does the close.
            (vec![Success, status(0), Eof], Some(Ok(()))),
            (vec![Success, status(0), Close], Some(Ok(()))),
            (vec![Success, status(0)], None),
            // Neither does without a status, nor for one that comes after it.
            (vec![Success, Eof, status(0)], None),
            (vec![Success, Close], Some(Err(TransferError::Lost))),
            (vec![ChannelMsg::Failure], Some(Err(TransferError::Refused))),
            // A line of an error up to its longest, in pieces too.
            (vec![line(256), status(failed), Eof], Some(Err(io))),
            (vec![line(257)], Some(Err(BROKEN))),
            (vec![line(200), line(57)], Some(Err(BROKEN))),
            // The first breach stays, whatever is said after it.
            (vec![data(b"x"), data(&[ACK])], Some(Err(mismatch))),
            (vec![data(b"x"), line(257)], Some(Err(mismatch))),
            (
                vec![data(b"x"), Success, status(0), status(0), Eof],
                Some(Err(mismatch)),
            ),
        ];
        // A session for each: this server floods every further channel.
        let session = async || {
            let dir = tempfile::tempdir().unwrap();
            let (session, server, _) = crate::ssh::tests::counted(dir.path()).await;
            (dir, session, server)
        };
        let begin = |seq| (Record::InfoSent { seq }, Request::Info(InfoHeader { seq }));
        for (said, settled) in cases {
            let shown = format!("{said:?}");
            let (_dir, session, _server) = session().await;
            let begun = session.begin(Acknowledged::new(1), begin).await;
            let (_, mut talk) = begun.unwrap();
            for message in said {
                talk.apply(Some(message));
            }
            let found = talk.settled().then(|| talk.outcome());
            assert_eq!(found, settled, "{shown}");
        }
        // So does that nothing was sent, whatever comes then, nothing included.
        for message in [data(b""), data(b"x"), line(257)] {
            let (_dir, session, _server) = session().await;
            let begun = session.begin(Acknowledged::new(1), begin).await;
            let (_, mut talk) = begun.unwrap();
            talk.broken = Some(TransferError::Lost);
            talk.apply(Some(message));
            assert_eq!(talk.broken, Some(TransferError::Lost));
            // Gone with the connection.
            talk.apply(None);
            assert!(talk.over);
        }
    }
}
