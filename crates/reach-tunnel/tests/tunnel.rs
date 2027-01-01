#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The tunnel from the outside: against a real relay over loopback, and against
//! a scripted one for what a well-behaved relay never does.
//!
//! The clock runs for real: a paused one would jump ahead while data is still on
//! its way through a socket. Every wait in here has a bound, so that a mistake
//! fails a test instead of hanging it.

use std::future::Future;
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_proto::limits::MAX_WS_MESSAGE;
use reach_proto::relay::{PAIRED, Role, close, relay_path};
use reach_relay::{Admission, OpenAdmission, Relay, RelayCore, RelayLimits, TokenAdmission};
use reach_tunnel::{
    Trouble, TunnelError, TunnelStream, connect, connect_with, register, register_with,
};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use socket2::SockRef;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async};

/// How long anything in here may take before the test counts as hung.
const LIMIT: Duration = Duration::from_secs(20);

async fn soon<F: Future>(future: F) -> F::Output {
    timeout(LIMIT, future).await.expect("hung")
}

fn sid(n: u8) -> SessionId {
    SessionId::from_bytes([n; 16])
}

fn ws_url(addr: SocketAddr) -> RelayUrl {
    RelayUrl::parse(&format!("ws://{addr}")).unwrap()
}

struct Running {
    url: RelayUrl,
    core: RelayCore,
    _stop: oneshot::Sender<()>,
}

async fn start_relay(admission: Arc<dyn Admission>, limits: RelayLimits) -> Running {
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap(), admission, limits)
        .await
        .unwrap();
    let url = ws_url(relay.local_addr());
    let core = relay.core();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(relay.run(async {
        let _ = stopped.await;
    }));
    Running {
        url,
        core,
        _stop: stop,
    }
}

async fn open_relay() -> Running {
    start_relay(Arc::new(OpenAdmission), RelayLimits::default()).await
}

fn dial(
    url: &RelayUrl,
    session: SessionId,
    role: Role,
) -> JoinHandle<Result<TunnelStream, TunnelError>> {
    let url = url.clone();
    tokio::spawn(async move { connect(&url, None, &session, role).await })
}

/// Waits until the relay holds the waiting side.
async fn wait_for_slot(core: &RelayCore) {
    soon(async {
        while core.usage().slots == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

async fn pair(url: &RelayUrl, session: SessionId) -> (TunnelStream, TunnelStream) {
    let host = dial(url, session, Role::Host);
    let helper = dial(url, session, Role::Helper);
    let (host, helper) = soon(async { tokio::join!(host, helper) }).await;
    (host.unwrap().unwrap(), helper.unwrap().unwrap())
}

/// Reproducible bytes without a dependency (xorshift64).
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        })
        .collect()
}

async fn send_all<W: AsyncWrite + Unpin>(to: &mut W, data: &[u8]) {
    to.write_all(data).await.unwrap();
    to.flush().await.unwrap();
}

async fn receive<R: AsyncRead + Unpin>(from: &mut R, len: usize) -> Vec<u8> {
    let mut data = vec![0; len];
    from.read_exact(&mut data).await.unwrap();
    data
}

type Server = WebSocketStream<TcpStream>;

/// What the scripted relay saw of the upgrade request.
#[derive(Default)]
struct Seen {
    path: String,
    authorization: Option<String>,
}

/// One connection to a scripted relay: the client's `connect` and the server
/// end of its WebSocket.
async fn scripted(
    prefix: &str,
    token: Option<AccessToken>,
) -> (
    JoinHandle<Result<TunnelStream, TunnelError>>,
    Server,
    Arc<Mutex<Seen>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = RelayUrl::parse(&format!("ws://{}{prefix}", listener.local_addr().unwrap())).unwrap();
    let client =
        tokio::spawn(async move { connect(&url, token.as_ref(), &sid(7), Role::Helper).await });
    let seen = Arc::new(Mutex::new(Seen::default()));
    let record = Arc::clone(&seen);
    let (stream, _) = soon(listener.accept()).await.unwrap();
    // The error type is tungstenite's.
    #[allow(clippy::result_large_err)]
    let callback = move |request: &Request, response: Response| {
        let mut seen = record.lock().unwrap();
        seen.path = request.uri().path_and_query().unwrap().to_string();
        seen.authorization = request
            .headers()
            .get("authorization")
            .map(|value| value.to_str().unwrap().to_owned());
        Ok(response)
    };
    let server = soon(accept_hdr_async(stream, callback)).await.unwrap();
    (client, server, seen)
}

async fn scripted_pair() -> (TunnelStream, Server) {
    let (client, mut server, _) = scripted("", None).await;
    server.send(Message::text(PAIRED)).await.unwrap();
    (soon(client).await.unwrap().unwrap(), server)
}

async fn next_message(server: &mut Server) -> Message {
    soon(server.next())
        .await
        .expect("stream ended")
        .expect("stream failed")
}

async fn connect_error(client: JoinHandle<Result<TunnelStream, TunnelError>>) -> TunnelError {
    soon(client).await.unwrap().unwrap_err()
}

#[test]
fn stream_can_move_between_tasks() {
    fn requires<T: AsyncRead + AsyncWrite + Send + Unpin + 'static>() {}
    requires::<TunnelStream>();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bytes_cross_the_relay() {
    let relay = open_relay().await;
    let (host, helper) = pair(&relay.url, sid(1)).await;
    let to_helper = noise(1, 1 << 20);
    let to_host = noise(2, 1 << 20);
    let (mut host_read, mut host_write) = tokio::io::split(host);
    let (mut helper_read, mut helper_write) = tokio::io::split(helper);

    let ((), (), at_host, at_helper) = soon(async {
        tokio::join!(
            send_all(&mut host_write, &to_helper),
            send_all(&mut helper_write, &to_host),
            receive(&mut host_read, to_host.len()),
            receive(&mut helper_read, to_helper.len()),
        )
    })
    .await;

    assert!(at_host == to_host, "host received other bytes");
    assert!(at_helper == to_helper, "helper received other bytes");
}

#[tokio::test]
async fn connect_resolves_only_after_pairing() {
    let relay = open_relay().await;
    let mut host = dial(&relay.url, sid(1), Role::Host);
    wait_for_slot(&relay.core).await;
    // A bounded wait to show absence: nothing may arrive by itself.
    assert!(
        timeout(Duration::from_millis(200), &mut host)
            .await
            .is_err()
    );

    let helper = dial(&relay.url, sid(1), Role::Helper);
    soon(host).await.unwrap().unwrap();
    soon(helper).await.unwrap().unwrap();
}

#[tokio::test]
async fn unreachable_relay_fails_within_connect_timeout() {
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = closed.local_addr().unwrap();
    drop(closed);
    let error = soon(connect(&ws_url(addr), None, &sid(1), Role::Helper))
        .await
        .unwrap_err();
    assert!(matches!(error, TunnelError::Unreachable(..)), "{error:?}");

    // Accepts, then never answers the upgrade.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = silent.local_addr().unwrap();
    let held = tokio::spawn(async move {
        let connection = silent.accept().await.unwrap();
        std::future::pending::<()>().await;
        drop(connection);
    });
    let url = ws_url(addr);
    let error = soon(connect_with(
        &url,
        None,
        &sid(1),
        Role::Helper,
        Duration::from_millis(300),
    ))
    .await
    .unwrap_err();
    assert_eq!(error, TunnelError::Timeout);
    held.abort();
}

#[tokio::test]
async fn close_codes_map_to_errors() {
    let limits = RelayLimits {
        pairing_grace: Duration::from_millis(200),
        ..RelayLimits::default()
    };
    let relay = start_relay(Arc::new(OpenAdmission), limits).await;
    let error = connect_error(dial(&relay.url, sid(1), Role::Helper)).await;
    assert_eq!(error, TunnelError::NoHost);

    let first = dial(&relay.url, sid(2), Role::Host);
    wait_for_slot(&relay.core).await;
    let error = connect_error(dial(&relay.url, sid(2), Role::Host)).await;
    assert_eq!(error, TunnelError::Conflict);
    first.abort();

    let token = AccessToken::parse("right-token").unwrap();
    let relay = start_relay(Arc::new(TokenAdmission(token)), RelayLimits::default()).await;
    for wrong in [None, Some("wrong-token")] {
        let wrong = wrong.map(|t| AccessToken::parse(t).unwrap());
        let error = soon(connect(&relay.url, wrong.as_ref(), &sid(3), Role::Host))
            .await
            .unwrap_err();
        assert_eq!(error, TunnelError::Unauthorized);
    }
}

#[tokio::test]
async fn the_right_token_pairs() {
    let token = AccessToken::parse("right-token").unwrap();
    let admission = TokenAdmission(AccessToken::parse(token.expose()).unwrap());
    let relay = start_relay(Arc::new(admission), RelayLimits::default()).await;
    let session = sid(1);
    let (host, helper) = soon(async {
        tokio::join!(
            connect(&relay.url, Some(&token), &session, Role::Host),
            connect(&relay.url, Some(&token), &session, Role::Helper),
        )
    })
    .await;
    host.unwrap();
    helper.unwrap();
}

#[tokio::test]
async fn asks_for_the_session_path_and_presents_the_token_as_bearer() {
    let token = AccessToken::parse("s3cret!").unwrap();
    // A trailing slash and a proxy prefix, neither of which may double the slash.
    let (client, _server, seen) = scripted("/prefix/", Some(token)).await;
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.path,
        format!("/prefix{}", relay_path(&sid(7), Role::Helper))
    );
    assert_eq!(seen.authorization.as_deref(), Some("Bearer s3cret!"));
    client.abort();
}

#[tokio::test]
async fn sends_no_authorization_without_a_token() {
    let (client, _server, seen) = scripted("", None).await;
    assert_eq!(seen.lock().unwrap().authorization, None);
    client.abort();
}

#[tokio::test]
async fn every_relay_close_code_has_its_error() {
    let expected = [
        (close::UNAUTHORIZED, Some(TunnelError::Unauthorized)),
        (close::NO_HOST, Some(TunnelError::NoHost)),
        (close::CONFLICT, Some(TunnelError::Conflict)),
        (close::LIMIT, Some(TunnelError::Limit)),
        (close::WAIT_TIMEOUT, Some(TunnelError::WaitTimeout)),
        (close::SESSION_LIMIT, None),
        (1000, None),
    ];
    for (code, error) in expected {
        let (client, mut server, _) = scripted("", None).await;
        server
            .close(Some(CloseFrame {
                code: CloseCode::from(code),
                reason: "text chosen by the peer".into(),
            }))
            .await
            .unwrap();
        let got = connect_error(client).await;
        match error {
            Some(error) => assert_eq!(got, error),
            None => assert!(matches!(got, TunnelError::Protocol(..)), "{got:?}"),
        }
        assert!(!got.to_string().contains("chosen by the peer"));
    }
}

#[tokio::test]
async fn anything_but_paired_before_pairing_is_a_protocol_error() {
    let messages = [
        Some(Message::text("text chosen by the peer")),
        Some(Message::text("paired ")),
        Some(Message::binary(PAIRED.as_bytes().to_vec())),
        // A close without a code.
        None,
    ];
    for message in messages {
        let (client, mut server, _) = scripted("", None).await;
        match message {
            Some(message) => server.send(message).await.unwrap(),
            None => server.close(None).await.unwrap(),
        }
        let got = connect_error(client).await;
        assert!(matches!(got, TunnelError::Protocol(..)), "{got:?}");
        assert!(!got.to_string().contains("chosen by the peer"));
    }
}

#[tokio::test]
async fn losing_the_connection_while_waiting_is_unreachable() {
    let (client, server, _) = scripted("", None).await;
    drop(server);
    let got = connect_error(client).await;
    assert!(matches!(got, TunnelError::Unreachable(..)), "{got:?}");
}

#[tokio::test]
async fn pings_while_waiting_do_not_end_the_wait() {
    let (client, mut server, _) = scripted("", None).await;
    server.send(Message::Ping(vec![1].into())).await.unwrap();
    assert_eq!(
        next_message(&mut server).await,
        Message::Pong(vec![1].into())
    );
    server.send(Message::text(PAIRED)).await.unwrap();
    soon(client).await.unwrap().unwrap();
}

#[tokio::test]
async fn short_reads_lose_nothing_and_skip_control_messages() {
    let (mut tunnel, mut server) = scripted_pair().await;
    for message in [
        Message::binary(b"abcdefg".to_vec()),
        Message::Ping(vec![2].into()),
        // Must not look like the end of the stream.
        Message::binary(Vec::new()),
        Message::binary(b"hij".to_vec()),
    ] {
        server.send(message).await.unwrap();
    }
    let mut got = Vec::new();
    let mut small = [0; 3];
    while got.len() < 10 {
        let n = soon(tunnel.read(&mut small)).await.unwrap();
        assert_ne!(n, 0, "end of stream after {got:?}");
        got.extend_from_slice(&small[..n]);
    }
    assert_eq!(got, b"abcdefghij");
}

#[tokio::test]
async fn reading_into_no_room_returns_at_once() {
    let (mut tunnel, _server) = scripted_pair().await;
    assert_eq!(soon(tunnel.read(&mut [])).await.unwrap(), 0);
}

#[tokio::test]
async fn a_reader_that_stops_holds_the_writer_back() {
    let (mut tunnel, mut server) = scripted_pair().await;
    // Far more than the socket buffers of a loopback connection hold.
    let data = noise(4, 64 << 20);
    let sent = data.clone();
    let mut writing = tokio::spawn(async move {
        send_all(&mut tunnel, &sent).await;
        tunnel
    });
    // A bounded wait to show absence: nothing is read, so writing cannot end.
    assert!(
        timeout(Duration::from_millis(500), &mut writing)
            .await
            .is_err()
    );
    let mut got = Vec::with_capacity(data.len());
    while got.len() < data.len() {
        match next_message(&mut server).await {
            Message::Binary(payload) => got.extend_from_slice(&payload),
            other => panic!("expected binary, got {other:?}"),
        }
    }
    assert!(got == data, "bytes were lost or reordered");
    soon(writing).await.unwrap();
}

/// A flush that has returned leaves nothing behind, and one that cannot send
/// what is left says so.
#[tokio::test]
async fn a_flush_waits_for_the_bytes_to_leave_and_fails_if_they_cannot() {
    let (mut tunnel, server) = scripted_pair().await;
    let chunk = vec![0; MAX_WS_MESSAGE];
    soon(async {
        loop {
            // Never held back: the flush before has emptied the buffer.
            timeout(Duration::from_secs(5), tunnel.write_all(&chunk))
                .await
                .expect("bytes were left behind by a flush")
                .unwrap();
            // A bounded wait to show absence: nothing is read, so once the
            // socket is full the flush cannot end.
            match timeout(Duration::from_millis(500), tunnel.flush()).await {
                Ok(flushed) => flushed.unwrap(),
                Err(_) => break,
            }
        }
    })
    .await;
    // Closing with no linger resets the connection instead of ending it.
    SockRef::from(server.get_ref())
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(server);
    assert!(soon(tunnel.flush()).await.is_err());
}

#[tokio::test]
async fn text_after_pairing_is_invalid_data_for_good() {
    let (mut tunnel, mut server) = scripted_pair().await;
    server.send(Message::text("paired")).await.unwrap();
    server.send(Message::binary(b"abc".to_vec())).await.unwrap();
    for _ in 0..2 {
        let error = soon(tunnel.read(&mut [0; 8])).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
    }
}

#[tokio::test]
async fn an_oversized_message_is_invalid_data() {
    let (mut tunnel, mut server) = scripted_pair().await;
    let sending = tokio::spawn(async move {
        // The client may hang up before all of it is sent.
        let _ = server
            .send(Message::binary(vec![0; MAX_WS_MESSAGE + 1]))
            .await;
        server
    });
    let error = soon(tunnel.read(&mut [0; 8])).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    sending.abort();
}

#[tokio::test]
async fn writes_are_chunked_to_the_largest_message() {
    let (mut tunnel, mut server) = scripted_pair().await;
    let data = noise(3, 2 * MAX_WS_MESSAGE + 17);
    let sent = data.clone();
    let writing = tokio::spawn(async move {
        // One call reports no more than it took.
        let first = tunnel.write(&sent).await.unwrap();
        assert_eq!(first, MAX_WS_MESSAGE);
        tunnel.write_all(&sent[first..]).await.unwrap();
        assert_eq!(tunnel.write(&[]).await.unwrap(), 0);
        tunnel.flush().await.unwrap();
        tunnel
    });
    let mut got = Vec::new();
    let mut sizes = Vec::new();
    while got.len() < data.len() {
        match next_message(&mut server).await {
            Message::Binary(payload) => {
                sizes.push(payload.len());
                got.extend_from_slice(&payload);
            }
            other => panic!("expected binary, got {other:?}"),
        }
    }
    assert_eq!(sizes, [MAX_WS_MESSAGE, MAX_WS_MESSAGE, 17]);
    assert!(got == data);
    soon(writing).await.unwrap();
}

#[tokio::test]
async fn shutdown_sends_a_close_frame_and_ends_writing() {
    let (mut tunnel, mut server) = scripted_pair().await;
    soon(tunnel.write_all(b"last")).await.unwrap();
    soon(tunnel.shutdown()).await.unwrap();
    assert_eq!(
        next_message(&mut server).await,
        Message::binary(b"last".to_vec())
    );
    assert!(matches!(next_message(&mut server).await, Message::Close(_)));
    let error = soon(tunnel.write_all(b"more")).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    soon(tunnel.shutdown()).await.unwrap();
}

#[tokio::test]
async fn peer_close_is_eof_on_read() {
    let relay = open_relay().await;
    let (mut host, mut helper) = pair(&relay.url, sid(1)).await;
    soon(send_all(&mut host, b"bye")).await;
    soon(host.shutdown()).await.unwrap();

    assert_eq!(soon(receive(&mut helper, 3)).await, b"bye");
    for _ in 0..2 {
        assert_eq!(soon(helper.read(&mut [0; 8])).await.unwrap(), 0);
    }
}

#[tokio::test]
async fn a_close_is_answered_and_is_eof() {
    let (mut tunnel, mut server) = scripted_pair().await;
    server.close(None).await.unwrap();
    // The scripted relay has not yet read the reply and keeps the connection
    // open: the end of stream must stay the answer all the same.
    for _ in 0..2 {
        assert_eq!(soon(tunnel.read(&mut [0; 8])).await.unwrap(), 0);
    }
    // The tunnel is still open here, so the reply cannot come from dropping it.
    assert!(matches!(next_message(&mut server).await, Message::Close(_)));
    match soon(server.next()).await {
        None | Some(Err(Error::ConnectionClosed)) => {}
        other => panic!("expected the end, got {other:?}"),
    }
    drop(tunnel);
}

/// The tests of `reach-client` have a stand-in for the tunnel that does this.
#[tokio::test]
async fn a_write_after_the_close_was_read_is_a_broken_pipe() {
    let (mut tunnel, mut server) = scripted_pair().await;
    server.send(Message::binary(&b"last"[..])).await.unwrap();
    server.close(None).await.unwrap();
    assert_eq!(receive(&mut tunnel, 4).await, b"last");
    let mut buffer = [0; 8];
    assert_eq!(soon(tunnel.read(&mut buffer)).await.unwrap(), 0);
    let error = soon(tunnel.write(b"more")).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_dropped_connection_is_eof_on_read() {
    let (mut tunnel, server) = scripted_pair().await;
    drop(server);
    assert_eq!(soon(tunnel.read(&mut [0; 8])).await.unwrap(), 0);
}

#[tokio::test]
async fn a_broken_connection_stays_an_error() {
    let (mut tunnel, server) = scripted_pair().await;
    // Closing with no linger resets the connection instead of ending it.
    SockRef::from(server.get_ref())
        .set_linger(Some(Duration::ZERO))
        .unwrap();
    drop(server);
    let first = soon(tunnel.read(&mut [0; 8])).await.unwrap_err();
    assert_eq!(first.kind(), ErrorKind::ConnectionReset);
    for _ in 0..2 {
        let again = soon(tunnel.read(&mut [0; 8])).await.unwrap_err();
        assert_eq!(again.kind(), first.kind());
    }
}

/// A web server, or a proxy whose relay is down, answers with a status.
#[tokio::test]
async fn a_server_that_is_no_relay_is_said_to_be_that() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = ws_url(listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let _ = tcp.read(&mut request).await.unwrap();
        tcp.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        tcp.shutdown().await.unwrap();
    });
    let error = soon(connect(&url, None, &sid(1), Role::Host))
        .await
        .unwrap_err();
    assert_eq!(
        error,
        TunnelError::Unreachable(
            Trouble::NotARelay,
            "the server there does not answer as a relay (HTTP status 404)".to_owned()
        )
    );
    soon(server).await.unwrap();
}

#[tokio::test]
async fn wss_refuses_a_certificate_the_system_does_not_trust() {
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
    let url = RelayUrl::parse(&format!("wss://localhost:{port}")).unwrap();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        // The upgrade request can only follow a completed handshake.
        acceptor.accept(tcp).await.map(drop)
    });

    let token = AccessToken::parse("never-shown-to-a-stranger").unwrap();
    let error = soon(connect(&url, Some(&token), &sid(1), Role::Host))
        .await
        .unwrap_err();
    // A fixed text: nothing of the certificate is quoted.
    assert_eq!(
        error,
        TunnelError::Unreachable(
            Trouble::CertificateNotTrusted,
            "its certificate is not trusted".to_owned()
        )
    );

    let refused = soon(server).await.unwrap().unwrap_err();
    let cause = refused
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<rustls::Error>());
    assert!(
        matches!(cause, Some(rustls::Error::AlertReceived(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn wss_speaks_tls_and_sends_nothing_readable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = RelayUrl::parse(&format!("wss://{}", listener.local_addr().unwrap())).unwrap();
    let token = AccessToken::parse("token-on-the-wire").unwrap();
    let client =
        tokio::spawn(async move { connect(&url, Some(&token), &sid(1), Role::Host).await });

    let (mut stream, _) = soon(listener.accept()).await.unwrap();
    let mut first = vec![0; 4096];
    let n = soon(stream.read(&mut first)).await.unwrap();
    // A TLS handshake record, and none of the upgrade request.
    assert_eq!(first[0], 0x16);
    let sent = String::from_utf8_lossy(&first[..n]);
    assert!(!sent.contains("token-on-the-wire") && !sent.contains("GET "));
    drop(stream);

    let error = connect_error(client).await;
    assert!(matches!(error, TunnelError::Unreachable(..)), "{error:?}");
}

/// A host is registered while no helper is there yet, and pairs later.
#[tokio::test]
async fn a_host_learns_that_it_is_registered_before_a_helper_comes() {
    let relay = open_relay().await;
    let registered = soon(register(&relay.url, None, &sid(30))).await.unwrap();
    let helper = dial(&relay.url, sid(30), Role::Helper);
    let mut host = soon(registered.paired()).await.unwrap();
    let mut helper = soon(helper).await.unwrap().unwrap();
    soon(host.write_all(b"x")).await.unwrap();
    soon(host.flush()).await.unwrap();
    let mut read = [0];
    soon(helper.read_exact(&mut read)).await.unwrap();
}

#[tokio::test]
async fn a_host_whose_helper_waits_is_registered_and_paired() {
    let relay = open_relay().await;
    let helper = dial(&relay.url, sid(31), Role::Helper);
    soon(async {
        while relay.core.usage().slots == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let registered = soon(register(&relay.url, None, &sid(31))).await.unwrap();
    soon(registered.paired()).await.unwrap();
    soon(helper).await.unwrap().unwrap();
}

/// The relay refuses only after the WebSocket handshake: that is not registered.
#[tokio::test]
async fn a_refusal_is_not_a_registration() {
    let token = AccessToken::parse("right").unwrap();
    let relay = start_relay(Arc::new(TokenAdmission(token)), RelayLimits::default()).await;
    let refused = soon(register(&relay.url, None, &sid(32))).await;
    assert_eq!(refused.err(), Some(TunnelError::Unauthorized));

    let open = open_relay().await;
    let _first = soon(register(&open.url, None, &sid(33))).await.unwrap();
    let second = soon(register(&open.url, None, &sid(33))).await;
    assert_eq!(second.err(), Some(TunnelError::Conflict));
}

/// Something that takes the connection and never answers is given up.
#[tokio::test]
async fn a_relay_that_never_answers_is_given_up() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = ws_url(listener.local_addr().unwrap());
    let silent = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let socket = accept_hdr_async(tcp, |_: &Request, response: Response| Ok(response))
            .await
            .unwrap();
        std::future::pending::<()>().await;
        drop(socket);
    });
    let limit = Duration::from_millis(500);
    let given_up = soon(register_with(&url, None, &sid(34), limit)).await;
    assert_eq!(given_up.err(), Some(TunnelError::Timeout));
    silent.abort();
}
