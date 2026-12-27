//! What a host or helper says to the relay, and what the relay says back.

use crate::ids::SessionId;
use crate::limits::MAX_RELAY_PATH_LEN;

const PATH_PREFIX: &str = "/v1/session/";

/// The environment variable by which `reachshell host` and `reachshell relay`
/// take the relay's access token. The host keeps it out of the environment of
/// the commands it runs.
pub const TOKEN_VARIABLE: &str = "REACHSHELL_RELAY_TOKEN";

/// Which side of a session a relay connection belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The computer that receives help.
    Host,
    /// The computer of the person giving help.
    Helper,
}

/// The text is not a relay path. Never quotes the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a relay session path")]
pub struct RelayPathError;

/// The path and query under which `role` joins `session` at the relay.
pub fn relay_path(session: &SessionId, role: Role) -> String {
    let role = match role {
        Role::Host => "host",
        Role::Helper => "helper",
    };
    format!("{PATH_PREFIX}{session}?role={role}")
}

/// Reads what [`relay_path`] writes and nothing else: no other spelling,
/// parameter, encoding or trailing character is accepted.
pub fn parse_relay_path(path_and_query: &str) -> Result<(SessionId, Role), RelayPathError> {
    if path_and_query.len() > MAX_RELAY_PATH_LEN {
        return Err(RelayPathError);
    }
    let (session, query) = path_and_query
        .strip_prefix(PATH_PREFIX)
        .and_then(|rest| rest.split_once('?'))
        .ok_or(RelayPathError)?;
    let role = match query {
        "role=host" => Role::Host,
        "role=helper" => Role::Helper,
        _ => return Err(RelayPathError),
    };
    let session = session.parse().map_err(|_| RelayPathError)?;
    Ok((session, role))
}

/// The one text message the relay sends: both sides are connected, and every
/// byte from now on comes from the other side.
pub const PAIRED: &str = "paired";

/// WebSocket close codes by which the relay says why it ends a connection.
pub mod close {
    /// The admission check refused the connection, for example a missing or
    /// wrong access token.
    pub const UNAUTHORIZED: u16 = 4401;
    /// No host is waiting under this session ID.
    pub const NO_HOST: u16 = 4404;
    /// No helper arrived while the host was waiting.
    pub const WAIT_TIMEOUT: u16 = 4408;
    /// A host is already registered under this session ID.
    pub const CONFLICT: u16 = 4409;
    /// The session reached the relay's limit on duration or bytes.
    pub const SESSION_LIMIT: u16 = 4410;
    /// Too many connections.
    pub const LIMIT: u16 = 4429;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::MAX_RELAY_PATH_LEN;
    use proptest::prelude::*;

    const HEX: &str = "000102030405060708090a0b0c0d0eff";

    fn sid() -> SessionId {
        HEX.parse().unwrap()
    }

    #[test]
    fn path_has_the_specified_form() {
        assert_eq!(
            relay_path(&sid(), Role::Host),
            format!("/v1/session/{HEX}?role=host")
        );
        assert_eq!(
            relay_path(&sid(), Role::Helper),
            format!("/v1/session/{HEX}?role=helper")
        );
        assert_eq!(relay_path(&sid(), Role::Helper).len(), MAX_RELAY_PATH_LEN);
    }

    #[test]
    fn path_round_trip() {
        for role in [Role::Host, Role::Helper] {
            assert_eq!(
                parse_relay_path(&relay_path(&sid(), role)).unwrap(),
                (sid(), role)
            );
        }
    }

    #[test]
    fn path_rejects_extras() {
        let upper = HEX.to_uppercase();
        let encoded = format!("%30{}", &HEX[1..]);
        for p in [
            "",
            "/",
            "/v1/session/",
            "/v1/session/zz?role=host",
            &format!("/v1/session/{HEX}"),
            &format!("/v1/session/{HEX}?"),
            &format!("/v1/session/{HEX}?role="),
            &format!("/v1/session/{HEX}?role=admin"),
            &format!("/v1/session/{HEX}?role=Host"),
            &format!("/v1/session/{HEX}?Role=host"),
            &format!("/v1/session/{HEX}?role=%68ost"),
            &format!("/v2/session/{HEX}?role=host"),
            &format!("v1/session/{HEX}?role=host"),
            &format!("//v1/session/{HEX}?role=host"),
            &format!("wss://h/v1/session/{HEX}?role=host"),
            &format!("/v1/session/{HEX}?role=host&x=1"),
            &format!("/v1/session/{HEX}?x=1&role=host"),
            &format!("/v1/session/{HEX}?role=host&role=host"),
            &format!("/v1/session/{HEX}?role=host?role=host"),
            &format!("/v1/session/{HEX}/?role=host"),
            &format!("/v1/session/{HEX}?role=host/"),
            &format!("/v1/session/{HEX}?role=host#f"),
            &format!("/v1/session/{HEX}?role=host "),
            &format!(" /v1/session/{HEX}?role=host"),
            &format!("/v1/session/{HEX}0?role=host"),
            &format!("/v1/session/{}?role=host", &HEX[1..]),
            &format!("/v1/session/{upper}?role=host"),
            &format!("/v1/session/{encoded}?role=host"),
        ] {
            assert_eq!(parse_relay_path(p), Err(RelayPathError), "{p:?}");
        }
    }

    #[test]
    fn close_codes_are_distinct_private_use_values() {
        let codes = [
            close::NO_HOST,
            close::CONFLICT,
            close::UNAUTHORIZED,
            close::LIMIT,
            close::WAIT_TIMEOUT,
            close::SESSION_LIMIT,
        ];
        assert_eq!(codes, [4404, 4409, 4401, 4429, 4408, 4410]);
        assert_eq!(PAIRED, "paired");
    }

    proptest! {
        #[test]
        fn parse_never_panics(s in ".*") {
            let _ = parse_relay_path(&s);
        }

        #[test]
        fn parse_never_panics_near_the_form(s in "/v1/session/[0-9a-fé?=&/]{0,40}(role=)?.{0,8}") {
            let _ = parse_relay_path(&s);
        }

        #[test]
        fn accepted_paths_are_canonical(s in "/v1/session/[0-9a-f]{31,33}\\?role=(host|helper)x?") {
            if let Ok((session, role)) = parse_relay_path(&s) {
                prop_assert_eq!(relay_path(&session, role), s);
            }
        }
    }
}
