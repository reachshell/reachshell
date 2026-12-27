//! One command of a session: from its header to its exit status.
//!
//! # The order that matters
//!
//! The command is written to the audit log before anything is started, and a
//! log that cannot be written ends the session without starting it. From then
//! on every piece of output passes one place, which gives it to the digest of
//! the audit log, to the live view and to the helper, so that they cannot
//! diverge. The record of the end is on disk before the helper learns the exit
//! status.
//!
//! # Who waits for whom
//!
//! The helper holds the command back: the next piece of output is taken only
//! once the SSH connection has taken the one before. The front end does not:
//! output it has no room for is left out of the live view and counted.
//!
//! The command text goes to the audit log and the live view, never to the
//! diagnostic log, and nothing the helper sent is quoted back to it.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use data_encoding::HEXLOWER;
use reach_audit::{Exit, OutputDigest, Record};
use reach_proto::exec::{ExecHeader, Shell};
use reach_proto::limits::{
    COMMAND_TEXT_TIMEOUT, EVENT_SEND_TIMEOUT, EXIT_REACHSHELL_ERROR, EXIT_TIMED_OUT,
    MAX_COMMAND_TIMEOUT, MAX_EXEC_HEADER_LEN, OUTPUT_EVENT_RESERVE,
};
use russh::ChannelId;
use russh::server::{Handle, Session};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

use crate::audit::AuditLog;
use crate::channels::{Channels, Request};
use crate::events::HostEvent;
use crate::runner::{Chunk, CommandSpec, RunError, Runner};

/// The extended data type of standard error (RFC 4254).
const STDERR: u32 = 1;

/// Pieces of output between the runner and the place that hands them on.
const CHUNK_QUEUE: usize = 4;

/// Why a command was not run. The helper reads the text on standard error;
/// every one is fixed here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    BadHeader,
    OldNumber,
    TextTooEarly,
    TooLong,
    TextTimedOut,
    NotUtf8,
    AuditFailed,
    NulByte,
    ShellNotFound,
    NotStarted,
    NoLiveView,
    Busy,
}

impl Refusal {
    fn message(self) -> &'static str {
        match self {
            Self::BadHeader => "reachshell: the command request is not valid\n",
            Self::OldNumber => {
                "reachshell: the command number must be higher than the one before\n"
            }
            Self::TextTooEarly => "reachshell: command text came before its request\n",
            Self::TooLong => "reachshell: the command is too long\n",
            Self::TextTimedOut => "reachshell: the command text did not arrive in time\n",
            Self::NotUtf8 => "reachshell: the command text is not UTF-8\n",
            Self::AuditFailed => "reachshell: the host cannot write its audit log\n",
            Self::NulByte => "reachshell: the command contains a NUL byte\n",
            Self::ShellNotFound => "reachshell: that shell is not available on the host\n",
            Self::NotStarted => "reachshell: the host could not run the command\n",
            Self::NoLiveView => "reachshell: the host cannot show the command\n",
            Self::Busy => "reachshell: too many commands at once\n",
        }
    }

    fn of(error: &RunError) -> Self {
        match error {
            RunError::ShellNotFound(_) => Self::ShellNotFound,
            RunError::NulByte => Self::NulByte,
            RunError::TooLong => Self::TooLong,
            RunError::Spawn(_) | RunError::Closed | RunError::Io(_) => Self::NotStarted,
        }
    }
}

/// Reads the payload of an `exec` request: exactly an [`ExecHeader`] as a JSON
/// object, with a number of 1 or more and a timeout within its range.
pub(crate) fn parse_header(payload: &[u8]) -> Result<ExecHeader, Refusal> {
    // The length first: nothing longer is looked at.
    if payload.len() > MAX_EXEC_HEADER_LEN {
        return Err(Refusal::BadHeader);
    }
    // serde would also take the fields as a JSON array.
    if payload.first() != Some(&b'{') {
        return Err(Refusal::BadHeader);
    }
    let header: ExecHeader = serde_json::from_slice(payload).map_err(|_| Refusal::BadHeader)?;
    let longest = MAX_COMMAND_TIMEOUT.as_secs();
    if header.seq == 0 || header.timeout_secs == 0 || u64::from(header.timeout_secs) > longest {
        return Err(Refusal::BadHeader);
    }
    Ok(header)
}

/// Refuses a channel's command from inside the SSH handler: the reason, exit
/// status 125, and the channel is closed.
pub(crate) fn refuse_now(
    session: &mut Session,
    channel: ChannelId,
    refusal: Refusal,
) -> Result<(), russh::Error> {
    tracing::info!(?refusal, "command refused");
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
}

/// What every command of one session shares.
#[derive(Clone)]
pub(crate) struct Commands {
    pub(crate) runner: Arc<Runner>,
    pub(crate) log: Arc<AuditLog>,
    pub(crate) events: mpsc::Sender<HostEvent>,
    pub(crate) handle: Handle,
    pub(crate) channels: Channels,
    /// True once the session is ending: nothing is sent to the helper then.
    pub(crate) ending: watch::Receiver<bool>,
    /// Holds the first fault; later ones add nothing.
    pub(crate) fault: mpsc::Sender<Fault>,
}

/// The helper's end of one channel.
struct Wire {
    handle: Handle,
    channel: ChannelId,
    ending: watch::Receiver<bool>,
    /// Set once nothing more can or should reach the helper.
    gone: bool,
}

impl Wire {
    /// Waits for the connection to take `send`, unless the session ends.
    /// The sender of `ending` going away ends the wait too.
    async fn deliver<T, E>(
        ending: &mut watch::Receiver<bool>,
        send: impl Future<Output = Result<T, E>>,
    ) -> bool {
        tokio::select! {
            biased;
            _ = ending.wait_for(|&ending| ending) => false,
            sent = send => sent.is_ok(),
        }
    }

    async fn output(&mut self, stderr: bool, bytes: Bytes, cancelled: &mut watch::Receiver<()>) {
        if self.gone {
            return;
        }
        let (handle, channel) = (self.handle.clone(), self.channel);
        let send = async move {
            if stderr {
                handle.extended_data(channel, STDERR, bytes).await
            } else {
                handle.data(channel, bytes).await
            }
        };
        tokio::select! {
            biased;
            // The command is being killed: what is left of its output is not
            // worth waiting for.
            _ = cancelled.changed() => {}
            delivered = Self::deliver(&mut self.ending, send) => self.gone = !delivered,
        }
    }

    /// Exit status, end of output, close. The channel's place is given up
    /// first, so that the helper finds it free once it sees the close.
    async fn finish(mut self, status: u32, channels: &Channels, permit: impl Sized) {
        channels.remove(self.channel);
        drop(permit);
        if self.gone {
            return;
        }
        let (handle, channel) = (self.handle, self.channel);
        let send = async move {
            handle.exit_status_request(channel, status).await?;
            handle.eof(channel).await?;
            handle.close(channel).await
        };
        Self::deliver(&mut self.ending, send).await;
    }
}

/// The output of a command as it passes: hashed for the audit log, shown in the
/// live view as far as there is room.
struct Output {
    seq: u64,
    stdout: OutputDigest,
    stderr: OutputDigest,
    skipped: u64,
}

impl Output {
    fn new(seq: u64) -> Self {
        Self {
            seq,
            stdout: OutputDigest::new(),
            stderr: OutputDigest::new(),
            skipped: 0,
        }
    }

    /// The one place output passes on its way to the three of them.
    async fn pass(
        &mut self,
        stderr: bool,
        bytes: Bytes,
        events: &mpsc::Sender<HostEvent>,
        wire: &mut Wire,
        cancelled: &mut watch::Receiver<()>,
    ) {
        if stderr {
            self.stderr.update(&bytes);
        } else {
            self.stdout.update(&bytes);
        }
        let shown = events.capacity() > OUTPUT_EVENT_RESERVE
            && events
                .try_send(HostEvent::CommandOutput {
                    seq: self.seq,
                    stderr,
                    bytes: bytes.clone(),
                })
                .is_ok();
        if !shown {
            self.skipped = self.skipped.saturating_add(bytes.len() as u64);
        }
        wire.output(stderr, bytes, cancelled).await;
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

impl Commands {
    fn fault(&self, fault: Fault) {
        // Full means a fault is already on its way.
        let _ = self.fault.try_send(fault);
    }

    /// Waits for the front end to take an event that must not be lost.
    async fn tell(&self, event: HostEvent) -> bool {
        self.events
            .send_timeout(event, EVENT_SEND_TIMEOUT)
            .await
            .is_ok()
    }

    /// Runs one command to its end. Dropping the future kills the command.
    pub(crate) async fn run(self, request: Request) {
        // Only an approved connection can make a request.
        let Request {
            approval: _approval,
            channel,
            header,
            text,
            mut cancelled,
            permit,
        } = request;
        let mut wire = Wire {
            handle: self.handle.clone(),
            channel,
            ending: self.ending.clone(),
            gone: false,
        };
        let mut ending = self.ending.clone();
        let received = tokio::select! {
            biased;
            _ = ending.wait_for(|&ending| ending) => return,
            // Closed or signalled before the text was complete.
            _ = cancelled.changed() => Err(None),
            received = timeout(COMMAND_TEXT_TIMEOUT, text) => match received {
                Ok(Ok(text)) => Ok(text),
                Ok(Err(_)) => Err(None),
                Err(_) => Err(Some(Refusal::TextTimedOut)),
            },
        };
        let text =
            received.and_then(|bytes| String::from_utf8(bytes).map_err(|_| Some(Refusal::NotUtf8)));
        let text = match text {
            Ok(text) => text,
            Err(refusal) => {
                if let Some(refusal) = refusal {
                    self.say(&mut wire, refusal, &mut cancelled).await;
                }
                return self
                    .finish(wire, Exit::Code(EXIT_REACHSHELL_ERROR.into()), permit)
                    .await;
            }
        };

        let seq = header.seq;
        let shell = header.shell.unwrap_or_else(Runner::default_shell);
        // Audit first: without this record nothing is started.
        if self.log.append(started(seq, shell, &text)).await.is_err() {
            tracing::error!(seq, "command not run: the audit log cannot be written");
            self.say(&mut wire, Refusal::AuditFailed, &mut cancelled)
                .await;
            self.finish(wire, Exit::Code(EXIT_REACHSHELL_ERROR.into()), permit)
                .await;
            return self.fault(Fault::Audit);
        }
        let shown = self
            .tell(HostEvent::CommandStarted {
                seq,
                shell,
                text: text.clone(),
            })
            .await;

        let mut output = Output::new(seq);
        let exit = if shown {
            tracing::info!(seq, %shell, "command");
            let spec = CommandSpec {
                seq,
                shell: Some(shell),
                text,
                timeout: Duration::from_secs(header.timeout_secs.into()),
            };
            self.execute(spec, &mut output, &mut wire, &mut cancelled)
                .await
        } else {
            // No live view, so nothing runs.
            self.note(&mut output, Refusal::NoLiveView, &mut wire, &mut cancelled)
                .await;
            Exit::Code(EXIT_REACHSHELL_ERROR.into())
        };

        let (record, output_skipped) = output.record(exit.clone());
        let recorded = self.log.append(record).await.is_ok();
        if output_skipped > 0 {
            tracing::warn!(seq, output_skipped, "the live view skipped output");
        }
        let told = shown
            && self
                .tell(HostEvent::CommandFinished {
                    seq,
                    exit: exit.clone(),
                    output_skipped,
                })
                .await;
        self.finish(wire, exit, permit).await;
        if !recorded {
            self.fault(Fault::Audit);
        } else if !told {
            self.fault(Fault::FrontEnd);
        }
    }

    async fn finish(&self, wire: Wire, exit: Exit, permit: impl Sized) {
        let status = match exit {
            // As the protocol has it: the bits of the code.
            Exit::Code(code) => code as u32,
            Exit::TimedOut => EXIT_TIMED_OUT.into(),
            Exit::Killed => EXIT_REACHSHELL_ERROR.into(),
        };
        wire.finish(status, &self.channels, permit).await;
    }

    /// The reason of a refusal before there is anything to record.
    async fn say(&self, wire: &mut Wire, refusal: Refusal, cancelled: &mut watch::Receiver<()>) {
        tracing::info!(?refusal, "command refused");
        wire.output(
            true,
            Bytes::from_static(refusal.message().as_bytes()),
            cancelled,
        )
        .await;
    }

    /// The reason of a refusal as part of the command's output, so that the
    /// audit log and the live view have what the helper gets.
    async fn note(
        &self,
        output: &mut Output,
        refusal: Refusal,
        wire: &mut Wire,
        cancelled: &mut watch::Receiver<()>,
    ) {
        tracing::info!(?refusal, "command not run");
        let message = Bytes::from_static(refusal.message().as_bytes());
        output
            .pass(true, message, &self.events, wire, cancelled)
            .await;
    }

    async fn execute(
        &self,
        spec: CommandSpec,
        output: &mut Output,
        wire: &mut Wire,
        cancelled: &mut watch::Receiver<()>,
    ) -> Exit {
        let (out, mut chunks) = mpsc::channel(CHUNK_QUEUE);
        let mut stop = cancelled.clone();
        let run = async {
            tokio::select! {
                biased;
                // Dropping the run kills the command.
                _ = stop.changed() => Ok(Exit::Killed),
                ended = self.runner.run(spec, out) => ended,
            }
        };
        let hand_on = async {
            while let Some(chunk) = chunks.recv().await {
                let (stderr, bytes) = match chunk {
                    Chunk::Stdout(bytes) => (false, bytes),
                    Chunk::Stderr(bytes) => (true, bytes),
                };
                output
                    .pass(stderr, bytes, &self.events, wire, cancelled)
                    .await;
            }
        };
        let (ended, ()) = tokio::join!(run, hand_on);
        match ended {
            Ok(exit) => exit,
            // The session is ending.
            Err(RunError::Closed) => Exit::Killed,
            Err(error) => {
                self.note(output, Refusal::of(&error), wire, cancelled)
                    .await;
                Exit::Code(EXIT_REACHSHELL_ERROR.into())
            }
        }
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
            let header = parse_header(payload.as_bytes()).expect(payload);
            assert_eq!(header.shell, shell, "{payload}");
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
}
