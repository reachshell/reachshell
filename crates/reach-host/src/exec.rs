//! One command of a session: from its header to its exit status.
//!
//! # The order that matters
//!
//! The command is written to the audit log before anything is started, and a
//! log that cannot be written ends the session without starting it. From then
//! on every piece of output passes one place, which gives it to the digest of
//! the audit log and to the live view and then on to the helper, so that they
//! cannot diverge. The record of the end is on disk before the helper learns the
//! exit status.
//!
//! No safety action (ending the session, killing, a record, an event that says
//! what happens) comes after a wait that the helper can stall.
//!
//! A panic in here ends the session too: everything is killed, and what was
//! recorded as begun gets its end; see [`crate::panics`].
//!
//! # Who waits for whom
//!
//! The helper holds a running command back: the next piece of output is taken
//! only once the SSH connection has taken the one before. It does not hold back
//! what follows the command: once it has ended, what the helper has not taken
//! is kept aside until the record and the event are out. After a timeout or a
//! kill it is dropped, so the helper may not receive the tail of the output;
//! the digest in the audit log covers what the host had taken from the process.
//!
//! The end of a command reaches the helper or the session ends. A helper whose
//! connection takes nothing for `HELPER_SEND_TIMEOUT` ends it, so that a
//! missing exit status is never silent; see [`crate::progress`].
//!
//! The front end holds nothing back but the events that say what happens: output
//! it has no room for is left out of the live view and counted.
//!
//! The command text goes to the audit log and the live view, never to the
//! diagnostic log, and nothing the helper sent is quoted back to it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use data_encoding::HEXLOWER;
use reach_audit::{Exit, OutputDigest, Record, TransferResult};
use reach_proto::exec::{ExecHeader, Shell};
use reach_proto::limits::{
    COMMAND_TEXT_TIMEOUT, EVENT_SEND_TIMEOUT, EXIT_REACHSHELL_ERROR, EXIT_TIMED_OUT,
    EXIT_TRANSFER_FAILED, HELPER_NOTICE_TIMEOUT, OUTPUT_EVENT_RESERVE,
};
use reach_proto::transfer::{self, Failure, HeaderError, parse_request};
use russh::ChannelId;
use russh::server::{Handle, Session};
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::audit::AuditLog;
use crate::channels::{Channels, Request, Work};
use crate::events::{Backlog, HostEvent};
use crate::panics::{Failed, caught_for};
use crate::planted::{PanicAt, Planted};
use crate::progress::Progress;
use crate::runner::{Chunk, CommandSpec, RunError, Runner};
use crate::ssh::HANDLE_QUEUE;
use crate::transfer::{Moved, failed, on_disk};

/// The extended data type of standard error (RFC 4254).
const STDERR: u32 = 1;

/// Pieces of output between the runner and the place that hands them on.
const CHUNK_QUEUE: usize = 4;

/// Writes [`Refusal`] and what it says, so that no reason can be missing in the
/// list the test goes through.
macro_rules! refusals {
    ($($name:ident => $message:literal,)+) => {
        /// Why a command was not run, or a request was not accepted. The helper
        /// reads the text on standard error; every one is fixed here.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Refusal {
            $($name,)+
        }

        impl Refusal {
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name),+];

            fn message(self) -> &'static str {
                match self {
                    $(Self::$name => $message,)+
                }
            }
        }
    };
}

refusals! {
    BadHeader => "reachshell: the command request is not valid\n",
    OldNumber => "reachshell: the command number must be higher than the one before\n",
    TextTooEarly => "reachshell: command text came before its request\n",
    TooLong => "reachshell: the command is too long\n",
    TextTimedOut => "reachshell: the command text did not arrive in time\n",
    NotUtf8 => "reachshell: the command text is not UTF-8\n",
    AuditFailed => "reachshell: the host cannot write its audit log\n",
    NulByte => "reachshell: the command contains a NUL byte\n",
    ShellNotFound => "reachshell: that shell is not available on the host\n",
    ShellOutOfReach => "reachshell: this shell is installed where programs without administrator rights can change it; the host runs with administrator rights\n",
    NotStarted => "reachshell: the host could not run the command\n",
    NoLiveView => "reachshell: the host cannot show the command\n",
    Busy => "reachshell: too many commands at once\n",
    BadPath => "reachshell: the path is not valid\n",
    FileTooLarge => "reachshell: the file is larger than 512 MiB\n",
}

/// What the record of a command and the live view have at the end of its standard
/// error if the host failed under it. The format of the log has no field for that.
/// The log keeps only the start of much output, and then not this line; the last
/// record of the session names the command, if nothing else ended it first. The helper does not get the line:
/// it could lack output that the log has, and the two would differ.
const HOST_FAILED: &str = "reachshell: the host failed and ended the session\n";

impl Refusal {
    fn of(error: &RunError) -> Self {
        match error {
            RunError::ShellNotFound(_) => Self::ShellNotFound,
            RunError::ShellOutOfReach(_) => Self::ShellOutOfReach,
            RunError::NulByte => Self::NulByte,
            RunError::TooLong => Self::TooLong,
            RunError::Spawn(_) | RunError::Closed | RunError::Io(_) | RunError::CommandFiles(_) => {
                Self::NotStarted
            }
        }
    }
}

/// Reads the payload of an `exec` request.
pub(crate) fn parse_header(payload: &[u8]) -> Result<transfer::Request, Refusal> {
    parse_request(payload).map_err(|error| match error {
        HeaderError::BadPath => Refusal::BadPath,
        HeaderError::TooLarge => Refusal::FileTooLarge,
        HeaderError::TooLong
        | HeaderError::NotJson
        | HeaderError::UnknownOp
        | HeaderError::Malformed
        | HeaderError::BadSeq
        | HeaderError::BadTimeout => Refusal::BadHeader,
    })
}

/// Refuses a channel's request from inside the SSH handler: the reason, exit
/// status 125, and the channel is closed.
pub(crate) fn refuse_now(
    session: &mut Session,
    channel: ChannelId,
    refusal: Refusal,
) -> Result<(), russh::Error> {
    tracing::info!(?refusal, "request refused");
    session.extended_data(channel, STDERR, refusal.message())?;
    session.exit_status_request(channel, u32::from(EXIT_REACHSHELL_ERROR))?;
    session.eof(channel)?;
    session.close(channel)
}

/// Why a command's task ends the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// A record could not be written.
    Audit,
    /// The front end did not take an event.
    FrontEnd,
    /// The helper took nothing of what was meant for it.
    HelperStalled,
    /// The task of a request panicked.
    Panicked,
}

/// Counts a command's task for as long as it exists, and notices if it is lost.
struct LiveTask(Arc<AtomicUsize>, Failed);

impl LiveTask {
    fn new(count: Arc<AtomicUsize>, failed: Failed) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count, failed)
    }
}

impl Drop for LiveTask {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
        if std::thread::panicking() {
            self.1.set(None);
        }
    }
}

/// What every command, transfer and request for information of one session
/// shares.
#[derive(Clone)]
pub(crate) struct Commands {
    pub(crate) runner: Arc<Runner>,
    pub(crate) log: Arc<AuditLog>,
    pub(crate) events: mpsc::Sender<HostEvent>,
    pub(crate) backlog: Backlog,
    pub(crate) handle: Handle,
    pub(crate) channels: Channels,
    /// True once the session is ending: nothing more is sent to the helper then,
    /// but for the notice of a fault.
    pub(crate) ending: watch::Receiver<bool>,
    /// Whether this program has elevated privileges.
    pub(crate) elevated: bool,
    /// Holds the first fault; later ones add nothing.
    pub(crate) fault: mpsc::Sender<Fault>,
    /// The tasks that exist.
    pub(crate) live: Arc<AtomicUsize>,
    pub(crate) planted: Planted,
    pub(crate) failed: Failed,
}

/// A piece of output on its way to the helper.
pub(crate) type Piece = (bool, Bytes);

pub(crate) async fn send(handle: &Handle, channel: ChannelId, (stderr, bytes): Piece) -> bool {
    if stderr {
        handle.extended_data(channel, STDERR, bytes).await.is_ok()
    } else {
        handle.data(channel, bytes).await.is_ok()
    }
}

/// The helper's end of one channel.
///
/// Every send waits for the SSH connection, which takes nothing from its queue
/// while the output of any channel waits for the helper. So each one here ends
/// without the helper too: with the channel, with the session, or once the
/// connection has stopped moving (see [`crate::progress`]). What the helper was
/// to get is delivered or the session ends; a command is never left without its
/// end while the connection stays.
pub(crate) struct Wire {
    pub(crate) handle: Handle,
    pub(crate) channel: ChannelId,
    pub(crate) progress: Progress,
    pub(crate) ending: watch::Receiver<bool>,
    pub(crate) cancelled: watch::Receiver<bool>,
    /// Set once nothing more can or should reach the helper.
    pub(crate) gone: bool,
}

/// What a send of output came to.
enum Streamed {
    /// Taken, or there is nobody to take it.
    Done,
    /// Not taken before the command ended.
    Kept(Piece),
    /// The helper takes nothing: the session has to end.
    Stalled,
}

impl Wire {
    /// Output of a running command. It waits for the connection for as long as
    /// the command runs, the session lasts and the connection moves.
    async fn stream(&mut self, piece: Piece, has_run: &mut watch::Receiver<bool>) -> Streamed {
        if self.gone {
            return Streamed::Done;
        }
        let kept = piece.clone();
        tokio::select! {
            biased;
            _ = self.ending.wait_for(|&ending| ending) => self.gone = true,
            _ = has_run.wait_for(|&has_run| has_run) => return Streamed::Kept(kept),
            sent = self.progress.awaiting(send(&self.handle, self.channel, piece)) => {
                let Some(sent) = sent else {
                    self.gone = true;
                    return Streamed::Stalled;
                };
                self.gone = !sent;
            }
        }
        Streamed::Done
    }

    /// What is left of the output, the exit status, end of output, close. False
    /// if the helper takes nothing, so that the session has to end. Gives up
    /// without that when the helper closes the channel.
    ///
    /// Without `faulted` it also gives up as soon as the session is ending. With
    /// it, this command has made the session end and the helper is told why,
    /// within [`HELPER_NOTICE_TIMEOUT`].
    async fn finish(mut self, rest: Vec<Piece>, status: u32, faulted: bool) -> bool {
        if self.gone {
            return true;
        }
        let (handle, channel) = (&self.handle, self.channel);
        let progress = (!faulted).then_some(&self.progress);
        let all = async {
            for piece in rest {
                step(progress, send(handle, channel, piece)).await?;
            }
            step(progress, async {
                handle.exit_status_request(channel, status).await.is_ok()
            })
            .await?;
            step(progress, async { handle.eof(channel).await.is_ok() }).await?;
            if progress.is_some() {
                // The connection takes a message only once it has sent all the
                // output before it. Empty data puts nothing on the wire, and
                // when the queue has taken as many as it holds, the end of
                // output has left it: everything up to it is on its way.
                for _ in 0..HANDLE_QUEUE {
                    step(progress, send(handle, channel, (false, Bytes::new()))).await?;
                }
            }
            step(progress, async { handle.close(channel).await.is_ok() }).await
        };
        tokio::select! {
            biased;
            _ = self.ending.wait_for(|&ending| ending), if !faulted => true,
            // The sender is dropped with the channel.
            () = async { while self.cancelled.changed().await.is_ok() {} } => true,
            ended = async {
                if faulted {
                    // The session is ending whether or not this arrives.
                    let _ = timeout(HELPER_NOTICE_TIMEOUT, all).await;
                    Ok(())
                } else {
                    all.await
                }
            } => ended != Err(Undelivered::Stalled),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Undelivered {
    /// The connection is gone.
    Closed,
    Stalled,
}

/// One send of the end of a command, watched for progress if `progress` is given.
async fn step(
    progress: Option<&Progress>,
    send: impl Future<Output = bool>,
) -> Result<(), Undelivered> {
    let sent = match progress {
        Some(progress) => progress.awaiting(send).await.ok_or(Undelivered::Stalled)?,
        None => send.await,
    };
    if sent {
        Ok(())
    } else {
        Err(Undelivered::Closed)
    }
}

/// The output of a command as it passes: hashed for the audit log, shown in the
/// live view as far as there is room.
struct Output {
    seq: u64,
    stdout: OutputDigest,
    stderr: OutputDigest,
    /// Whether standard error has begun a line and not ended it.
    in_a_line: bool,
    skipped: u64,
}

impl Output {
    fn new(seq: u64) -> Self {
        Self {
            seq,
            stdout: OutputDigest::new(),
            stderr: OutputDigest::new(),
            in_a_line: false,
            skipped: 0,
        }
    }

    /// The one place output passes on its way to the three of them: the caller
    /// hands the same piece on to the helper.
    fn pass(&mut self, (stderr, bytes): &Piece, commands: &Commands) {
        if *stderr {
            self.stderr.update(bytes);
            self.in_a_line = bytes.last().map_or(self.in_a_line, |&last| last != b'\n');
        } else {
            self.stdout.update(bytes);
        }
        let shown = commands.events.capacity() > OUTPUT_EVENT_RESERVE
            && commands.backlog.try_send(
                &commands.events,
                HostEvent::CommandOutput {
                    seq: self.seq,
                    stderr: *stderr,
                    bytes: bytes.clone(),
                },
            );
        if !shown {
            self.skipped = self.skipped.saturating_add(bytes.len() as u64);
        }
    }

    fn record(self, exit: Exit) -> (Record, u64) {
        let (stdout_sha256, stdout, stdout_cut) = self.stdout.finish();
        let (stderr_sha256, stderr, stderr_cut) = self.stderr.finish();
        let record = Record::CommandFinished {
            seq: self.seq,
            exit,
            stdout_sha256,
            stderr_sha256,
            stdout,
            stderr,
            truncated: stdout_cut || stderr_cut,
        };
        (record, self.skipped)
    }
}

/// What is in the audit log with a start and without an end. It is kept outside of
/// the work of the request, so that a panic in there leaves it.
#[derive(Default)]
pub(crate) struct Open {
    /// Whether the live view has the start.
    pub(crate) shown: bool,
    command: Option<Output>,
    pub(crate) transfer: Option<Moving>,
}

impl Open {
    /// Which request it is, in the words of the audit log.
    fn under(&self) -> Option<String> {
        let command = self
            .command
            .as_ref()
            .map(|of| format!("command {}", of.seq));
        command.or_else(|| Some(format!("transfer {}", self.transfer.as_ref()?.seq)))
    }
}

/// A transfer that is under way.
pub(crate) struct Moving {
    pub(crate) seq: u64,
    pub(crate) moved: Moved,
}

/// The reason of a refusal, as the helper reads it on standard error.
pub(crate) fn reason(refusal: Refusal) -> Piece {
    (true, Bytes::from_static(refusal.message().as_bytes()))
}

impl Commands {
    pub(crate) fn fault(&self, fault: Fault) {
        // Full means a fault is already on its way.
        let _ = self.fault.try_send(fault);
    }

    /// Waits for the front end to take an event that must not be lost.
    pub(crate) async fn tell(&self, event: HostEvent) -> bool {
        timeout(EVENT_SEND_TIMEOUT, self.backlog.send(&self.events, event))
            .await
            .unwrap_or(false)
    }

    /// The task of a request, counted from here to its end.
    pub(crate) fn task(self, request: Request) -> impl Future<Output = ()> + Send + 'static {
        let live = LiveTask::new(self.live.clone(), self.failed.clone());
        async move {
            let _live = live;
            self.planted.here(PanicAt::Outside);
            self.look_after(request).await;
        }
    }

    /// Does what the request asks for, to its end. Dropping the future kills a
    /// command and ends a transfer. A panic ends the session.
    async fn look_after(&self, request: Request) {
        // Only an approved connection can make a request.
        let Request {
            approval: _approval,
            channel,
            work,
            cancelled,
            permit,
        } = request;
        let wire = || Wire {
            handle: self.handle.clone(),
            channel,
            progress: self.channels.progress.clone(),
            ending: self.ending.clone(),
            cancelled: cancelled.clone(),
            gone: false,
        };
        let mut open = Open::default();
        let run = self.run(work, &mut open, wire(), permit.clone());
        if caught_for(&self.runner, run).await.is_err() {
            self.panicked(open, wire(), permit).await;
        }
    }

    /// The end of a request whose work panicked. The kill comes first, and the
    /// session ends whatever becomes of the rest.
    async fn panicked(&self, mut open: Open, wire: Wire, permit: Arc<OwnedSemaphorePermit>) {
        self.runner.kill_all();
        self.failed.set(open.under());
        self.fault(Fault::Panicked);
        tracing::error!("the task of a request panicked, the session ends");
        let mut status = EXIT_REACHSHELL_ERROR;
        let mut rest = Vec::new();
        if let Some(output) = &mut open.command {
            if output.in_a_line {
                output.pass(&(true, Bytes::from_static(b"\n")), self);
            }
            let line = Bytes::from_static(HOST_FAILED.as_bytes());
            output.pass(&(true, line), self);
            // Whether it is recorded and shown changes nothing here.
            self.command_finished(&mut open, Exit::Killed).await;
        } else if open.transfer.is_some() {
            // The nearest that the log and the helper know.
            let failure = Failure::Io;
            rest.push(failed(failure));
            status = EXIT_TRANSFER_FAILED;
            self.transfer_finished(&mut open, TransferResult::Failed(failure))
                .await;
        }
        self.end(wire, rest, status.into(), true, permit).await;
    }

    async fn run(
        &self,
        work: Work,
        open: &mut Open,
        wire: Wire,
        permit: Arc<OwnedSemaphorePermit>,
    ) {
        self.planted.here(PanicAt::Begin);
        match work {
            Work::Command { header, text } => self.command(header, text, open, wire, permit).await,
            Work::Transfer(transfer) => self.transfer(transfer, open, wire, permit).await,
            Work::Info(header) => self.inform(header, wire, permit).await,
        }
    }

    async fn command(
        &self,
        header: ExecHeader,
        text: oneshot::Receiver<Vec<u8>>,
        open: &mut Open,
        mut wire: Wire,
        permit: Arc<OwnedSemaphorePermit>,
    ) {
        let channel = wire.channel;
        let mut ending = self.ending.clone();
        let received = tokio::select! {
            biased;
            _ = ending.wait_for(|&ending| ending) => return,
            // Closed or signalled before the text was complete.
            _ = wire.cancelled.wait_for(|&signalled| signalled) => Err(None),
            received = timeout(COMMAND_TEXT_TIMEOUT, text) => match received {
                Ok(Ok(text)) => Ok(text),
                Ok(Err(_)) => Err(None),
                Err(_) => Err(Some(Refusal::TextTimedOut)),
            },
        };
        let text =
            received.and_then(|bytes| String::from_utf8(bytes).map_err(|_| Some(Refusal::NotUtf8)));
        let ready = match (text, header.shell) {
            (Ok(text), Some(shell)) => Ok((text, shell)),
            // That is looked up on the disk, which can stand still.
            (Ok(text), None) => tokio::select! {
                biased;
                _ = ending.wait_for(|&ending| ending) => return,
                found = on_disk(|| Ok(Runner::default_shell())) => {
                    found.map(|shell| (text, shell)).map_err(|_| Some(Refusal::NotStarted))
                }
            },
            (Err(refusal), _) => Err(refusal),
        };
        let (text, shell) = match ready {
            Ok(ready) => ready,
            Err(refusal) => {
                // A channel that is gone was closed by the helper, or refused
                // and counted by the SSH handler.
                if self.channels.holds(channel) {
                    self.channels.refused();
                }
                if let Some(refusal) = refusal {
                    tracing::info!(?refusal, "command refused");
                }
                let rest = refusal.map(reason).into_iter().collect();
                return self
                    .end(wire, rest, EXIT_REACHSHELL_ERROR.into(), false, permit)
                    .await;
            }
        };

        let seq = header.seq;
        // Audit first: without this record nothing is started.
        if self.log.append(started(seq, shell, &text)).await.is_err() {
            tracing::error!(seq, "command not run: the audit log cannot be written");
            self.fault(Fault::Audit);
            let rest = vec![reason(Refusal::AuditFailed)];
            return self
                .end(wire, rest, EXIT_REACHSHELL_ERROR.into(), true, permit)
                .await;
        }
        let output = open.command.insert(Output::new(seq));
        open.shown = self
            .tell(HostEvent::CommandStarted {
                seq,
                shell,
                text: text.clone(),
            })
            .await;

        let (exit, rest) = if open.shown {
            tracing::info!(seq, %shell, "command");
            let spec = CommandSpec {
                seq,
                shell: Some(shell),
                text,
                timeout: Duration::from_secs(header.timeout_secs.into()),
            };
            self.execute(spec, output, &mut wire).await
        } else {
            // No live view, so nothing runs.
            self.fault(Fault::FrontEnd);
            let rest = vec![self.note(output, Refusal::NoLiveView)];
            (Exit::Code(EXIT_REACHSHELL_ERROR.into()), rest)
        };

        let told = self.command_finished(open, exit.clone()).await;
        let status = match exit {
            // As the protocol has it: the bits of the code.
            Exit::Code(code) => code as u32,
            Exit::TimedOut => EXIT_TIMED_OUT.into(),
            Exit::Killed => EXIT_REACHSHELL_ERROR.into(),
        };
        self.end(wire, rest, status, !told, permit).await;
    }

    /// The end of the command that is open, if one is: the record, then the event.
    /// False if one of them was not taken, which ends the session.
    async fn command_finished(&self, open: &mut Open, exit: Exit) -> bool {
        let Some(output) = open.command.take() else {
            return true;
        };
        let seq = output.seq;
        let (record, output_skipped) = output.record(exit.clone());
        if output_skipped > 0 {
            tracing::warn!(seq, output_skipped, "the live view skipped output");
        }
        let event = HostEvent::CommandFinished {
            seq,
            exit,
            output_skipped,
        };
        self.finished(record, event, open.shown).await
    }

    /// Writes the record of an end and then tells the front end, if that has the
    /// start. False if it is not recorded or not shown, which ends the session.
    pub(crate) async fn finished(&self, record: Record, event: HostEvent, shown: bool) -> bool {
        let recorded = self.log.append(record).await.is_ok();
        if !recorded {
            self.fault(Fault::Audit);
        }
        let told = shown && self.tell(event).await;
        if shown && !told {
            self.fault(Fault::FrontEnd);
        }
        recorded && told
    }

    /// Ends the channel and then gives up its place. The place is held for as
    /// long as this waits for the connection, which bounds the tasks. The close
    /// is the last thing queued and the place is free in the same step, before
    /// the helper can have seen it.
    pub(crate) async fn end(
        &self,
        wire: Wire,
        rest: Vec<Piece>,
        status: u32,
        faulted: bool,
        permit: Arc<OwnedSemaphorePermit>,
    ) {
        let channel = wire.channel;
        if !wire.finish(rest, status, faulted).await {
            tracing::warn!("the helper did not take the end of a channel, the session ends");
            self.fault(Fault::HelperStalled);
        }
        self.channels.remove(channel);
        drop(permit);
    }

    /// The reason of a refusal as part of the command's output, so that the
    /// audit log and the live view have what the helper gets.
    fn note(&self, output: &mut Output, refusal: Refusal) -> Piece {
        tracing::info!(?refusal, "command not run");
        let piece = reason(refusal);
        output.pass(&piece, self);
        piece
    }

    /// Runs the command. Returns how it ended and the output the connection has
    /// not taken yet.
    async fn execute(
        &self,
        spec: CommandSpec,
        output: &mut Output,
        wire: &mut Wire,
    ) -> (Exit, Vec<Piece>) {
        let (out, mut chunks) = mpsc::channel(CHUNK_QUEUE);
        let mut stop = wire.cancelled.clone();
        let (ran, mut has_run) = watch::channel(false);
        let run = async {
            let ended = tokio::select! {
                biased;
                // Signalled or closed. Dropping the run kills the command.
                _ = stop.wait_for(|&signalled| signalled) => Ok(Exit::Killed),
                ended = self.runner.run(spec, out) => ended,
            };
            ran.send_replace(true);
            ended
        };
        let hand_on = async {
            // Bounded: once the command has ended, only what was queued follows.
            let mut rest = Vec::new();
            while let Some(chunk) = chunks.recv().await {
                let piece = match chunk {
                    Chunk::Stdout(bytes) => (false, bytes),
                    Chunk::Stderr(bytes) => (true, bytes),
                };
                output.pass(&piece, self);
                self.planted.here(PanicAt::Work);
                match wire.stream(piece, &mut has_run).await {
                    Streamed::Done => {}
                    Streamed::Kept(piece) => rest.push(piece),
                    Streamed::Stalled => {
                        tracing::warn!("the helper takes no output, the session ends");
                        self.fault(Fault::HelperStalled);
                    }
                }
            }
            rest
        };
        let (ended, mut rest) = tokio::join!(run, hand_on);
        let exit = match ended {
            Ok(exit) => exit,
            // The session is ending.
            Err(RunError::Closed) => Exit::Killed,
            Err(error) => {
                self.channels.refused();
                rest.push(self.note(output, Refusal::of(&error)));
                Exit::Code(EXIT_REACHSHELL_ERROR.into())
            }
        };
        if matches!(exit, Exit::TimedOut | Exit::Killed) {
            rest.clear();
        }
        (exit, rest)
    }
}

fn started(seq: u64, shell: Shell, text: &str) -> Record {
    Record::CommandStarted {
        seq,
        shell: shell.to_string(),
        text: text.to_owned(),
        text_sha256: HEXLOWER.encode(&Sha256::digest(text.as_bytes())),
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::limits::{MAX_EXEC_HEADER_LEN, MAX_REFUSAL_LEN};

    use super::*;

    #[test]
    fn the_header_is_exactly_one_shape() {
        let accepted = [
            (r#"{"seq":1,"shell":null,"timeout_secs":1}"#, None),
            (
                r#"{"seq":18446744073709551615,"shell":"sh","timeout_secs":86400}"#,
                Some(Shell::Sh),
            ),
            (
                r#"{"timeout_secs":5, "shell":"powershell", "seq":2}"#,
                Some(Shell::Powershell),
            ),
        ];
        for (payload, shell) in accepted {
            match parse_header(payload.as_bytes()) {
                Ok(transfer::Request::Command(header)) => {
                    assert_eq!(header.shell, shell, "{payload}");
                }
                other => panic!("{payload}: {other:?}"),
            }
        }

        let ok = r#"{"seq":1,"shell":null,"timeout_secs":5}"#;
        let padded = |length: usize| format!("{ok:<length$}");
        assert!(parse_header(padded(MAX_EXEC_HEADER_LEN).as_bytes()).is_ok());
        let too_long = padded(MAX_EXEC_HEADER_LEN + 1);
        let refused: [&[u8]; 18] = [
            b"",
            b"{}",
            b"id",
            br#"[1,null,5]"#,
            br#" {"seq":1,"shell":null,"timeout_secs":5}"#,
            br#"{"seq":1,"shell":null,"timeout_secs":5} x"#,
            br#"{"seq":1,"shell":null,"timeout_secs":5,"cwd":"/"}"#,
            br#"{"seq":1,"seq":2,"shell":null,"timeout_secs":5}"#,
            br#"{"seq":1,"timeout_secs":5}"#,
            br#"{"seq":1,"shell":null}"#,
            br#"{"shell":null,"timeout_secs":5}"#,
            br#"{"seq":0,"shell":null,"timeout_secs":5}"#,
            br#"{"seq":1,"shell":null,"timeout_secs":0}"#,
            br#"{"seq":1,"shell":null,"timeout_secs":86401}"#,
            br#"{"seq":1.0,"shell":null,"timeout_secs":5}"#,
            br#"{"seq":1,"shell":"zsh","timeout_secs":5}"#,
            b"{\"seq\":1,\"shell\":null,\"timeout_secs\":5,\xff}",
            too_long.as_bytes(),
        ];
        for payload in refused {
            assert_eq!(
                parse_header(payload),
                Err(Refusal::BadHeader),
                "{:?}",
                String::from_utf8_lossy(payload)
            );
        }
    }

    /// `reach_audit::compare` knows a refusal by this form.
    #[test]
    fn a_refusal_is_one_short_line_of_the_program() {
        for refusal in Refusal::ALL {
            let said = refusal.message();
            assert!(said.starts_with("reachshell: "), "{said:?}");
            assert_eq!(said.find('\n'), Some(said.len() - 1), "{said:?}");
            assert!(said.len() <= MAX_REFUSAL_LEN, "{said:?}");
        }
    }

    #[test]
    fn what_is_wrong_with_a_transfer_is_said() {
        for (payload, refusal) in [
            (r#"{"op":"pull","seq":1,"path":""}"#, Refusal::BadPath),
            (
                r#"{"op":"pull","seq":1,"path":"a\u0000"}"#,
                Refusal::BadPath,
            ),
            (
                r#"{"op":"push","seq":1,"path":"a","size":536870913,"force":false}"#,
                Refusal::FileTooLarge,
            ),
            (r#"{"op":"pull","seq":0,"path":"a"}"#, Refusal::BadHeader),
            (r#"{"op":"sftp","seq":1}"#, Refusal::BadHeader),
        ] {
            assert_eq!(parse_header(payload.as_bytes()), Err(refusal), "{payload}");
        }
    }
}
