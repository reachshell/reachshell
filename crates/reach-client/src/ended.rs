//! Why a session ended, out of the line that says so.
//!
//! The helper's audit log, the session process and [`ConnectError`] each have
//! fixed lines of their own. They are in logs and notes that other versions
//! wrote and read, so a line that is changed is no longer understood there.
//!
//! [`ConnectError`]: crate::ConnectError

/// The log: the host said goodbye.
pub(crate) const LOG_HOST: &str = "host disconnected";
/// The log: the connection ended without a goodbye.
pub(crate) const LOG_LOST: &str = "connection lost";
/// The log: this side ended it.
pub(crate) const LOG_HELPER: &str = "helper disconnected";

/// The session process: a client asked it to disconnect.
pub(crate) const DISCONNECTED: &str = "the session was disconnected";
/// The session process: a signal, or its socket was gone.
pub(crate) const PROCESS_STOPPED: &str = "the session process was told to stop";
/// The session process: the host said goodbye.
pub(crate) const HOST_ENDED: &str = "the host ended the session";
/// The session process: a record could not be written.
pub(crate) const NOT_RECORDED: &str = "the audit log could not be written";

/// `ConnectError::AuthenticationFailed`.
pub(crate) const SIGN_IN_FAILED: &str =
    "the host did not accept the sign-in; the invite may be used up or wrong";
/// `ConnectError::Refused`.
pub(crate) const REFUSED: &str = "the host did not approve the session";
/// `ConnectError::Lost`.
pub(crate) const CONNECTION_LOST: &str = "the connection to the host was lost";
/// How `ConnectError::AuditLog` begins; what the system says follows.
pub(crate) const NO_AUDIT_LOG: &str = "the audit log cannot be written: ";

/// Why a session ended, or why there was none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ended {
    /// The host ended it. Its program does that by itself too, so this does not
    /// say that the host person wanted it.
    ByHost,
    /// The connection to the host was lost.
    ConnectionLost,
    /// It was ended on the helper's computer: by a disconnect, or because the
    /// session process was told to stop.
    Here,
    /// The helper's audit log could not be written.
    LogNotWritten,
    /// The host did not approve it, or did not accept the sign-in.
    NotApproved,
    /// The line is none of those that have a meaning here.
    Unknown,
}

/// What a line says about the end of a session: the reason in the helper's audit
/// log, what the session process answers or leaves in a note, or the text of a
/// [`ConnectError`](crate::ConnectError).
///
/// Lines are compared as a whole. Whoever can write a log or a note can write
/// any of them, so this is what the line claims and no proof of it.
pub fn ended_of(line: &str) -> Ended {
    match line {
        LOG_HOST | HOST_ENDED => Ended::ByHost,
        LOG_LOST | CONNECTION_LOST => Ended::ConnectionLost,
        LOG_HELPER | DISCONNECTED | PROCESS_STOPPED => Ended::Here,
        NOT_RECORDED => Ended::LogNotWritten,
        REFUSED | SIGN_IN_FAILED => Ended::NotApproved,
        // The only one with an end that is not fixed.
        _ if line.starts_with(NO_AUDIT_LOG) => Ended::LogNotWritten,
        _ => Ended::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use reach_tunnel::{Trouble, TunnelError};

    use super::*;
    use crate::ConnectError;
    use crate::session::Phase;
    use crate::ssh::{End, reason};

    /// What each error means as the end of a session. Without a catch-all: a new
    /// one is decided here.
    fn meaning(error: &ConnectError) -> Ended {
        match error {
            ConnectError::Refused | ConnectError::AuthenticationFailed => Ended::NotApproved,
            ConnectError::Lost => Ended::ConnectionLost,
            ConnectError::AuditLog(_) => Ended::LogNotWritten,
            ConnectError::HostKeyMismatch
            | ConnectError::KeyExchangeRefused
            | ConnectError::Tunnel(_)
            | ConnectError::Randomness => Ended::Unknown,
        }
    }

    /// The lines are written out: logs and notes of other versions have them too.
    #[test]
    fn every_end_line_of_the_three_sets_has_its_meaning() {
        let phase = |phase| match phase {
            Phase::Ended(_, line) => line,
            _ => panic!("no end"),
        };
        for (said, line, expected) in [
            (
                phase(Phase::disconnected()),
                "the session was disconnected",
                Ended::Here,
            ),
            (
                phase(Phase::stopped()),
                "the session process was told to stop",
                Ended::Here,
            ),
            (
                phase(Phase::host_ended()),
                "the host ended the session",
                Ended::ByHost,
            ),
            (
                phase(Phase::lost()),
                "the connection to the host was lost",
                Ended::ConnectionLost,
            ),
            (
                phase(Phase::not_recorded()),
                "the audit log could not be written",
                Ended::LogNotWritten,
            ),
            (
                reason(Some(End::Goodbye)).to_owned(),
                "host disconnected",
                Ended::ByHost,
            ),
            (
                reason(Some(End::Lost)).to_owned(),
                "connection lost",
                Ended::ConnectionLost,
            ),
            (reason(None).to_owned(), "helper disconnected", Ended::Here),
        ] {
            assert_eq!(said, line);
            assert_eq!(ended_of(line), expected, "{line}");
        }

        let unreachable = TunnelError::Unreachable(Trouble::Other, "connection lost".to_owned());
        for (error, line) in [
            (
                ConnectError::HostKeyMismatch,
                "the host is not the one this invite is from",
            ),
            (
                ConnectError::KeyExchangeRefused,
                "the host does not offer the required encryption",
            ),
            (
                ConnectError::AuthenticationFailed,
                "the host did not accept the sign-in; the invite may be used up or wrong",
            ),
            (
                ConnectError::Refused,
                "the host did not approve the session",
            ),
            (ConnectError::Lost, "the connection to the host was lost"),
            (
                ConnectError::Tunnel(unreachable),
                "the relay could not be reached: connection lost",
            ),
            (
                ConnectError::AuditLog(io::Error::other("no room")),
                "the audit log cannot be written: no room",
            ),
            (
                ConnectError::Randomness,
                "the operating system provides no randomness",
            ),
        ] {
            assert_eq!(error.to_string(), line);
            assert_eq!(phase(Phase::not_approved(&error)), line);
            assert_eq!(ended_of(line), meaning(&error), "{line}");
        }
    }

    #[test]
    fn a_line_nobody_wrote_is_unknown() {
        for line in [
            "",
            "HOST DISCONNECTED",
            "host disconnected\n",
            " host disconnected",
            "host disconnected, or so it says",
            "why: the audit log cannot be written: no room",
            &"a".repeat(4096),
        ] {
            assert_eq!(ended_of(line), Ended::Unknown, "{line:?}");
        }
    }
}
