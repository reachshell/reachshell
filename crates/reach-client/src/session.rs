//! The state of the one session a session process holds.

use std::sync::Arc;

use crate::ipc::frame::ErrorKind;
use crate::{ActiveSession, ConnectError};

/// Where the session stands. Only an active one can run a command or transfer a file.
#[derive(Clone)]
pub(crate) enum Phase {
    /// Waiting for the host person's approval.
    Pending,
    /// Approved.
    Active(Arc<ActiveSession>),
    /// Over, and why, as a client that waited for it is told.
    Ended(ErrorKind, String),
}

impl Phase {
    /// The end by a `disconnect` of the helper.
    pub(crate) fn disconnected() -> Self {
        Self::Ended(
            ErrorKind::NotActive,
            "the session was disconnected".to_owned(),
        )
    }

    /// The end of a session whose process was told to stop: by a signal, or
    /// because nobody could reach its socket any more.
    pub(crate) fn stopped() -> Self {
        Self::Ended(
            ErrorKind::NotActive,
            "the session process was told to stop".to_owned(),
        )
    }

    /// The end of a session by the goodbye of the host.
    pub(crate) fn host_ended() -> Self {
        Self::Ended(
            ErrorKind::NotActive,
            "the host ended the session".to_owned(),
        )
    }

    /// The end of a session whose connection is gone.
    pub(crate) fn lost() -> Self {
        Self::Ended(ErrorKind::Lost, ConnectError::Lost.to_string())
    }

    /// The end of a session that can no longer be recorded.
    pub(crate) fn not_recorded() -> Self {
        Self::Ended(
            ErrorKind::Lost,
            "the audit log could not be written".to_owned(),
        )
    }

    /// The end of a session that was never approved.
    pub(crate) fn not_approved(error: &ConnectError) -> Self {
        let kind = match error {
            ConnectError::Refused => ErrorKind::Refused,
            ConnectError::Lost => ErrorKind::Lost,
            _ => ErrorKind::NotActive,
        };
        Self::Ended(kind, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script tells by the kind whether another try is worth it.
    #[test]
    fn a_connection_lost_before_the_approval_is_no_refusal() {
        for (error, expected) in [
            (ConnectError::Refused, ErrorKind::Refused),
            (ConnectError::Lost, ErrorKind::Lost),
            (ConnectError::AuthenticationFailed, ErrorKind::NotActive),
        ] {
            match Phase::not_approved(&error) {
                Phase::Ended(kind, said) => {
                    assert_eq!(kind, expected);
                    assert_eq!(said, error.to_string());
                }
                _ => panic!("{error} is an end"),
            }
        }
    }
}
