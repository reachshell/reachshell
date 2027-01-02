//! Asking a relay whether it lets an address and access token in, outside any
//! session.

use reach_proto::ids::SessionId;
use reach_proto::limits::SESSION_ID_LEN;
use reach_proto::setup::RelaySetup;
use reach_tunnel::{Trouble, TunnelError, register};

use crate::entropy::random;

/// What came of asking a relay.
///
/// What answers at the address decides it, so it is for telling the person and
/// nothing may rely on it: an open relay lets any token in, and a server can
/// pretend to be a relay.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Checked {
    /// The relay took a place as it does for a host.
    Registered,
    /// The relay refused the access token, or wants one.
    Unauthorized,
    /// The certificate of what answered was not accepted, so it was sent no
    /// access token. A front end offers no way around it.
    CertificateNotTrusted,
    /// Something answered, and not as a relay does.
    NotARelay,
    /// The relay could not be asked, or did not say.
    NotAsked(Trouble),
}

/// Asks the relay of `setup` once whether it lets its address and access token
/// in.
///
/// It registers as a host does, under a session ID drawn for this alone, and
/// drops the connection at the answer, which frees the place at the relay. There
/// is no invite, key or host behind it. It is over within
/// [`CONNECT_TIMEOUT`](reach_proto::limits::CONNECT_TIMEOUT); dropping the future
/// gives up.
pub async fn check_relay(setup: &RelaySetup) -> Checked {
    let Ok(id) = random::<SESSION_ID_LEN>() else {
        // No test: the system's randomness cannot be made to fail from here.
        return Checked::NotAsked(Trouble::Other);
    };
    let session = SessionId::from_bytes(*id);
    let answer = register(&setup.relay, setup.access_token.as_ref(), &session).await;
    checked(answer.map(drop))
}

fn checked(answer: Result<(), TunnelError>) -> Checked {
    match answer {
        Ok(()) => Checked::Registered,
        Err(TunnelError::Unauthorized) => Checked::Unauthorized,
        Err(error) => match error.trouble() {
            Trouble::CertificateNotTrusted => Checked::CertificateNotTrusted,
            Trouble::NotARelay => Checked::NotARelay,
            trouble => Checked::NotAsked(trouble),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The app says each in its own words, and offers to store an address
    /// without a check only for these.
    #[test]
    fn what_kept_a_relay_from_being_asked_is_passed_on() {
        let unreachable = |trouble| TunnelError::Unreachable(trouble, String::new());
        for (error, trouble) in [
            (unreachable(Trouble::NameNotFound), Trouble::NameNotFound),
            (unreachable(Trouble::NoConnection), Trouble::NoConnection),
            (TunnelError::Timeout, Trouble::NoAnswer),
            (TunnelError::Limit, Trouble::TooManyConnections),
            (TunnelError::Conflict, Trouble::Other),
            (
                TunnelError::Protocol(Trouble::Other, String::new()),
                Trouble::Other,
            ),
        ] {
            assert_eq!(checked(Err(error)), Checked::NotAsked(trouble));
        }
    }
}
