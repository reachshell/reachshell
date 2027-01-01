//! What the host core tells its front end.

use std::path::PathBuf;
use std::sync::Arc;

use std::time::Duration;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::{Semaphore, mpsc};

use bytes::Bytes;
use reach_audit::{Exit, TransferResult};
use reach_proto::exec::Shell;
use reach_proto::ids::DeviceKeyFingerprint;
use reach_proto::transfer::Direction;
use zeroize::Zeroizing;

use crate::connector::ConnectorError;
use crate::invite_state::SpendReason;

/// One thing that happened, for the front end to show.
///
/// `Debug` leaves out the invite, everything a command said and the path of a
/// transfer.
pub enum HostEvent {
    /// Files of earlier commands, left by a host that was stopped hard, could
    /// not all be removed. Sent at most once, before anything else.
    LeftoversRemain {
        /// The directory they are in.
        directory: PathBuf,
        /// The first entry of it that stays, or the directory itself. A command
        /// can have chosen the name.
        entry: PathBuf,
        /// What was in the way: a fixed text, or one of the operating system.
        reason: String,
    },
    /// The file system of the command files cannot lock files, so that what
    /// earlier hosts left is not cleared away. Sent instead of
    /// [`HostEvent::LeftoversRemain`].
    CleanUpUnavailable {
        /// The directory of the command files.
        directory: PathBuf,
    },
    /// The host is taking its place at the relay; the invite follows once it
    /// has it.
    RelayConnecting {
        /// The relay's host and port.
        relay: String,
    },
    /// The relay cannot be used at the moment; the host goes on trying. Sent
    /// when the reason changes, not for every attempt.
    RelayUnreachable {
        /// Why.
        error: ConnectorError,
    },
    /// The host has its place at the relay again, after
    /// [`HostEvent::RelayUnreachable`] and after the invite was shown.
    RelayRestored,
    /// The invite exists and can be handed to the helper.
    InviteReady {
        /// The invite text. A secret until it is spent; wiped on drop.
        invite: Zeroizing<String>,
        /// How long it stays usable.
        expires_in: Duration,
    },
    /// A helper signed in. The front end asks for the verification code and
    /// answers with exactly one [`Decision`](crate::Decision). It is not told
    /// the code, but `label` can spell it out.
    ApprovalRequested {
        /// What the helper calls itself. Untrusted, for display only, and only
        /// through `reach_text::shown_label`: the helper chooses the
        /// verification code too and can write it here, for the person to read
        /// off the screen. `shown_label` hides every digit of a label that has
        /// more than three; a code in words or look-alike letters still shows
        /// (threat 24).
        label: String,
        /// The device key it proved to hold.
        device: DeviceKeyFingerprint,
        /// Whether commands will run with elevated privileges.
        elevated: bool,
    },
    /// The host person approved.
    SessionActive {
        /// The audit log of this session, in
        /// [`HostConfig::audit_dir`](crate::HostConfig::audit_dir) as it was
        /// given: a relative path if that is one.
        /// None only from [`serve`](crate::serve), which keeps none.
        audit_log: Option<PathBuf>,
    },
    /// A command was received.
    CommandStarted {
        /// Number of the command.
        seq: u64,
        /// Shell that runs it.
        shell: Shell,
        /// The command text. Untrusted: it comes from the helper and may hold
        /// terminal control sequences. Display data, never instructions.
        text: String,
    },
    /// A command wrote something.
    CommandOutput {
        /// Number of the command.
        seq: u64,
        /// Whether this is standard error.
        stderr: bool,
        /// The bytes. Untrusted: whatever a program printed, which need not be
        /// text. Display data, never instructions.
        bytes: Bytes,
    },
    /// A command ended.
    CommandFinished {
        /// Number of the command.
        seq: u64,
        /// How it ended.
        exit: Exit,
        /// Bytes of its output that no [`HostEvent::CommandOutput`] carried,
        /// because the front end lagged. The live view shows that output was
        /// skipped; the helper got it and the audit log has it.
        output_skipped: u64,
    },
    /// A transfer was asked for; nothing of it has been read or written yet.
    TransferStarted {
        /// Number of the transfer.
        seq: u64,
        /// Which way the file goes.
        direction: Direction,
        /// The path on this computer, as the helper named it. Untrusted: it may
        /// hold terminal control sequences. Display data, never instructions.
        path: String,
        /// Bytes of content the helper stated; `None` for a file from this
        /// computer, which has not been opened yet.
        size: Option<u64>,
        /// Whether a file that is there is replaced.
        force: bool,
    },
    /// A transfer ended.
    TransferFinished {
        /// Number of the transfer.
        seq: u64,
        /// How it ended.
        result: TransferResult,
        /// Bytes of content. Of a failed transfer to this computer, those that
        /// were written until then, which are removed again; of a failed one
        /// from it, those that were handed to the connection, which is never
        /// less than what left.
        size: u64,
        /// Hash of those bytes, in lower-case hex.
        sha256: String,
    },
    /// The helper asked what this computer is. The answer follows; this says
    /// that it was asked for, not that it was given.
    InfoSent {
        /// Number of the request.
        seq: u64,
    },
    /// The relay will not take this host. [`HostEvent::InviteSpent`] follows.
    RelayFailed {
        /// Why.
        error: ConnectorError,
    },
    /// The approved session does not become active, because its audit log cannot
    /// be made. [`HostEvent::SessionEnded`] follows.
    AuditLogUnavailable {
        /// What the system says, without the name of the file.
        reason: String,
    },
    /// The connection is over. Sent exactly once for a connection that asked
    /// for approval; an open request is withdrawn by it.
    SessionEnded {
        /// Why.
        reason: EndReason,
    },
    /// The invite can no longer be used.
    ///
    /// From [`Host`](crate::Host) this is the last event, sent exactly once,
    /// after [`HostEvent::SessionEnded`] if there was one. From
    /// [`serve`](crate::serve) it is sent only when the approval gate spent the
    /// invite (refusal, wrong code, no answer), and
    /// [`HostEvent::SessionEnded`] follows.
    InviteSpent {
        /// Why.
        reason: SpendReason,
    },
}

/// Most bytes of command text, command output and paths that wait for the front
/// end.
pub const MAX_EVENT_BACKLOG_BYTES: usize = 16 * 1024 * 1024;

/// The bytes of the backlog an event takes while it waits.
fn weight(event: &HostEvent) -> usize {
    match event {
        HostEvent::CommandStarted { text, .. } => text.len(),
        HostEvent::CommandOutput { bytes, .. } => bytes.len(),
        HostEvent::TransferStarted { path, .. } => path.len(),
        _ => 0,
    }
}

/// The room left of [`MAX_EVENT_BACKLOG_BYTES`], shared by what sends events and
/// [`HostEvents`], which gives it back.
#[derive(Clone)]
pub(crate) struct Backlog(Arc<Semaphore>);

impl Default for Backlog {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(MAX_EVENT_BACKLOG_BYTES)))
    }
}

impl Backlog {
    /// Waits for room for the event, in bytes and in the channel. False if the
    /// front end is gone. The caller bounds the wait.
    pub(crate) async fn send(&self, events: &mpsc::Sender<HostEvent>, event: HostEvent) -> bool {
        let Ok(bytes) = u32::try_from(weight(&event)) else {
            return false;
        };
        let Ok(room) = self.0.acquire_many(bytes).await else {
            return false;
        };
        let sent = events.send(event).await.is_ok();
        if sent {
            room.forget();
        }
        sent
    }

    /// Sends the event only if there is room for it now.
    pub(crate) fn try_send(&self, events: &mpsc::Sender<HostEvent>, event: HostEvent) -> bool {
        let Ok(bytes) = u32::try_from(weight(&event)) else {
            return false;
        };
        let Ok(room) = self.0.try_acquire_many(bytes) else {
            return false;
        };
        let sent = events.try_send(event).is_ok();
        if sent {
            room.forget();
        }
        sent
    }
}

/// The events of a host, for its front end. What it has not taken yet is
/// bounded in number and, by [`MAX_EVENT_BACKLOG_BYTES`], in size.
pub struct HostEvents {
    received: mpsc::Receiver<HostEvent>,
    backlog: Backlog,
}

impl HostEvents {
    pub(crate) fn new(received: mpsc::Receiver<HostEvent>, backlog: Backlog) -> Self {
        Self { received, backlog }
    }

    /// The next event; `None` once the host has stopped and all are taken.
    /// Cancel safe.
    pub async fn recv(&mut self) -> Option<HostEvent> {
        let event = self.received.recv().await?;
        self.backlog.0.add_permits(weight(&event));
        Some(event)
    }

    /// The next event, if one is waiting.
    ///
    /// # Errors
    ///
    /// None is waiting, or none ever will be.
    pub fn try_recv(&mut self) -> Result<HostEvent, TryRecvError> {
        let event = self.received.try_recv()?;
        self.backlog.0.add_permits(weight(&event));
        Ok(event)
    }

    /// Takes no further events, which to the host is its front end stopping.
    pub fn close(&mut self) {
        self.received.close();
        self.backlog.0.close();
    }
}

impl std::fmt::Debug for HostEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // What is waiting stays out: it holds the invite, commands and output.
        f.debug_struct("HostEvents").finish_non_exhaustive()
    }
}

impl Drop for HostEvents {
    fn drop(&mut self) {
        self.close();
    }
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The host side refused or disconnected.
    HostDisconnected,
    /// The helper said goodbye.
    HelperDisconnected,
    /// The connection broke, stopped answering, or ended without a goodbye:
    /// the relay, the network, or a helper whose program went without one.
    ConnectionLost,
    /// The front end stopped taking events, so there is no live view.
    HostClosed,
    /// The audit log could not be written. Without it nothing runs.
    AuditFailed,
    /// The helper had more than
    /// [`MAX_REFUSED_COMMANDS`](reach_proto::limits::MAX_REFUSED_COMMANDS)
    /// commands refused.
    TooManyRefusals,
    /// The helper took nothing of what was meant for it for
    /// [`HELPER_SEND_TIMEOUT`](reach_proto::limits::HELPER_SEND_TIMEOUT), so a
    /// command's output or exit status could not be delivered.
    HelperStalled,
    /// The host itself failed: the task of a command, a transfer or a request for
    /// information panicked.
    HostFailed,
}

impl std::fmt::Debug for HostEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InviteReady { expires_in, .. } => f
                .debug_struct("InviteReady")
                .field("expires_in", expires_in)
                .finish_non_exhaustive(),
            Self::ApprovalRequested {
                label,
                device,
                elevated,
            } => f
                .debug_struct("ApprovalRequested")
                .field("label", label)
                .field("device", device)
                .field("elevated", elevated)
                .finish(),
            Self::SessionActive { audit_log } => f
                .debug_struct("SessionActive")
                .field("audit_log", audit_log)
                .finish(),
            Self::CommandStarted { seq, shell, .. } => f
                .debug_struct("CommandStarted")
                .field("seq", seq)
                .field("shell", shell)
                .finish_non_exhaustive(),
            Self::CommandOutput { seq, stderr, bytes } => f
                .debug_struct("CommandOutput")
                .field("seq", seq)
                .field("stderr", stderr)
                .field("len", &bytes.len())
                .finish_non_exhaustive(),
            Self::CommandFinished {
                seq,
                exit,
                output_skipped,
            } => f
                .debug_struct("CommandFinished")
                .field("seq", seq)
                .field("exit", exit)
                .field("output_skipped", output_skipped)
                .finish(),
            Self::TransferStarted {
                seq,
                direction,
                size,
                force,
                ..
            } => f
                .debug_struct("TransferStarted")
                .field("seq", seq)
                .field("direction", direction)
                .field("size", size)
                .field("force", force)
                .finish_non_exhaustive(),
            Self::TransferFinished {
                seq,
                result,
                size,
                sha256,
            } => f
                .debug_struct("TransferFinished")
                .field("seq", seq)
                .field("result", result)
                .field("size", size)
                .field("sha256", sha256)
                .finish(),
            Self::InfoSent { seq } => f.debug_struct("InfoSent").field("seq", seq).finish(),
            Self::LeftoversRemain {
                directory,
                entry,
                reason,
            } => f
                .debug_struct("LeftoversRemain")
                .field("directory", directory)
                .field("entry", entry)
                .field("reason", reason)
                .finish(),
            Self::CleanUpUnavailable { directory } => f
                .debug_struct("CleanUpUnavailable")
                .field("directory", directory)
                .finish(),
            Self::RelayConnecting { relay } => f
                .debug_struct("RelayConnecting")
                .field("relay", relay)
                .finish(),
            Self::RelayUnreachable { error } => f
                .debug_struct("RelayUnreachable")
                .field("error", error)
                .finish(),
            Self::RelayRestored => f.write_str("RelayRestored"),
            Self::RelayFailed { error } => {
                f.debug_struct("RelayFailed").field("error", error).finish()
            }
            Self::AuditLogUnavailable { reason } => f
                .debug_struct("AuditLogUnavailable")
                .field("reason", reason)
                .finish(),
            Self::SessionEnded { reason } => f
                .debug_struct("SessionEnded")
                .field("reason", reason)
                .finish(),
            Self::InviteSpent { reason } => f
                .debug_struct("InviteSpent")
                .field("reason", reason)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_takes_room_in_the_backlog() {
        let event = HostEvent::TransferStarted {
            seq: 1,
            direction: Direction::FromHost,
            path: "/a/path".to_owned(),
            size: None,
            force: false,
        };
        assert_eq!(weight(&event), 7);
    }

    #[test]
    fn output_takes_room_in_the_backlog() {
        let event = HostEvent::CommandOutput {
            seq: 1,
            stderr: false,
            bytes: Bytes::from_static(b"output"),
        };
        assert_eq!(weight(&event), 6);
    }

    /// The host learns at once that there is no live view any more, also while
    /// it waits for room in it.
    #[tokio::test(start_paused = true)]
    async fn a_front_end_that_stops_ends_the_wait_for_room() {
        for drops in [false, true] {
            let (sender, received) = mpsc::channel(2);
            let backlog = Backlog::default();
            let mut events = HostEvents::new(received, backlog.clone());
            let output = |length| HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: vec![0; length].into(),
            };
            let full = output(MAX_EVENT_BACKLOG_BYTES);
            assert!(backlog.send(&sender, full).await);
            let mut waiting = Box::pin(backlog.send(&sender, output(1)));
            let limit = Duration::from_secs(1);
            assert!(tokio::time::timeout(limit, &mut waiting).await.is_err());
            if drops {
                drop(events);
            } else {
                events.close();
            }
            let sent = tokio::time::timeout(limit, waiting).await;
            assert_eq!(sent, Ok(false));
        }
    }

    #[test]
    fn debug_leaves_out_secrets_and_command_data() {
        let events = [
            HostEvent::InviteReady {
                invite: Zeroizing::new("hunter2".to_owned()),
                expires_in: Duration::from_secs(1),
            },
            HostEvent::ApprovalRequested {
                label: "anna".to_owned(),
                device: DeviceKeyFingerprint([0; 32]),
                elevated: false,
            },
            HostEvent::CommandStarted {
                seq: 1,
                shell: Shell::Sh,
                text: "hunter2".to_owned(),
            },
            HostEvent::CommandOutput {
                seq: 1,
                stderr: false,
                bytes: Bytes::from_static(b"hunter2"),
            },
            HostEvent::TransferStarted {
                seq: 1,
                direction: Direction::ToHost,
                path: "hunter2".to_owned(),
                size: Some(1),
                force: false,
            },
        ];
        let names = [
            "InviteReady",
            "ApprovalRequested",
            "CommandStarted",
            "CommandOutput",
            "TransferStarted",
        ];
        for (event, name) in events.into_iter().zip(names) {
            let text = format!("{event:?}");
            assert!(!text.contains("hunter2"), "{name} shows it");
            assert!(text.starts_with(name), "{text}");
        }
    }

    #[test]
    fn debug_of_the_waiting_events_shows_none_of_them() {
        let (sender, received) = mpsc::channel(1);
        let sent = sender.try_send(HostEvent::CommandStarted {
            seq: 1,
            shell: Shell::Sh,
            text: "hunter2".to_owned(),
        });
        assert!(sent.is_ok());
        let events = HostEvents::new(received, Backlog::default());
        assert_eq!(format!("{events:?}"), "HostEvents { .. }");
    }
}
