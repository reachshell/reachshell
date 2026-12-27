//! What the host core tells its front end.

use std::time::Duration;

use bytes::Bytes;
use reach_audit::Exit;
use reach_proto::code::VerificationCode;
use reach_proto::exec::Shell;
use reach_proto::ids::DeviceKeyFingerprint;
use zeroize::Zeroizing;

use crate::connector::ConnectorError;
use crate::invite_state::SpendReason;

/// One thing that happened, for the front end to show.
///
/// `Debug` leaves out the invite, the candidates and everything a command said.
pub enum HostEvent {
    /// The invite exists and can be handed to the helper.
    InviteReady {
        /// The invite text. A secret until it is spent; wiped on drop.
        invite: Zeroizing<String>,
        /// How long it stays usable.
        expires_in: Duration,
    },
    /// A helper signed in. The front end shows the candidates and answers with
    /// exactly one [`Decision`](crate::Decision).
    ApprovalRequested {
        /// What the helper calls itself: untrusted, for display only.
        label: String,
        /// The device key it proved to hold.
        device: DeviceKeyFingerprint,
        /// The helper's verification code and two decoys, in random order.
        candidates: [VerificationCode; 3],
        /// Whether commands will run with elevated privileges.
        elevated: bool,
    },
    /// The host person approved.
    SessionActive,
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
    /// The relay will not take this host. [`HostEvent::InviteSpent`] follows.
    RelayFailed {
        /// Why.
        error: ConnectorError,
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

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The host side refused or disconnected.
    HostDisconnected,
    /// The helper left.
    HelperDisconnected,
    /// The connection broke or stopped answering.
    ConnectionLost,
    /// The front end stopped taking events, so there is no live view.
    HostClosed,
    /// The audit log could not be written. Without it nothing runs.
    AuditFailed,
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
                ..
            } => f
                .debug_struct("ApprovalRequested")
                .field("label", label)
                .field("device", device)
                .field("elevated", elevated)
                .finish_non_exhaustive(),
            Self::SessionActive => f.write_str("SessionActive"),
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
            Self::RelayFailed { error } => {
                f.debug_struct("RelayFailed").field("error", error).finish()
            }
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
    fn debug_leaves_out_secrets_and_command_data() {
        let code: VerificationCode = "483921".parse().unwrap();
        let events = [
            HostEvent::InviteReady {
                invite: Zeroizing::new("hunter2".to_owned()),
                expires_in: Duration::from_secs(1),
            },
            HostEvent::ApprovalRequested {
                label: "anna".to_owned(),
                device: DeviceKeyFingerprint([0; 32]),
                candidates: [code; 3],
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
        ];
        for event in events {
            let text = format!("{event:?}");
            assert!(
                !text.contains("483921") && !text.contains("hunter2"),
                "{text}"
            );
        }
    }
}
