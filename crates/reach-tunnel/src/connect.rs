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
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Bytes, Error, Message};
use tokio_tungstenite::{Connector, client_async_tls_with_config};
use zeroize::Zeroizing;

use crate::platform::enable_keepalive;
use crate::stream::{Socket, TunnelStream};

const BEARER: &str = "Bearer ";
const READ_BUFFER: usize = 16 * 1024;

/// What is wrong with the way to the relay, for a program that says it in words
/// of its own.
///
/// It comes from what the system and the libraries report as a type or a
/// number, never from a text. The network and the relay decide what they
/// report, so it is for telling the person and nothing may rely on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The relay's name was not resolved. So it is, too, without a network.
    NameNotFound,
    /// The certificate of what answered was not accepted. A wrong clock on
    /// this computer does that too. A front end offers no way around it: it is
    /// what someone in between produces.
    CertificateNotTrusted,
    /// Something answered, and not as a relay does.
    NotARelay,
    /// The connection was not made, or was lost. One that the system reports as
    /// timed out is [`NoAnswer`](Self::NoAnswer), which is how one lost because
    /// nothing came over it any more is meant to be told. Windows probably
    /// reports that as a reset, and it is this kind then; not observed.
    NoConnection,
    /// Nothing came in the time there was for it, on a connection being made or
    /// one that stood; or what stands before the relay says that it got no
    /// answer from it (HTTP status 502, 503 or 504).
    NoAnswer,
    /// The relay, or what stands before it, has too many.
    TooManyConnections,
    /// Anything else.
    Other,
}

/// Why there is no tunnel.
///
/// The texts in [`Unreachable`](Self::Unreachable) and
/// [`Protocol`](Self::Protocol) are chosen by this crate. Nothing the other end
/// sent is quoted in them.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum TunnelError {
    /// The relay could not be reached, or the connection to it was lost.
    #[error("the relay could not be reached: {1}")]
    Unreachable(Trouble, String),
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
    #[error("the relay broke the protocol: {1}")]
    Protocol(Trouble, String),
}

impl TunnelError {
    /// The kind of this error. Refused access, a session without its host or
    /// with one already, and a wait nobody ended are told apart by their
    /// variants and are [`Trouble::Other`] here.
    pub fn trouble(&self) -> Trouble {
        match self {
            Self::Unreachable(trouble, _) | Self::Protocol(trouble, _) => *trouble,
            Self::Timeout => Trouble::NoAnswer,
            Self::Limit => Trouble::TooManyConnections,
            Self::Unauthorized | Self::NoHost | Self::Conflict | Self::WaitTimeout => {
                Trouble::Other
            }
        }
    }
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
        Some(Ok(Message::Text(_))) => {
            protocol(Trouble::NotARelay, "unexpected text before pairing")
        }
        Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_))) => {
            protocol(Trouble::NotARelay, "data before pairing")
        }
        Some(Ok(Message::Close(frame))) => closed(frame.as_ref()),
        Some(Err(Error::Capacity(_))) => {
            protocol(Trouble::NotARelay, "oversized message before pairing")
        }
        Some(Err(Error::Io(error))) => io_failure("the connection was lost", &error),
        Some(Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake))) | None => {
            unreachable(
                Trouble::NoConnection,
                "the connection was lost before pairing",
            )
        }
        Some(Err(_)) => protocol(Trouble::NotARelay, "invalid WebSocket data before pairing"),
    })
}

/// The addresses the resolver answers with.
async fn look_up<A>(
    answer: impl Future<Output = std::io::Result<A>>,
) -> Result<Vec<SocketAddr>, TunnelError>
where
    A: Iterator<Item = SocketAddr>,
{
    let found = answer.await.map_err(|_| {
        unreachable(
            Trouble::NameNotFound,
            "its name cannot be found (or this computer is offline)",
        )
    })?;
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
        .map_err(|_| unreachable(Trouble::Other, "the relay address is not usable"))?;
    if let Some(token) = token {
        request.headers_mut().insert(AUTHORIZATION, bearer(token)?);
    }

    let uri = request.uri();
    let encrypted = uri.scheme_str() == Some("wss");
    let port = uri.port_u16().unwrap_or(if encrypted { 443 } else { 80 });
    // An IPv6 address is bracketed in a URL and bare for the resolver.
    let host = uri
        .host()
        .ok_or_else(|| unreachable(Trouble::Other, "the relay address has no host name"))?
        .trim_start_matches('[')
        .trim_end_matches(']');

    let connector = if encrypted {
        // Loading the system's certificates may read files.
        #[expect(clippy::disallowed_methods, reason = "its error is dropped here")]
        let config = tokio::task::spawn_blocking(tls_config)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                unreachable(Trouble::Other, "TLS could not be set up on this computer")
            })?;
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
        _ => protocol(Trouble::Other, "closed before pairing"),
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
        Error::Io(error) if refused_certificate(&error) => unreachable(
            Trouble::CertificateNotTrusted,
            "its certificate is not trusted",
        ),
        Error::Io(error) if error.kind() == io::ErrorKind::InvalidData => {
            // What is no TLS at all is no relay. An alert, and whatever else
            // TLS refuses, has no kind of its own.
            let trouble = match tls_cause(&error) {
                Some(rustls::Error::InvalidMessage(_)) => Trouble::NotARelay,
                _ => Trouble::Other,
            };
            unreachable(trouble, "the TLS connection could not be verified")
        }
        Error::Io(error) => io_failure("the connection was lost", &error),
        Error::Tls(_) => unreachable(Trouble::Other, "the TLS connection could not be set up"),
        Error::Http(response) => {
            let status = response.status();
            let trouble = match status {
                StatusCode::TOO_MANY_REQUESTS => Trouble::TooManyConnections,
                // A proxy before a relay that is stopped or starting.
                StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT => Trouble::NoAnswer,
                _ => Trouble::NotARelay,
            };
            TunnelError::Unreachable(
                trouble,
                format!(
                    "the server there does not answer as a relay (HTTP status {})",
                    status.as_u16()
                ),
            )
        }
        Error::Protocol(ProtocolError::HandshakeIncomplete) => unreachable(
            Trouble::NoConnection,
            "the connection was closed during the handshake",
        ),
        other => {
            // These are about what was received; anything else is not.
            let trouble = match other {
                Error::Protocol(_)
                | Error::HttpFormat(_)
                | Error::Utf8(_)
                | Error::Capacity(_)
                | Error::AttackAttempt => Trouble::NotARelay,
                _ => Trouble::Other,
            };
            protocol(trouble, "invalid answer to the WebSocket handshake")
        }
    }
}

/// Whether TLS failed because the other end's certificate was not accepted.
/// Nothing of the certificate is quoted anywhere.
fn refused_certificate(error: &io::Error) -> bool {
    matches!(tls_cause(error), Some(rustls::Error::InvalidCertificate(_)))
}

/// What rustls says is wrong, if it was rustls that failed.
fn tls_cause(error: &io::Error) -> Option<&rustls::Error> {
    error.get_ref().and_then(|cause| cause.downcast_ref())
}

fn unreachable(trouble: Trouble, why: &str) -> TunnelError {
    TunnelError::Unreachable(trouble, why.to_owned())
}

fn io_failure(what: &str, error: &io::Error) -> TunnelError {
    let trouble = match error.kind() {
        io::ErrorKind::TimedOut => Trouble::NoAnswer,
        _ => Trouble::NoConnection,
    };
    TunnelError::Unreachable(trouble, format!("{what} ({})", error.kind()))
}

fn protocol(trouble: Trouble, why: &str) -> TunnelError {
    TunnelError::Protocol(trouble, why.to_owned())
}

#[cfg(test)]
mod tests {
    use futures_util::SinkExt;
    use rustls::NamedGroup;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use socket2::SockRef;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_tungstenite::tungstenite::error::{CapacityError, TlsError};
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
                Trouble::CertificateNotTrusted,
                "its certificate is not trusted",
            ),
            (
                tls(rustls::Error::InvalidMessage(
                    rustls::InvalidMessage::InvalidContentType,
                )),
                Trouble::NotARelay,
                "the TLS connection could not be verified",
            ),
            (
                tls(rustls::Error::HandshakeNotComplete),
                Trouble::Other,
                "the TLS connection could not be verified",
            ),
            (
                Error::Io(io::ErrorKind::ConnectionReset.into()),
                Trouble::NoConnection,
                "the connection was lost (connection reset)",
            ),
            (
                Error::Tls(TlsError::InvalidDnsName),
                Trouble::Other,
                "the TLS connection could not be set up",
            ),
            (
                Error::Protocol(ProtocolError::HandshakeIncomplete),
                Trouble::NoConnection,
                "the connection was closed during the handshake",
            ),
        ];
        for (error, trouble, why) in cases {
            assert_eq!(handshake_failure(error), unreachable(trouble, why));
        }
        // What answers, but not as a WebSocket server, did not get lost.
        assert!(matches!(
            handshake_failure(Error::Protocol(ProtocolError::WrongHttpMethod)),
            TunnelError::Protocol(Trouble::NotARelay, _)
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
                Trouble::NameNotFound,
                "its name cannot be found (or this computer is offline)"
            ))
        );
    }

    /// Terminal mode prints these; a kind beside the text changes none of them.
    #[test]
    fn the_words_of_every_tunnel_error_are_unchanged() {
        let cases = [
            (
                TunnelError::Unreachable(Trouble::Other, "why".to_owned()),
                "the relay could not be reached: why",
            ),
            (TunnelError::Timeout, "the relay did not answer in time"),
            (
                TunnelError::Unauthorized,
                "the relay refused access: the access token is missing or wrong",
            ),
            (TunnelError::NoHost, "no host is waiting for this session"),
            (
                TunnelError::Conflict,
                "a host is already registered for this session",
            ),
            (TunnelError::Limit, "the relay has too many connections"),
            (TunnelError::WaitTimeout, "no helper arrived in time"),
            (
                TunnelError::Protocol(Trouble::Other, "why".to_owned()),
                "the relay broke the protocol: why",
            ),
        ];
        for (error, words) in cases {
            assert_eq!(error.to_string(), words);
        }
    }

    #[test]
    fn an_error_without_a_kind_of_its_own_has_the_one_of_its_variant() {
        let text = String::new;
        let cases = [
            (
                TunnelError::Unreachable(Trouble::NameNotFound, text()),
                Trouble::NameNotFound,
            ),
            (
                TunnelError::Protocol(Trouble::NotARelay, text()),
                Trouble::NotARelay,
            ),
            (TunnelError::Timeout, Trouble::NoAnswer),
            (TunnelError::Limit, Trouble::TooManyConnections),
            (TunnelError::Unauthorized, Trouble::Other),
            (TunnelError::NoHost, Trouble::Other),
            (TunnelError::Conflict, Trouble::Other),
            (TunnelError::WaitTimeout, Trouble::Other),
        ];
        for (error, trouble) in cases {
            assert_eq!(error.trouble(), trouble, "{error:?}");
        }
    }

    /// With an answer of the test's own, as for the text above.
    #[tokio::test]
    async fn a_name_that_does_not_resolve_is_name_not_found() {
        let failed: std::io::Result<std::vec::IntoIter<SocketAddr>> =
            Err(std::io::Error::other("no such name"));
        let error = super::look_up(std::future::ready(failed))
            .await
            .unwrap_err();
        assert_eq!(error.trouble(), Trouble::NameNotFound);
    }

    async fn trouble_at(url: &str) -> Trouble {
        let url = RelayUrl::parse(url).unwrap();
        let session = SessionId::from_bytes([1; 16]);
        timeout(CONNECT_TIMEOUT, connect(&url, None, &session, Role::Host))
            .await
            .unwrap()
            .unwrap_err()
            .trouble()
    }

    #[tokio::test]
    async fn a_certificate_nobody_signed_is_not_trusted() {
        let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            acceptor.accept(tcp).await.map(drop)
        });
        assert_eq!(
            trouble_at(&format!("wss://localhost:{port}")).await,
            Trouble::CertificateNotTrusted
        );
        assert!(server.await.unwrap().is_err());
    }

    /// What a server answers that reads the upgrade request and replies with
    /// `answer`.
    async fn trouble_after(answer: &'static str) -> Trouble {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let _ = tcp.read(&mut request).await.unwrap();
            tcp.write_all(answer.as_bytes()).await.unwrap();
            tcp.shutdown().await.unwrap();
        });
        let trouble = trouble_at(&url).await;
        server.await.unwrap();
        trouble
    }

    #[tokio::test]
    async fn an_http_answer_that_is_no_relay_is_not_a_relay() {
        for answer in [
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
            "SSH-2.0-something\r\n\r\n",
        ] {
            assert_eq!(trouble_after(answer).await, Trouble::NotARelay, "{answer}");
        }
    }

    #[tokio::test]
    async fn an_http_429_is_too_many_connections() {
        let answer = "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(trouble_after(answer).await, Trouble::TooManyConnections);
    }

    #[tokio::test]
    async fn a_gateway_that_gets_no_answer_from_the_relay_is_no_answer() {
        for answer in [
            "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\n\r\n",
        ] {
            assert_eq!(trouble_after(answer).await, Trouble::NoAnswer, "{answer}");
        }
        // The server's own failure says nothing about one behind it.
        let answer = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(trouble_after(answer).await, Trouble::NotARelay);
    }

    /// A port that speaks plain HTTP, dialled as `wss://`.
    #[tokio::test]
    async fn what_does_not_speak_tls_is_not_a_relay() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut hello = [0; 4096];
            let _ = tcp.read(&mut hello).await.unwrap();
            tcp.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            // Held until the client has given up, so that it reads the answer
            // and no reset.
            while tcp.read(&mut hello).await.is_ok_and(|read| read > 0) {}
        });
        assert_eq!(trouble_at(&url).await, Trouble::NotARelay);
        server.await.unwrap();
    }

    /// The rest of the handshake's errors, which the words do not tell apart.
    #[test]
    fn an_invalid_answer_to_the_handshake_has_its_kind() {
        let cases = [
            (
                Error::HttpFormat(
                    tokio_tungstenite::tungstenite::http::Method::from_bytes(b"")
                        .unwrap_err()
                        .into(),
                ),
                Trouble::NotARelay,
            ),
            (Error::Utf8(String::new()), Trouble::NotARelay),
            (
                Error::Capacity(CapacityError::TooManyHeaders),
                Trouble::NotARelay,
            ),
            (Error::AttackAttempt, Trouble::NotARelay),
            (Error::AlreadyClosed, Trouble::Other),
        ];
        for (error, trouble) in cases {
            let told = format!("{error:?}");
            let expected = protocol(trouble, "invalid answer to the WebSocket handshake");
            assert_eq!(handshake_failure(error), expected, "{told}");
        }
    }

    #[tokio::test]
    async fn a_refused_connection_is_no_connection() {
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = closed.local_addr().unwrap();
        drop(closed);
        assert_eq!(
            trouble_at(&format!("ws://{address}")).await,
            Trouble::NoConnection
        );
    }

    #[test]
    fn a_connection_that_timed_out_is_no_answer_and_any_other_is_no_connection() {
        let cases = [
            (io::ErrorKind::TimedOut, Trouble::NoAnswer),
            (io::ErrorKind::ConnectionRefused, Trouble::NoConnection),
            (io::ErrorKind::ConnectionReset, Trouble::NoConnection),
            (io::ErrorKind::NetworkUnreachable, Trouble::NoConnection),
        ];
        for (kind, trouble) in cases {
            let error = io_failure("could not connect", &kind.into());
            assert_eq!(error.trouble(), trouble, "{kind:?}");
        }
    }

    #[test]
    fn what_a_relay_does_before_pairing_has_a_kind() {
        let close = |code: u16| {
            Some(Ok(Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: "".into(),
            }))))
        };
        let cases = [
            (Some(Ok(Message::text("hello"))), Trouble::NotARelay),
            (Some(Ok(Message::binary(Vec::new()))), Trouble::NotARelay),
            (Some(Err(Error::AttackAttempt)), Trouble::NotARelay),
            (
                Some(Err(Error::Capacity(CapacityError::MessageTooLong {
                    size: 2,
                    max_size: 1,
                }))),
                Trouble::NotARelay,
            ),
            (close(close::LIMIT), Trouble::TooManyConnections),
            // A relay or a proxy that is going away says this too.
            (close(1001), Trouble::Other),
            (close(close::SESSION_LIMIT), Trouble::Other),
            (None, Trouble::NoConnection),
        ];
        for (message, trouble) in cases {
            let told = format!("{message:?}");
            assert_eq!(unpaired(message).unwrap_err().trouble(), trouble, "{told}");
        }
    }
}
