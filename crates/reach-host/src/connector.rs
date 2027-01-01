//! Where the host's byte streams come from: one per attempt of a helper.

use std::future::Future;

use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_tunnel::{Registered, Trouble, TunnelError, TunnelStream};
use tokio::io::{AsyncRead, AsyncWrite};

/// Why there is no next stream.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConnectorError {
    /// The relay refused the access token, or wants one.
    #[error("the relay refused access: the access token is missing or wrong")]
    Unauthorized,
    /// The relay has another host under this session ID, or still the pair of
    /// an earlier stream of this one.
    #[error("the relay already has a host for this session")]
    Conflict,
    /// Not now; worth another try. The text is chosen by this program, never
    /// by the other end; the kind beside it is for a front end that has words
    /// of its own.
    #[error("{1}")]
    Unavailable(Trouble, String),
    /// There will never be another stream.
    #[error("no further connections can be made")]
    Closed,
}

impl From<TunnelError> for ConnectorError {
    fn from(error: TunnelError) -> Self {
        match error {
            TunnelError::Unauthorized => Self::Unauthorized,
            TunnelError::Conflict => Self::Conflict,
            other => Self::Unavailable(other.trouble(), other.to_string()),
        }
    }
}

/// Yields one byte stream per helper attempt.
pub trait Connector: Send + 'static {
    /// The stream one SSH connection runs on.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// What the host person is told the relay is, if the streams come through
    /// one: its host and port, never anything secret.
    fn place(&self) -> Option<String> {
        None
    }

    /// Takes the host's place where helpers find it, and resolves once one can
    /// be brought to it. The invite is shown only after that. A connector
    /// without such a step resolves at once. [`Connector::next`] then waits for
    /// the helper; the host core calls the two in turn.
    fn register(&mut self) -> impl Future<Output = Result<(), ConnectorError>> + Send {
        std::future::ready(Ok(()))
    }

    /// Waits for the next stream. The host core drops the future only when it
    /// is done with the connector.
    fn next(&mut self) -> impl Future<Output = Result<Self::Stream, ConnectorError>> + Send;
}

/// Joins the session at the relay as the host, once for every stream.
pub struct RelayConnector {
    relay: RelayUrl,
    token: Option<AccessToken>,
    session: SessionId,
    /// The place taken and not yet paired.
    registered: Option<Registered>,
}

impl RelayConnector {
    /// The connector of one session at `relay`.
    pub fn new(relay: RelayUrl, token: Option<AccessToken>, session: SessionId) -> Self {
        Self {
            relay,
            token,
            session,
            registered: None,
        }
    }

    async fn take_place(&self) -> Result<Registered, TunnelError> {
        reach_tunnel::register(&self.relay, self.token.as_ref(), &self.session).await
    }
}

impl Connector for RelayConnector {
    type Stream = TunnelStream;

    fn place(&self) -> Option<String> {
        Some(self.relay.authority().to_owned())
    }

    async fn register(&mut self) -> Result<(), ConnectorError> {
        if self.registered.is_none() {
            self.registered = Some(self.take_place().await?);
        }
        Ok(())
    }

    async fn next(&mut self) -> Result<TunnelStream, ConnectorError> {
        let registered = match self.registered.take() {
            Some(registered) => registered,
            None => self.take_place().await?,
        };
        Ok(registered.paired().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tunnel_error_keeps_its_kind_and_its_words() {
        let lost = TunnelError::Unreachable(Trouble::NoConnection, "why".to_owned());
        let broken = TunnelError::Protocol(Trouble::NotARelay, "why".to_owned());
        for error in [lost, broken, TunnelError::Timeout, TunnelError::Limit] {
            let (trouble, words) = (error.trouble(), error.to_string());
            let carried = ConnectorError::from(error);
            assert_eq!(carried.to_string(), words);
            assert_eq!(carried, ConnectorError::Unavailable(trouble, words));
        }
    }

    /// The invite is shown only once there is a place at the relay.
    #[tokio::test]
    async fn no_place_is_had_at_a_relay_that_is_not_there() {
        // Nothing listens on this port any more.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        drop(listener);
        let relay = RelayUrl::parse(&format!("ws://{address}")).unwrap();
        let mut connector = RelayConnector::new(relay, None, SessionId::from_bytes([1; 16]));
        assert_eq!(connector.place().as_deref(), Some(address.as_str()));
        let refused = connector.register().await;
        assert!(
            matches!(refused, Err(ConnectorError::Unavailable(..))),
            "{refused:?}"
        );
    }
}
