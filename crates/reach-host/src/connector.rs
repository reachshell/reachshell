//! Where the host's byte streams come from: one per attempt of a helper.

use std::future::Future;

use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_proto::relay::Role;
use reach_tunnel::{TunnelError, TunnelStream};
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
    /// by the other end.
    #[error("{0}")]
    Unavailable(String),
    /// There will never be another stream.
    #[error("no further connections can be made")]
    Closed,
}

impl From<TunnelError> for ConnectorError {
    fn from(error: TunnelError) -> Self {
        match error {
            TunnelError::Unauthorized => Self::Unauthorized,
            TunnelError::Conflict => Self::Conflict,
            other => Self::Unavailable(other.to_string()),
        }
    }
}

/// Yields one byte stream per helper attempt.
pub trait Connector: Send + 'static {
    /// The stream one SSH connection runs on.
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    /// Waits for the next stream. The host core drops the future only when it
    /// is done with the connector.
    fn next(&mut self) -> impl Future<Output = Result<Self::Stream, ConnectorError>> + Send;
}

/// Joins the session at the relay as the host, once for every stream.
pub struct RelayConnector {
    relay: RelayUrl,
    token: Option<AccessToken>,
    session: SessionId,
}

impl RelayConnector {
    /// The connector of one session at `relay`.
    pub fn new(relay: RelayUrl, token: Option<AccessToken>, session: SessionId) -> Self {
        Self {
            relay,
            token,
            session,
        }
    }
}

impl Connector for RelayConnector {
    type Stream = TunnelStream;

    async fn next(&mut self) -> Result<TunnelStream, ConnectorError> {
        Ok(
            reach_tunnel::connect(&self.relay, self.token.as_ref(), &self.session, Role::Host)
                .await?,
        )
    }
}
