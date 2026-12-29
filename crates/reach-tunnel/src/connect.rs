//! Dialling the relay and waiting to be paired.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_proto::limits::{CONNECT_TIMEOUT, MAX_WS_MESSAGE};
use reach_proto::relay::{PAIRED, Role, close, relay_path};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Bytes, Error, Message};
use tokio_tungstenite::{Connector, client_async_tls_with_config};
use zeroize::Zeroizing;

use crate::platform::enable_keepalive;
use crate::stream::{Socket, TunnelStream};

const BEARER: &str = "Bearer ";
const READ_BUFFER: usize = 16 * 1024;

/// Why there is no tunnel.
///
/// The texts in [`Unreachable`](Self::Unreachable) and
/// [`Protocol`](Self::Protocol) are chosen by this crate. Nothing the other end
/// sent is quoted in them.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TunnelError {
    /// The relay could not be reached, or the connection to it was lost.
    #[error("the relay could not be reached: {0}")]
    Unreachable(String),
    /// Connecting to the relay took too long.
    #[error("the relay did not answer in time")]
    Timeout,
    /// The relay refused the access token, or wants one.
    #[error("the relay refused access: the access token is missing or wrong")]
    Unauthorized,
    /// No host is waiting under the session ID.
    #[error("no host is waiting for this session")]
    NoHost,
    /// A host is already registered under the session ID.
    #[error("a host is already registered for this session")]
    Conflict,
    /// The relay has too many connections.
    #[error("the relay has too many connections")]
    Limit,
    /// No helper arrived while the host was waiting.
    #[error("no helper arrived in time")]
    WaitTimeout,
    /// The relay did something the protocol does not allow.
    #[error("the relay broke the protocol: {0}")]
    Protocol(String),
}

/// Joins `session` at the relay as `role` and resolves once the relay has
/// paired this side with the other one.
///
/// A `wss://` relay is verified against the operating system's trust store.
/// Reaching the relay is bounded by [`CONNECT_TIMEOUT`]. Waiting to be paired
/// is not bounded in time: a host waits for its helper as long as the relay
/// allows. It is protected against a network that dies without a word by TCP
/// keepalive, which ends the wait with [`TunnelError::Unreachable`] after about
/// a minute of silence
/// ([`KEEPALIVE_INTERVAL`](reach_proto::limits::KEEPALIVE_INTERVAL) idle, then
/// [`KEEPALIVE_MAX`](reach_proto::limits::KEEPALIVE_MAX) unanswered probes as
/// far apart; a system that does not let these be set takes longer). Dropping
/// the future gives up.
pub async fn connect(
    relay: &RelayUrl,
    token: Option<&AccessToken>,
    session: &SessionId,
    role: Role,
) -> Result<TunnelStream, TunnelError> {
    connect_with(relay, token, session, role, CONNECT_TIMEOUT).await
}

/// [`connect`] with another bound on reaching the relay, for tests.
#[doc(hidden)]
pub async fn connect_with(
    relay: &RelayUrl,
    token: Option<&AccessToken>,
    session: &SessionId,
    role: Role,
    connect_timeout: Duration,
) -> Result<TunnelStream, TunnelError> {
    let socket = timeout(connect_timeout, dial(relay, token, session, role))
        .await
        .map_err(|_| TunnelError::Timeout)??;
    paired(socket).await
}

/// A connection the relay has taken and holds until the other side comes.
pub struct Registered {
    socket: Socket,
    /// The relay has paired the two sides already.
    paired: bool,
}

impl std::fmt::Debug for Registered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registered").finish_non_exhaustive()
    }
}

impl Registered {
    /// Waits to be paired, as [`connect`] does.
    pub async fn paired(self) -> Result<TunnelStream, TunnelError> {
        if self.paired {
            Ok(TunnelStream::new(self.socket))
        } else {
            paired(self.socket).await
        }
    }
}

/// The first half of [`connect`] for a host: resolves once the relay has taken
/// its place under `session`, so that a helper can be paired with it. All of it
/// is bounded by [`CONNECT_TIMEOUT`].
///
/// There is none for a helper: the relay answers the ping of a surplus helper
/// too, for as long as it lets one wait, so the answer would prove nothing.
///
/// The relay says nothing when it takes a place, and refuses only after the
/// WebSocket handshake. So a ping follows the handshake: the relay answers it
/// only while it holds this side, and a refusal arrives in its stead. A relay
/// (or a proxy in front of one) can claim what it likes; this is for telling
/// the person, and nothing relies on it for protection.
pub async fn register(
    relay: &RelayUrl,
    token: Option<&AccessToken>,
    session: &SessionId,
) -> Result<Registered, TunnelError> {
    register_with(relay, token, session, CONNECT_TIMEOUT).await
}

/// [`register`] with another bound, for tests.
#[doc(hidden)]
pub async fn register_with(
    relay: &RelayUrl,
    token: Option<&AccessToken>,
    session: &SessionId,
    limit: Duration,
) -> Result<Registered, TunnelError> {
    timeout(limit, async {
        let mut socket = dial(relay, token, session, Role::Host).await?;
        // A relay that has refused may have gone already; what it said is
        // still there to read.
        let _ = socket.send(Message::Ping(Bytes::new())).await;
        let paired = confirmed(&mut socket).await?;
        Ok(Registered { socket, paired })
    })
    .await
    .map_err(|_| TunnelError::Timeout)?
}

/// Waits for the answer to the ping, or for [`PAIRED`], which says more. True
/// for the latter.
async fn confirmed(socket: &mut Socket) -> Result<bool, TunnelError> {
    loop {
        return match socket.next().await {
            Some(Ok(Message::Ping(_))) => continue,
            Some(Ok(Message::Pong(_))) => Ok(false),
            other => unpaired(other).map(|()| true),
        };
    }
}

/// What a message that arrived before pairing means: `Ok` is [`PAIRED`].
fn unpaired(message: Option<Result<Message, Error>>) -> Result<(), TunnelError> {
    Err(match message {
        Some(Ok(Message::Text(text))) if text.as_str() == PAIRED => return Ok(()),
        Some(Ok(Message::Text(_))) => protocol("unexpected text before pairing"),
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {
            protocol("data before pairing")
        }
        Some(Ok(Message::Close(frame))) => closed(frame.as_ref()),
        Some(Err(Error::Capacity(_))) => protocol("oversized message before pairing"),
        Some(Err(Error::Io(error))) => io_failure("the connection was lost", &error),
        Some(Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake))) | None => {
            unreachable("the connection was lost before pairing")
        }
        Some(Err(_)) => protocol("invalid WebSocket data before pairing"),
    })
}

/// The addresses the resolver answers with.
async fn look_up<A>(
    answer: impl Future<Output = std::io::Result<A>>,
) -> Result<Vec<SocketAddr>, TunnelError>
where
    A: Iterator<Item = SocketAddr>,
{
    let found = answer
        .await
        .map_err(|_| unreachable("its name cannot be found (or this computer is offline)"))?;
    Ok(found.collect())
}

/// TCP, TLS for `wss://`, and the WebSocket handshake.
async fn dial(
    relay: &RelayUrl,
    token: Option<&AccessToken>,
    session: &SessionId,
    role: Role,
) -> Result<Socket, TunnelError> {
    let url = format!(
        "{}{}",
        relay.as_str().trim_end_matches('/'),
        relay_path(session, role)
    );
    let mut request = url
        .into_client_request()
        .map_err(|_| unreachable("the relay address is not usable"))?;
    if let Some(token) = token {
        request.headers_mut().insert(AUTHORIZATION, bearer(token)?);
    }

    let uri = request.uri();
    let encrypted = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if encrypted { 443 } else { 80 });
    // An IPv6 address is bracketed in a URL and bare for the resolver.
    let host = uri
        .host()
        .ok_or_else(|| unreachable("the relay address has no host name"))?
        .trim_start_matches('[')
        .trim_end_matches(']');

    let connector = if encrypted {
        // Loading the system's certificates may read files.
        let config = tokio::task::spawn_blocking(tls_config)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| unreachable("TLS could not be set up on this computer"))?;
        Connector::Rustls(config)
    } else {
        Connector::Plain
    };

    // Looked up by itself, so that a mistyped name is told from a relay that
    // does not answer. Without a network the lookup fails too, and the text
    // says so.
    let addresses = look_up(lookup_host((host, port))).await?;
    let tcp = TcpStream::connect(addresses.as_slice())
        .await
        .map_err(|error| io_failure("could not connect", &error))?;
    // Keystrokes and short replies must not wait for more to send.
    tcp.set_nodelay(true)
        .and_then(|()| enable_keepalive(&tcp))
        .map_err(|error| io_failure("could not connect", &error))?;

    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_MESSAGE))
        .read_buffer_size(READ_BUFFER)
        // Nothing is held back, and no more than a message and the control
        // frames around it can ever queue.
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_WS_MESSAGE);
    let (socket, _response) =
        client_async_tls_with_config(request, tcp, Some(config), Some(connector))
            .await
            .map_err(handshake_failure)?;
    Ok(socket)
}

/// Waits for [`PAIRED`].
async fn paired(mut socket: Socket) -> Result<TunnelStream, TunnelError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            other => return unpaired(other).map(|()| TunnelStream::new(socket)),
        }
    }
}

/// What the relay's close frame means to a side that was not paired yet.
fn closed(frame: Option<&CloseFrame>) -> TunnelError {
    match frame.map(|frame| u16::from(frame.code)) {
        Some(close::UNAUTHORIZED) => TunnelError::Unauthorized,
        Some(close::NO_HOST) => TunnelError::NoHost,
        Some(close::CONFLICT) => TunnelError::Conflict,
        Some(close::LIMIT) => TunnelError::Limit,
        Some(close::WAIT_TIMEOUT) => TunnelError::WaitTimeout,
        _ => protocol("closed before pairing"),
    }
}

/// The `Authorization` header. tungstenite's copies of it are beyond reach;
/// the one made here is wiped.
fn bearer(token: &AccessToken) -> Result<HeaderValue, TunnelError> {
    let token = token.expose();
    // The full size up front, so that growing leaves no copy behind.
    let mut text = Zeroizing::new(String::with_capacity(BEARER.len() + token.len()));
    text.push_str(BEARER);
    text.push_str(token);
    // An `AccessToken` is printable ASCII, so this does not fail.
    let mut value = HeaderValue::from_str(&text).map_err(|_| TunnelError::Unauthorized)?;
    value.set_sensitive(true);
    Ok(value)
}

/// TLS that trusts what the operating system trusts. The provider is named
/// here, not taken from the process-wide default.
fn tls_config() -> Result<Arc<ClientConfig>, rustls::Error> {
    // Its first key-exchange group is the post-quantum hybrid X25519MLKEM768,
    // so that the access token cannot be recorded now and decrypted later.
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    Ok(Arc::new(config))
}

// The errors of the layers below can quote the peer, for example the names in
// its certificate, so none of their texts is passed on.

fn handshake_failure(error: Error) -> TunnelError {
    match error {
        // What rustls refuses arrives as invalid data.
        Error::Io(error) if refused_certificate(&error) => {
            unreachable("its certificate is not trusted")
        }
        Error::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            unreachable("the TLS connection could not be verified")
        }
        Error::Io(error) => io_failure("the connection was lost", &error),
        Error::Tls(_) => unreachable("the TLS connection could not be set up"),
        Error::Http(response) => TunnelError::Unreachable(format!(
            "the server there does not answer as a relay (HTTP status {})",
            response.status().as_u16()
        )),
        Error::Protocol(ProtocolError::HandshakeIncomplete) => {
            unreachable("the connection was closed during the handshake")
        }
        _ => protocol("invalid answer to the WebSocket handshake"),
    }
}

/// Whether TLS failed because the other end's certificate was not accepted.
/// Nothing of the certificate is quoted anywhere.
fn refused_certificate(error: &io::Error) -> bool {
    let cause = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rustls::Error>());
    matches!(cause, Some(rustls::Error::InvalidCertificate(_)))
}

fn unreachable(why: &str) -> TunnelError {
    TunnelError::Unreachable(why.to_owned())
}

fn io_failure(what: &str, error: &io::Error) -> TunnelError {
    TunnelError::Unreachable(format!("{what} ({})", error.kind()))
}

fn protocol(why: &str) -> TunnelError {
    TunnelError::Protocol(why.to_owned())
}

#[cfg(test)]
mod tests {
    use futures_util::SinkExt;
    use rustls::NamedGroup;
    use socket2::SockRef;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::error::TlsError;
    use tokio_tungstenite::{MaybeTlsStream, accept_async};

    use super::*;

    #[test]
    fn tls_offers_the_post_quantum_hybrid_first() {
        let config = tls_config().unwrap();
        let groups: Vec<NamedGroup> = config
            .crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            groups.first(),
            Some(&NamedGroup::X25519MLKEM768),
            "{groups:?}"
        );
    }

    #[tokio::test]
    async fn a_tunnel_socket_has_keepalive_on() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = RelayUrl::parse(&format!("ws://{}", listener.local_addr().unwrap())).unwrap();
        let relay = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(tcp).await.unwrap();
            socket.send(Message::text(PAIRED)).await.unwrap();
            socket
        });
        let session = SessionId::from_bytes([1; 16]);
        let tunnel = timeout(CONNECT_TIMEOUT, connect(&url, None, &session, Role::Host))
            .await
            .unwrap()
            .unwrap();
        let MaybeTlsStream::Plain(tcp) = tunnel.socket().get_ref() else {
            panic!("ws:// is plain TCP");
        };
        assert!(SockRef::from(tcp).keepalive().unwrap());
        drop(relay);
    }

    /// The person is told what to look at: the certificate, TLS or the
    /// connection. Most of these no server can be made to provoke reliably.
    #[test]
    fn each_failure_of_the_handshake_is_told_as_what_it_is() {
        let tls = |cause| Error::Io(io::Error::new(io::ErrorKind::InvalidData, cause));
        let cases = [
            (
                tls(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::Expired,
                )),
                "its certificate is not trusted",
            ),
            (
                tls(rustls::Error::HandshakeNotComplete),
                "the TLS connection could not be verified",
            ),
            (
                Error::Io(io::ErrorKind::ConnectionReset.into()),
                "the connection was lost (connection reset)",
            ),
            (
                Error::Tls(TlsError::InvalidDnsName),
                "the TLS connection could not be set up",
            ),
            (
                Error::Protocol(ProtocolError::HandshakeIncomplete),
                "the connection was closed during the handshake",
            ),
        ];
        for (error, why) in cases {
            assert_eq!(handshake_failure(error), unreachable(why));
        }
        // What answers, but not as a WebSocket server, did not get lost.
        assert!(matches!(
            handshake_failure(Error::Protocol(ProtocolError::WrongHttpMethod)),
            TunnelError::Protocol(_)
        ));
    }

    /// With an answer of the test's own: what a real resolver says depends on
    /// the machine and its network.
    #[tokio::test]
    async fn a_name_that_cannot_be_found_is_said_to_be_that() {
        let failed: std::io::Result<std::vec::IntoIter<SocketAddr>> =
            Err(std::io::Error::other("no such name"));
        assert_eq!(
            super::look_up(std::future::ready(failed)).await,
            Err(super::unreachable(
                "its name cannot be found (or this computer is offline)"
            ))
        );
    }
}
