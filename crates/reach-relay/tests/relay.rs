#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! The relay from the outside.
//!
//! Tests that depend on time run with a paused clock over in-memory streams: on
//! real sockets the paused clock would jump ahead while data is still on its way.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{FutureExt, SinkExt, StreamExt};
use reach_proto::ids::{AccessToken, SessionId};
use reach_proto::limits::{CONNECT_TIMEOUT, MAX_ACCESS_TOKEN_LEN, MAX_WS_MESSAGE, PAIRING_GRACE};
use reach_proto::relay::{PAIRED, Role, close, relay_path};
use reach_relay::{
    ClientAddress, OpenAdmission, Relay, RelayCore, RelayLimits, TokenAdmission, Usage,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, duplex};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::time::{Instant, advance};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{WebSocketStream, client_async};

type Client = WebSocketStream<DuplexStream>;

const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
const OTHER_PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2));
const NORMAL: u16 = 1000;
const UNSUPPORTED: u16 = 1003;
const TOO_BIG: u16 = 1009;

fn sid(n: u8) -> SessionId {
    SessionId::from_bytes([n; 16])
}

fn open(limits: RelayLimits) -> RelayCore {
    RelayCore::new(Arc::new(OpenAdmission), limits)
}

fn url(session: SessionId, role: Role) -> String {
    format!("ws://relay.test{}", relay_path(&session, role))
}

/// Lets every task run until all of them wait for something.
async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

fn serve_duplex(core: &RelayCore, peer: IpAddr) -> DuplexStream {
    serve_pipe(core, peer, 4 * MAX_WS_MESSAGE)
}

/// As above, over a path that holds `capacity` bytes each way.
fn serve_pipe(core: &RelayCore, peer: IpAddr, capacity: usize) -> DuplexStream {
    let (ours, theirs) = duplex(capacity);
    let core = core.clone();
    tokio::spawn(async move { core.serve(theirs, peer).await });
    ours
}

async fn upgrade<S, R>(stream: S, request: R) -> WebSocketStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
    R: IntoClientRequest + Unpin,
{
    client_async(request, stream).await.unwrap().0
}

async fn join_from(core: &RelayCore, peer: IpAddr, session: SessionId, role: Role) -> Client {
    let client = upgrade(serve_duplex(core, peer), url(session, role)).await;
    settle().await;
    client
}

async fn join(core: &RelayCore, session: SessionId, role: Role) -> Client {
    join_from(core, PEER, session, role).await
}

async fn next_message<S>(ws: &mut WebSocketStream<S>) -> Message
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    ws.next()
        .await
        .expect("stream ended")
        .expect("stream failed")
}

async fn expect_paired<S>(ws: &mut WebSocketStream<S>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    assert_eq!(next_message(ws).await, Message::text(PAIRED));
}

async fn expect_binary<S>(ws: &mut WebSocketStream<S>, payload: &[u8])
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    assert_eq!(next_message(ws).await, Message::binary(payload.to_vec()));
}

/// The close code, after checking that nothing came before it and that the
/// relay gave no reason text.
async fn expect_close<S>(ws: &mut WebSocketStream<S>) -> u16
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let code = match next_message(ws).await {
        Message::Close(Some(frame)) => {
            assert_eq!(frame.reason.as_str(), "");
            u16::from(frame.code)
        }
        other => panic!("expected a close frame, got {other:?}"),
    };
    while let Some(Ok(_)) = ws.next().await {}
    code
}

async fn pair(core: &RelayCore, session: SessionId) -> (Client, Client) {
    let mut host = join(core, session, Role::Host).await;
    let mut helper = join(core, session, Role::Helper).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;
    (host, helper)
}

async fn send<S>(ws: &mut WebSocketStream<S>, payload: &[u8])
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    ws.send(Message::binary(payload.to_vec())).await.unwrap();
}

struct Running {
    addr: SocketAddr,
    core: RelayCore,
    stop: oneshot::Sender<()>,
    done: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start(limits: RelayLimits) -> Running {
    let relay = Relay::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(OpenAdmission),
        limits,
    )
    .await
    .unwrap();
    let addr = relay.local_addr();
    let core = relay.core();
    let (stop, stopped) = oneshot::channel();
    let done = tokio::spawn(relay.run(async {
        let _ = stopped.await;
    }));
    Running {
        addr,
        core,
        stop,
        done,
    }
}

async fn tcp(addr: SocketAddr, session: SessionId, role: Role) -> WebSocketStream<TcpStream> {
    let stream = TcpStream::connect(addr).await.unwrap();
    let url = format!("ws://{addr}{}", relay_path(&session, role));
    upgrade(stream, url).await
}

#[tokio::test]
async fn pairs_and_copies_both_ways() {
    let relay = start(RelayLimits::default()).await;
    let mut host = tcp(relay.addr, sid(1), Role::Host).await;
    let mut helper = tcp(relay.addr, sid(1), Role::Helper).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;

    send(&mut host, b"abc").await;
    expect_binary(&mut helper, b"abc").await;
    send(&mut helper, b"def").await;
    expect_binary(&mut host, b"def").await;

    // Ping is answered by the relay and not forwarded.
    host.send(Message::Ping(vec![7].into())).await.unwrap();
    assert_eq!(next_message(&mut host).await, Message::Pong(vec![7].into()));
    send(&mut host, b"ghi").await;
    expect_binary(&mut helper, b"ghi").await;
}

#[tokio::test]
async fn shutdown_ends_run_and_every_connection() {
    let relay = start(RelayLimits::default()).await;
    let mut waiting = tcp(relay.addr, sid(1), Role::Host).await;
    let mut host = tcp(relay.addr, sid(2), Role::Host).await;
    let mut helper = tcp(relay.addr, sid(2), Role::Helper).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;

    relay.stop.send(()).unwrap();
    relay.done.await.unwrap().unwrap();
    for ws in [&mut waiting, &mut host, &mut helper] {
        assert!(!matches!(ws.next().await, Some(Ok(_))));
    }
    // Cancelled connections gave their slots back.
    let mut again = upgrade(serve_duplex(&relay.core, PEER), url(sid(2), Role::Host)).await;
    let mut other = join(&relay.core, sid(2), Role::Helper).await;
    expect_paired(&mut again).await;
    expect_paired(&mut other).await;
}

#[tokio::test]
async fn both_receive_paired_before_any_payload() {
    let core = open(RelayLimits::default());
    let mut host = join(&core, sid(1), Role::Host).await;
    let mut helper = join(&core, sid(1), Role::Helper).await;
    // Sent before the sender has even read that it is paired.
    send(&mut helper, b"from helper").await;
    expect_paired(&mut host).await;
    send(&mut host, b"from host").await;
    expect_binary(&mut host, b"from helper").await;
    expect_paired(&mut helper).await;
    expect_binary(&mut helper, b"from host").await;
}

#[tokio::test(start_paused = true)]
async fn helper_without_host_gets_no_host_after_grace() {
    let core = open(RelayLimits::default());
    let mut helper = join(&core, sid(1), Role::Helper).await;
    advance(PAIRING_GRACE - Duration::from_millis(1)).await;
    settle().await;
    assert!(helper.next().now_or_never().is_none(), "closed too early");
    advance(Duration::from_millis(1)).await;
    assert_eq!(expect_close(&mut helper).await, close::NO_HOST);
}

#[tokio::test(start_paused = true)]
async fn helper_arriving_first_is_paired_when_host_registers_within_grace() {
    let core = open(RelayLimits::default());
    let mut helper = join(&core, sid(1), Role::Helper).await;
    advance(PAIRING_GRACE - Duration::from_millis(1)).await;
    let mut host = join(&core, sid(1), Role::Host).await;
    expect_paired(&mut helper).await;
    expect_paired(&mut host).await;

    // The grace period no longer applies.
    advance(PAIRING_GRACE * 2).await;
    send(&mut host, b"abc").await;
    expect_binary(&mut helper, b"abc").await;
}

#[tokio::test(start_paused = true)]
async fn second_host_for_same_session_is_conflict() {
    let core = open(RelayLimits::default());
    let mut first = join(&core, sid(1), Role::Host).await;
    let mut second = join(&core, sid(1), Role::Host).await;
    assert_eq!(expect_close(&mut second).await, close::CONFLICT);

    let mut helper = join(&core, sid(1), Role::Helper).await;
    expect_paired(&mut first).await;
    expect_paired(&mut helper).await;

    let mut third = join(&core, sid(1), Role::Host).await;
    assert_eq!(expect_close(&mut third).await, close::CONFLICT);
    send(&mut first, b"still here").await;
    expect_binary(&mut helper, b"still here").await;
}

/// The relay goes on reading for a while: closed on what is still under way, a
/// TCP connection is reset, and the reason may be lost with it.
#[tokio::test(start_paused = true)]
async fn a_refused_peer_that_still_sends_learns_the_reason() {
    let core = open(RelayLimits::default());
    let _first = join(&core, sid(1), Role::Host).await;
    let mut second = join(&core, sid(1), Role::Host).await;
    send(&mut second, b"already under way").await;
    assert_eq!(expect_close(&mut second).await, close::CONFLICT);
}

#[tokio::test(start_paused = true)]
async fn second_helper_while_paired_is_no_host() {
    let core = open(RelayLimits::default());
    let (mut host, mut helper) = pair(&core, sid(1)).await;
    let mut second = join(&core, sid(1), Role::Helper).await;
    advance(PAIRING_GRACE).await;
    assert_eq!(expect_close(&mut second).await, close::NO_HOST);
    send(&mut host, b"abc").await;
    expect_binary(&mut helper, b"abc").await;
}

/// A stranger cannot tell an unknown session from one that has a helper.
#[tokio::test(start_paused = true)]
async fn surplus_helper_looks_like_a_helper_for_an_unknown_session() {
    let core = open(RelayLimits::default());
    let (_host, _helper) = pair(&core, sid(1)).await;
    let mut first_waiting = join(&core, sid(2), Role::Helper).await;

    let started = Instant::now();
    let mut unknown = join(&core, sid(3), Role::Helper).await;
    let mut busy = join(&core, sid(1), Role::Helper).await;
    let mut queued = join(&core, sid(2), Role::Helper).await;

    advance(PAIRING_GRACE - Duration::from_millis(1)).await;
    settle().await;
    for ws in [&mut unknown, &mut busy, &mut queued] {
        assert!(ws.next().now_or_never().is_none(), "closed too early");
    }
    advance(Duration::from_millis(1)).await;
    for ws in [&mut first_waiting, &mut unknown, &mut busy, &mut queued] {
        assert_eq!(expect_close(ws).await, close::NO_HOST);
    }
    assert_eq!(started.elapsed(), PAIRING_GRACE);
}

#[tokio::test(start_paused = true)]
async fn surplus_helper_does_not_displace_the_waiting_one() {
    let core = open(RelayLimits::default());
    let mut first = join(&core, sid(1), Role::Helper).await;
    let mut second = join(&core, sid(1), Role::Helper).await;
    let mut host = join(&core, sid(1), Role::Host).await;
    expect_paired(&mut first).await;
    expect_paired(&mut host).await;
    advance(PAIRING_GRACE).await;
    assert_eq!(expect_close(&mut second).await, close::NO_HOST);
}

#[tokio::test(start_paused = true)]
async fn closing_one_side_closes_the_other() {
    let core = open(RelayLimits::default());

    let (mut host, mut helper) = pair(&core, sid(1)).await;
    host.close(None).await.unwrap();
    assert_eq!(expect_close(&mut helper).await, NORMAL);

    let (mut host, mut helper) = pair(&core, sid(2)).await;
    helper.close(None).await.unwrap();
    assert_eq!(expect_close(&mut host).await, NORMAL);

    // Vanishing without a close frame is the same.
    let (host, mut helper) = pair(&core, sid(3)).await;
    drop(host);
    assert_eq!(expect_close(&mut helper).await, NORMAL);
}

#[tokio::test(start_paused = true)]
async fn waiting_host_times_out() {
    let limits = RelayLimits::default();
    assert_eq!(limits.invite_wait, Duration::from_secs(15 * 60));
    let core = open(limits);
    let mut host = join(&core, sid(1), Role::Host).await;
    advance(Duration::from_secs(15 * 60) - Duration::from_millis(1)).await;
    settle().await;
    assert!(host.next().now_or_never().is_none(), "closed too early");
    advance(Duration::from_millis(1)).await;
    assert_eq!(expect_close(&mut host).await, close::WAIT_TIMEOUT);

    pair(&core, sid(1)).await;
}

#[tokio::test(start_paused = true)]
async fn session_ends_at_max_bytes_and_max_duration() {
    let core = open(RelayLimits {
        max_bytes: 10,
        ..RelayLimits::default()
    });
    let (mut host, mut helper) = pair(&core, sid(1)).await;
    send(&mut host, b"123456").await;
    expect_binary(&mut helper, b"123456").await;
    // Both directions count together; the limit itself is still allowed.
    send(&mut helper, b"7890").await;
    expect_binary(&mut host, b"7890").await;
    send(&mut helper, b"x").await;
    assert_eq!(expect_close(&mut host).await, close::SESSION_LIMIT);
    assert_eq!(expect_close(&mut helper).await, close::SESSION_LIMIT);

    let core = open(RelayLimits::default());
    let (mut host, mut helper) = pair(&core, sid(1)).await;
    advance(Duration::from_secs(8 * 60 * 60) - Duration::from_millis(1)).await;
    send(&mut host, b"abc").await;
    expect_binary(&mut helper, b"abc").await;
    advance(Duration::from_millis(1)).await;
    assert_eq!(expect_close(&mut host).await, close::SESSION_LIMIT);
    assert_eq!(expect_close(&mut helper).await, close::SESSION_LIMIT);
}

/// A peer that stops reading must not hold the session once the other side has
/// left: the relay is then blocked sending and hears nothing from that side.
#[tokio::test(start_paused = true)]
async fn a_stuck_send_ends_the_pair_after_the_send_timeout() {
    let core = open(RelayLimits {
        per_address: 2,
        ..RelayLimits::default()
    });
    let (mut host, _helper_unread) = pair(&core, sid(1)).await;
    let flood = tokio::spawn(async move {
        while host
            .send(Message::binary(vec![0; MAX_WS_MESSAGE]))
            .await
            .is_ok()
        {}
    });
    settle().await;
    assert!(!flood.is_finished());
    // The host vanishes.
    flood.abort();
    let _ = flood.await;
    settle().await;

    advance(Duration::from_secs(30)).await;
    settle().await;
    let mut again = join_from(&core, OTHER_PEER, sid(1), Role::Host).await;
    assert!(again.next().now_or_never().is_none(), "session still held");
    // Both places of the first pair's address are free again once the close
    // frame to the unread peer has been given up on.
    advance(Duration::from_secs(5)).await;
    settle().await;
    pair(&core, sid(2)).await;
    assert_eq!(core.usage().connections, 3);
}

/// The pair of a helper that has left, over paths that hold little, while it and
/// the host were both writing and neither was reading. The host goes on writing
/// `left` messages before it reads, as russh does.
async fn left_while_both_wrote(core: &RelayCore, left: usize) -> Client {
    const PIPE: usize = 1024;
    let mut host = upgrade(serve_pipe(core, PEER, PIPE), url(sid(1), Role::Host)).await;
    let mut helper = upgrade(serve_pipe(core, PEER, PIPE), url(sid(1), Role::Helper)).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;
    let writing = tokio::spawn(async move {
        for _ in 0..left {
            let message = Message::binary(vec![0; MAX_WS_MESSAGE]);
            if host.send(message).await.is_err() {
                break;
            }
        }
        host
    });
    let leaving = tokio::spawn(async move {
        while helper
            .send(Message::binary(vec![1; MAX_WS_MESSAGE]))
            .await
            .is_ok()
        {}
    });
    settle().await;
    assert!(!writing.is_finished() && !leaving.is_finished());
    leaving.abort();
    let _ = leaving.await;
    writing.await.unwrap()
}

/// A peer that is held up in a write takes the close only once its write is
/// through, so the relay has to take what it sends, although nobody is left to
/// get it.
#[tokio::test(start_paused = true)]
async fn a_peer_held_up_in_a_write_learns_of_the_end_at_once() {
    let core = open(RelayLimits::default());
    let began = Instant::now();
    let mut host = left_while_both_wrote(&core, 16).await;
    // What the helper had sent by then comes first.
    let code = loop {
        match next_message(&mut host).await {
            Message::Binary(payload) => assert!(payload.iter().all(|&byte| byte == 1)),
            Message::Close(Some(frame)) => break u16::from(frame.code),
            other => panic!("expected the end, got {other:?}"),
        }
    };
    assert_eq!(code, NORMAL);
    assert_eq!(began.elapsed(), Duration::ZERO);
}

/// A send to a side that has left fails, and what it said last, its goodbye
/// among it, is still on its way to the other side, which is held up in a write
/// and reads nothing yet. That has to arrive all the same.
#[tokio::test(start_paused = true)]
async fn what_a_side_said_before_it_left_still_arrives() {
    const LAST: usize = 20;
    let core = open(RelayLimits::default());
    let began = Instant::now();
    let mut host = upgrade(serve_pipe(&core, PEER, 1024), url(sid(1), Role::Host)).await;
    // Has room for all that the helper says at the end.
    let mut helper = join(&core, sid(1), Role::Helper).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;
    let writing = tokio::spawn(async move {
        for _ in 0..16 {
            send(&mut host, &[0; MAX_WS_MESSAGE]).await;
        }
        host
    });
    settle().await;
    assert!(!writing.is_finished());
    for _ in 0..LAST {
        send(&mut helper, &[1; 1000]).await;
    }
    send(&mut helper, b"goodbye").await;
    let _ = helper.close(None).await;
    settle().await;
    drop(helper);

    let mut host = writing.await.unwrap();
    for _ in 0..LAST {
        expect_binary(&mut host, &[1; 1000]).await;
    }
    expect_binary(&mut host, b"goodbye").await;
    assert_eq!(expect_close(&mut host).await, NORMAL);
    assert_eq!(began.elapsed(), Duration::ZERO);
}

/// Taking what a peer sends does not let it stay: one that never stops sending
/// and never reads has the same time as one that is silent, and that time is all
/// there is, however much of it went by before the relay came to its close.
#[tokio::test(start_paused = true)]
async fn a_peer_that_goes_on_sending_is_dropped_after_the_close_timeout() {
    let core = open(RelayLimits::default());
    let flood = tokio::spawn({
        let core = core.clone();
        async move { left_while_both_wrote(&core, usize::MAX).await }
    });
    settle().await;
    settle().await;
    advance(Duration::from_millis(4_999)).await;
    settle().await;
    assert_eq!(core.usage().connections, 2, "dropped too early");
    assert!(!flood.is_finished());
    advance(Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(core.usage().connections, 0, "still there");
    assert!(flood.is_finished());
}

/// A relay that waited for one direction's send before reading the other would
/// deadlock two peers that both write before they read.
#[tokio::test(start_paused = true)]
async fn a_blocked_direction_does_not_block_the_other() {
    let core = open(RelayLimits::default());
    let (host, helper) = pair(&core, sid(1)).await;
    let (mut host_tx, _host_rx_unread) = host.split();
    let flood = tokio::spawn(async move {
        while host_tx
            .send(Message::binary(vec![0; MAX_WS_MESSAGE]))
            .await
            .is_ok()
        {}
    });
    settle().await;
    assert!(!flood.is_finished());
    // Now the helper floods towards the host, which never reads, so that
    // direction is stuck as well ...
    let (mut helper_tx, mut helper_rx) = helper.split();
    let back = tokio::spawn(async move {
        while helper_tx
            .send(Message::binary(vec![1; MAX_WS_MESSAGE]))
            .await
            .is_ok()
        {}
    });
    settle().await;
    assert!(!back.is_finished());
    // ... and host to helper must still flow.
    let started = Instant::now();
    for _ in 0..32 {
        let message = helper_rx.next().await.unwrap().unwrap();
        assert_eq!(message.len(), MAX_WS_MESSAGE);
    }
    assert_eq!(started.elapsed(), Duration::ZERO);
    back.abort();
    flood.abort();
}

#[tokio::test(start_paused = true)]
async fn wrong_or_missing_token_is_unauthorized() {
    let token = "t".repeat(MAX_ACCESS_TOKEN_LEN);
    let core = RelayCore::new(
        Arc::new(TokenAdmission(AccessToken::parse(&token).unwrap())),
        RelayLimits::default(),
    );
    let connect = async |role: Role, values: &[String]| {
        let mut request = url(sid(1), role).into_client_request().unwrap();
        for value in values {
            request
                .headers_mut()
                .append(AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        upgrade(serve_duplex(&core, PEER), request).await
    };
    let good = format!("Bearer {token}");

    for bad in [
        vec![],
        vec!["Bearer wrong".to_owned()],
        vec![token.clone()],
        vec![format!("bearer {token}")],
        vec![format!("Basic {token}")],
        vec![format!("Bearer  {token}")],
        vec![format!("{good}x")],
        vec![format!("Bearer {}", &token[1..])],
        vec![good.clone(), good.clone()],
    ] {
        for role in [Role::Host, Role::Helper] {
            let mut client = connect(role, &bad).await;
            assert_eq!(expect_close(&mut client).await, close::UNAUTHORIZED);
        }
    }

    let mut host = connect(Role::Host, std::slice::from_ref(&good)).await;
    settle().await;
    let mut helper = connect(Role::Helper, &[good]).await;
    expect_paired(&mut host).await;
    expect_paired(&mut helper).await;
}

#[tokio::test]
async fn per_address_limit() {
    assert_eq!(RelayLimits::default().per_address, 20);
    let relay = start(RelayLimits::default()).await;
    let mut held = Vec::new();
    for n in 0..20 {
        held.push(tcp(relay.addr, sid(n), Role::Host).await);
    }
    let mut over = tcp(relay.addr, sid(100), Role::Host).await;
    assert_eq!(expect_close(&mut over).await, close::LIMIT);

    // Another address is not affected.
    let mut elsewhere = join_from(&relay.core, OTHER_PEER, sid(101), Role::Host).await;
    assert!(elsewhere.next().now_or_never().is_none());

    // A connection that ends gives its place back.
    let mut gone = held.pop().unwrap();
    gone.close(None).await.unwrap();
    while let Some(Ok(_)) = gone.next().await {}
    let mut next = tcp(relay.addr, sid(102), Role::Host).await;
    let mut helper = join_from(&relay.core, OTHER_PEER, sid(102), Role::Helper).await;
    expect_paired(&mut next).await;
    expect_paired(&mut helper).await;
}

#[tokio::test(start_paused = true)]
async fn refused_connections_are_bounded_too() {
    let core = open(RelayLimits {
        per_address: 1,
        ..RelayLimits::default()
    });
    // One admitted and one being refused, both stuck in the handshake.
    let _admitted = serve_duplex(&core, PEER);
    let _refused = serve_duplex(&core, PEER);
    settle().await;
    let mut dropped = serve_duplex(&core, PEER);
    let started = Instant::now();
    assert_eq!(dropped.read(&mut [0; 1]).await.unwrap(), 0);
    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn an_unfinished_handshake_is_dropped_and_frees_its_place() {
    let core = open(RelayLimits {
        per_address: 1,
        ..RelayLimits::default()
    });
    let mut slow = serve_duplex(&core, PEER);
    slow.write_all(b"GET /v1/session/").await.unwrap();
    let started = Instant::now();
    assert_eq!(slow.read(&mut [0; 1]).await.unwrap(), 0);
    assert_eq!(started.elapsed(), CONNECT_TIMEOUT);

    let mut host = join(&core, sid(1), Role::Host).await;
    assert!(host.next().now_or_never().is_none());
}

#[tokio::test(start_paused = true)]
async fn a_bad_path_is_not_found() {
    let core = open(RelayLimits::default());
    for path in [
        "/",
        "/v1/session/00?role=host",
        "/v1/session/00000000000000000000000000000000?role=admin",
    ] {
        let stream = serve_duplex(&core, PEER);
        match client_async(format!("ws://relay.test{path}"), stream).await {
            Err(Error::Http(response)) => {
                assert_eq!(response.status().as_u16(), 404);
                assert!(response.body().as_ref().is_none_or(Vec::is_empty));
            }
            other => panic!("expected 404 for {path}, got {other:?}"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn oversized_and_text_messages_close_the_pair() {
    let core = open(RelayLimits::default());

    let (mut host, mut helper) = pair(&core, sid(1)).await;
    let largest = vec![5; MAX_WS_MESSAGE];
    send(&mut host, &largest).await;
    expect_binary(&mut helper, &largest).await;
    // The relay may stop reading before the whole message is written.
    let _ = host
        .send(Message::binary(vec![5; MAX_WS_MESSAGE + 1]))
        .await;
    assert_eq!(expect_close(&mut helper).await, TOO_BIG);
    // The offender is told the same.
    assert_eq!(expect_close(&mut host).await, TOO_BIG);

    let (mut host, mut helper) = pair(&core, sid(2)).await;
    helper.send(Message::text("paired")).await.unwrap();
    assert_eq!(expect_close(&mut host).await, UNSUPPORTED);
    assert_eq!(expect_close(&mut helper).await, UNSUPPORTED);
}

#[tokio::test(start_paused = true)]
async fn a_message_before_pairing_closes_the_connection_and_frees_the_slot() {
    let core = open(RelayLimits::default());
    for (n, message) in [Message::binary(vec![1]), Message::text("x")]
        .into_iter()
        .enumerate()
    {
        let session = sid(u8::try_from(n).unwrap());
        for role in [Role::Host, Role::Helper] {
            let mut early = join(&core, session, role).await;
            early.send(message.clone()).await.unwrap();
            assert_eq!(expect_close(&mut early).await, UNSUPPORTED);
        }
        pair(&core, session).await;
    }
}

#[tokio::test(start_paused = true)]
async fn host_can_register_again_after_pair_ends() {
    let core = open(RelayLimits::default());
    let (mut host, mut helper) = pair(&core, sid(1)).await;
    helper.close(None).await.unwrap();
    assert_eq!(expect_close(&mut host).await, NORMAL);
    let (mut host, mut helper) = pair(&core, sid(1)).await;
    send(&mut host, b"abc").await;
    expect_binary(&mut helper, b"abc").await;

    // A waiting host that vanishes releases the session as well.
    let waiting = join(&core, sid(2), Role::Host).await;
    drop(waiting);
    settle().await;
    pair(&core, sid(2)).await;
}

/// Connects with `X-Forwarded-For` header lines and says whether the relay let
/// the connection wait or turned it away as one too many.
async fn admitted(core: &RelayCore, peer: IpAddr, n: u8, forwarded: &[&str]) -> Option<Client> {
    let mut request = url(sid(n), Role::Host).into_client_request().unwrap();
    for value in forwarded {
        request
            .headers_mut()
            .append("x-forwarded-for", HeaderValue::from_str(value).unwrap());
    }
    let mut client = upgrade(serve_duplex(core, peer), request).await;
    settle().await;
    match client.next().now_or_never() {
        None => Some(client),
        Some(_) => None,
    }
}

fn one_per_address(client_address: ClientAddress) -> RelayCore {
    open(RelayLimits {
        per_address: 1,
        client_address,
        ..RelayLimits::default()
    })
}

#[tokio::test(start_paused = true)]
async fn by_default_x_forwarded_for_is_ignored() {
    assert_eq!(RelayLimits::default().client_address, ClientAddress::Peer);
    let core = one_per_address(ClientAddress::Peer);
    let _first = admitted(&core, PEER, 1, &["203.0.113.1"]).await.unwrap();
    assert!(admitted(&core, PEER, 2, &["203.0.113.2"]).await.is_none());
}

#[tokio::test(start_paused = true)]
async fn behind_a_proxy_each_forwarded_client_is_counted_separately() {
    let core = one_per_address(ClientAddress::ForwardedFor);
    let _one = admitted(&core, PEER, 1, &["203.0.113.1"]).await.unwrap();
    let _two = admitted(&core, PEER, 2, &["203.0.113.2"]).await.unwrap();
    // Earlier entries are whatever the client claimed.
    let spoofed = ["198.51.100.7, 203.0.113.1"];
    assert!(admitted(&core, PEER, 3, &spoofed).await.is_none());
    let two_lines = ["198.51.100.8", "203.0.113.2"];
    assert!(admitted(&core, PEER, 4, &two_lines).await.is_none());
    // Without a usable entry the connection counts as the proxy's own.
    let _three = admitted(&core, PEER, 5, &["garbage"]).await.unwrap();
    assert!(admitted(&core, PEER, 6, &[]).await.is_none());
    assert!(
        admitted(&core, OTHER_PEER, 7, &["203.0.113.1"])
            .await
            .is_none()
    );
}

#[tokio::test(start_paused = true)]
async fn ipv6_clients_are_counted_by_their_64_prefix() {
    let core = one_per_address(ClientAddress::Peer);
    let address = |text: &str| text.parse::<IpAddr>().unwrap();
    let _one = admitted(&core, address("2001:db8:0:1::1"), 1, &[])
        .await
        .unwrap();
    assert!(
        admitted(&core, address("2001:db8:0:1::2"), 2, &[])
            .await
            .is_none()
    );
    let _two = admitted(&core, address("2001:db8:0:2::1"), 3, &[])
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_limit_of_zero_drops_everything_and_keeps_no_record() {
    let core = open(RelayLimits {
        per_address: 0,
        ..RelayLimits::default()
    });
    let mut stream = serve_duplex(&core, PEER);
    assert_eq!(stream.read(&mut [0; 1]).await.unwrap(), 0);
    settle().await;
    assert_eq!(core.usage(), Usage::default());
}

/// What the tests read to see that nothing is left behind has to count what is
/// there.
#[tokio::test(start_paused = true)]
async fn usage_counts_sessions_connections_and_clients() {
    let core = open(RelayLimits::default());
    let _pair = pair(&core, sid(1)).await;
    let _waiting = join_from(&core, OTHER_PEER, sid(2), Role::Host).await;
    assert_eq!(
        core.usage(),
        Usage {
            slots: 2,
            connections: 3,
            addresses: 2,
        }
    );
}

/// The global cap counts handshaking, waiting and paired connections.
#[tokio::test(start_paused = true)]
async fn all_connections_together_are_capped() {
    assert_eq!(RelayLimits::default().max_connections, 4096);
    for client_address in [ClientAddress::Peer, ClientAddress::ForwardedFor] {
        let core = open(RelayLimits {
            max_connections: 2,
            client_address,
            ..RelayLimits::default()
        });
        let started = Instant::now();
        let expect_dropped = async |peer| {
            let mut stream = serve_duplex(&core, peer);
            assert_eq!(stream.read(&mut [0; 1]).await.unwrap(), 0);
        };

        // Handshaking and waiting.
        let waiting = join(&core, sid(1), Role::Host).await;
        let handshaking = serve_duplex(&core, OTHER_PEER);
        settle().await;
        expect_dropped("192.0.2.3".parse().unwrap()).await;
        drop((waiting, handshaking));
        settle().await;
        assert_eq!(core.usage(), Usage::default());

        // Paired.
        let (mut host, mut helper) = pair(&core, sid(2)).await;
        expect_dropped(OTHER_PEER).await;
        assert_eq!(started.elapsed(), Duration::ZERO);
        host.close(None).await.unwrap();
        assert_eq!(expect_close(&mut helper).await, NORMAL);
        while let Some(Ok(_)) = host.next().await {}
        settle().await;
        assert_eq!(core.usage(), Usage::default());
    }
}

/// Connects and says whether the relay paired this side. A side that is not
/// paired must be refused with the code for a wait that ran out.
async fn paired_or_timed_out(stream: DuplexStream, session: SessionId, role: Role) -> bool {
    let mut client = upgrade(stream, url(session, role)).await;
    let paired = match next_message(&mut client).await {
        Message::Text(text) => {
            assert_eq!(text.as_str(), PAIRED);
            client.close(None).await.unwrap();
            true
        }
        Message::Close(Some(frame)) => {
            let expected = match role {
                Role::Host => close::WAIT_TIMEOUT,
                Role::Helper => close::NO_HOST,
            };
            assert_eq!(u16::from(frame.code), expected);
            false
        }
        other => panic!("unexpected {other:?}"),
    };
    while let Some(Ok(_)) = client.next().await {}
    paired
}

/// Deadlines race the hand-over of the second socket to the waiting side. The
/// interleaving differs from run to run; that both sides of a session get the
/// same answer, and that nothing is left behind, must not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_deadlines_never_split_a_pair() {
    const WAIT: Duration = Duration::from_millis(3);
    let core = open(RelayLimits {
        invite_wait: WAIT,
        pairing_grace: WAIT,
        per_address: u32::MAX,
        ..RelayLimits::default()
    });
    for batch in 0..25_u64 {
        let mut sessions = Vec::new();
        for n in 0..16_u64 {
            let i = batch * 16 + n;
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&i.to_le_bytes());
            let session = SessionId::from_bytes(bytes);
            // The late side arrives around the moment the early one gives up.
            let late = Duration::from_millis(i % 6);
            let roles = if i % 2 == 0 {
                [Role::Host, Role::Helper]
            } else {
                [Role::Helper, Role::Host]
            };
            let sides = roles.into_iter().zip([Duration::ZERO, late]);
            let sides: Vec<_> = sides
                .map(|(role, delay)| {
                    let core = core.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let (ours, theirs) = duplex(4096);
                        let served = tokio::spawn(async move { core.serve(theirs, PEER).await });
                        let paired = paired_or_timed_out(ours, session, role).await;
                        served.await.unwrap();
                        paired
                    })
                })
                .collect();
            sessions.push(sides);
        }
        for sides in sessions {
            let mut paired = Vec::new();
            for side in sides {
                paired.push(side.await.unwrap());
            }
            assert_eq!(paired[0], paired[1], "one side paired, the other not");
        }
    }
    assert_eq!(core.usage(), Usage::default());
}

/// The whole answer to a health check.
const HEALTHY: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\
                       Cache-Control: no-store\r\nConnection: close\r\n\r\nok\n";
/// The whole answer to any other request that is not a WebSocket upgrade.
const NOTHING_HERE: &str = "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\n\
                            Content-Length: 10\r\nCache-Control: no-store\r\n\
                            Connection: close\r\n\r\nnot found\n";
/// What makes a request a WebSocket upgrade.
const UPGRADE: &str = "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
                       Sec-WebSocket-Key: AAAAAAAAAAAAAAAAAAAAAA==\r\n";

fn with_token(token: &str) -> RelayCore {
    let token = AccessToken::parse(token).unwrap();
    RelayCore::new(Arc::new(TokenAdmission(token)), RelayLimits::default())
}

/// Sends these bytes and returns all that comes back until the relay closes.
async fn exchange(core: &RelayCore, request: &str) -> String {
    let mut stream = serve_duplex(core, PEER);
    // The relay may stop reading before everything is written.
    let _ = stream.write_all(request.as_bytes()).await;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    answer
}

/// A request without a body, with these header lines.
async fn ask(core: &RelayCore, line: &str, headers: &str) -> String {
    exchange(
        core,
        &format!("{line}\r\nHost: relay.test\r\n{headers}\r\n"),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_health_check_gets_the_same_bytes_whatever_the_relay_holds_and_whatever_the_token() {
    let started = Instant::now();
    let idle = open(RelayLimits::default());
    let busy = open(RelayLimits::default());
    let _pair = pair(&busy, sid(1)).await;
    let _waiting = join(&busy, sid(2), Role::Host).await;
    for core in [idle, busy, with_token("secret")] {
        for headers in [
            "",
            "Authorization: Bearer secret\r\n",
            "Authorization: Bearer wrong\r\n",
            "Authorization: Basic x\r\nAuthorization: y\r\n",
            "Connection: keep-alive\r\nX-Forwarded-For: 203.0.113.1\r\n",
        ] {
            for line in ["GET /health HTTP/1.1", "GET /health HTTP/1.0"] {
                assert_eq!(ask(&core, line, headers).await, HEALTHY, "{line} {headers}");
            }
        }
    }
    assert_eq!(started.elapsed(), Duration::ZERO, "closed at once");
}

#[tokio::test(start_paused = true)]
async fn every_other_plain_request_gets_one_and_the_same_not_found() {
    let started = Instant::now();
    let token = "Authorization: Bearer secret\r\n";
    let core = with_token("secret");
    let mut request = url(sid(1), Role::Host).into_client_request().unwrap();
    let value = HeaderValue::from_static("Bearer secret");
    request.headers_mut().insert(AUTHORIZATION, value);
    let mut host = upgrade(serve_duplex(&core, PEER), request).await;
    settle().await;

    let (taken, free) = (sid(1), sid(9));
    for path in [
        "/",
        "*",
        "/health/",
        "/health/x",
        "/health?",
        "/health?x=1",
        "/healthy",
        "/Health",
        "//health",
        "/%68ealth",
        "http://relay.test/health",
        // Targets that are no URI to the HTTP library.
        "/<x>",
        "/?q=<a>",
        "/?q=\"a\"",
        "/health?<",
        "/`x`",
        "http://",
        "/v1/session/",
        &relay_path(&taken, Role::Host),
        &relay_path(&taken, Role::Helper),
        &relay_path(&free, Role::Host),
        &relay_path(&free, Role::Helper),
    ] {
        for headers in ["", token, "Authorization: Bearer wrong\r\n"] {
            let answer = ask(&core, &format!("GET {path} HTTP/1.1"), headers).await;
            assert_eq!(answer, NOTHING_HERE, "{path} {headers}");
        }
    }
    for method in ["POST", "PUT", "DELETE", "OPTIONS", "get", "BREW"] {
        for path in ["/health", "/", &relay_path(&taken, Role::Helper)] {
            // An upgrade is a GET.
            for headers in ["", token, UPGRADE] {
                let answer = ask(&core, &format!("{method} {path} HTTP/1.1"), headers).await;
                assert_eq!(answer, NOTHING_HERE, "{method} {path} {headers}");
            }
        }
    }
    assert!(host.next().now_or_never().is_none(), "the host still waits");
    assert_eq!(started.elapsed(), Duration::ZERO, "closed at once");
}

#[tokio::test(start_paused = true)]
async fn a_head_request_gets_the_answer_to_get_without_its_body() {
    let core = open(RelayLimits::default());
    let health = ask(&core, "HEAD /health HTTP/1.1", "").await;
    assert_eq!(health, HEALTHY.strip_suffix("ok\n").unwrap());
    let session = format!("HEAD {} HTTP/1.1", relay_path(&sid(1), Role::Host));
    for line in ["HEAD / HTTP/1.1", "HEAD /health?x HTTP/1.1", &session] {
        let answer = ask(&core, line, "").await;
        assert_eq!(answer, NOTHING_HERE.strip_suffix("not found\n").unwrap());
    }
}

/// The relay answers on the head of the request and waits for nothing more.
#[tokio::test(start_paused = true)]
async fn a_body_is_not_waited_for() {
    let started = Instant::now();
    let core = open(RelayLimits::default());
    for (line, expected) in [
        ("GET /health HTTP/1.1", HEALTHY),
        ("POST /health HTTP/1.1", NOTHING_HERE),
        ("GET / HTTP/1.1", NOTHING_HERE),
    ] {
        for begun in ["", "abc", "\r\n\r\n"] {
            let request = format!("{line}\r\nContent-Length: 1000\r\n\r\n{begun}");
            assert_eq!(exchange(&core, &request).await, expected, "{request}");
        }
    }
    assert_eq!(started.elapsed(), Duration::ZERO);
}

/// What an upgrade gets has not changed with the answers to plain requests.
#[tokio::test(start_paused = true)]
async fn an_upgrade_on_the_health_path_is_an_unknown_path() {
    let core = with_token("secret");
    for path in ["/health", "/", "/health/x", "/v1/session/00?role=host"] {
        for token in ["", "Authorization: Bearer secret\r\n"] {
            let headers = format!("{UPGRADE}{token}");
            let answer = ask(&core, &format!("GET {path} HTTP/1.1"), &headers).await;
            assert_eq!(answer, "HTTP/1.1 404 Not Found\r\n\r\n", "{path}");
        }
    }
}

/// An upgrade that lacks something is no upgrade, on whatever path.
#[tokio::test(start_paused = true)]
async fn an_incomplete_upgrade_is_a_plain_request() {
    let core = open(RelayLimits::default());
    for missing in UPGRADE.split_inclusive("\r\n") {
        let headers = UPGRADE.replace(missing, "");
        let line = format!("GET {} HTTP/1.1", relay_path(&sid(1), Role::Host));
        assert_eq!(ask(&core, &line, &headers).await, NOTHING_HERE);
        let health = ask(&core, "GET /health HTTP/1.1", &headers).await;
        assert_eq!(health, HEALTHY);
    }
    // Nor is one in HTTP/1.0, which has none.
    let health = ask(&core, "GET /health HTTP/1.0", UPGRADE).await;
    assert_eq!(health, HEALTHY);
}

#[tokio::test(start_paused = true)]
async fn what_is_no_whole_request_within_the_limits_is_closed_without_an_answer() {
    let core = open(RelayLimits::default());
    let started = Instant::now();
    let session = relay_path(&sid(1), Role::Host);
    for request in [
        // Over 64 KiB in all, and over 124 header lines.
        format!("GET /health HTTP/1.1\r\nX: {}\r\n\r\n", "x".repeat(65_536)),
        format!("GET /health HTTP/1.1\r\n{}\r\n", "X: y\r\n".repeat(125)),
        // No HTTP/1.
        "GET /health\r\n\r\n".to_owned(),
        "GET /health HTTP/2.0\r\n\r\n".to_owned(),
        "\u{16}\u{3}\u{1}\r\n\r\n".to_owned(),
        // An upgrade whose target is no URI.
        format!("GET /<x> HTTP/1.1\r\n{UPGRADE}\r\n"),
        format!("GET /health?< HTTP/1.1\r\n{UPGRADE}\r\n"),
        // An upgrade that goes on before it was answered.
        format!("GET {session} HTTP/1.1\r\n{UPGRADE}\r\nearly"),
        format!("GET /health HTTP/1.1\r\n{UPGRADE}\r\nearly"),
    ] {
        let begins: String = request.chars().take(60).collect();
        assert_eq!(exchange(&core, &request).await, "", "{begins}");
    }
    assert_eq!(started.elapsed(), Duration::ZERO);

    let slow = exchange(&core, "GET /health HTTP/1.1\r\nHost: relay.test\r\n").await;
    assert_eq!(slow, "");
    assert_eq!(started.elapsed(), CONNECT_TIMEOUT);
}

/// Reading a head in pieces costs the relay more than sending it does.
#[tokio::test(start_paused = true)]
async fn a_head_in_very_many_small_pieces_is_closed_without_an_answer() {
    let core = open(RelayLimits::default());
    let request = format!("GET /health HTTP/1.1\r\nX: {}\r\n\r\n", "x".repeat(100));
    let mut stream = serve_duplex(&core, PEER);
    for byte in request.as_bytes() {
        if stream.write_all(&[*byte]).await.is_err() {
            break;
        }
        settle().await;
    }
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert_eq!(answer, "");
}

/// A health check whose answer is not taken, so that it holds its places.
async fn stuck_health_check(core: &RelayCore, peer: IpAddr, client: &str) -> DuplexStream {
    let mut stream = serve_pipe(core, peer, 16);
    let request = format!("GET /health HTTP/1.1\r\nX-Forwarded-For: {client}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    settle().await;
    stream
}

#[tokio::test(start_paused = true)]
async fn a_plain_request_counts_against_its_client_until_it_is_over() {
    const CLIENT: &str = "203.0.113.1";
    for client_address in [ClientAddress::Peer, ClientAddress::ForwardedFor] {
        let core = one_per_address(client_address);
        let began = Instant::now();
        let _stuck = stuck_health_check(&core, PEER, CLIENT).await;
        assert_eq!(core.usage().addresses, 1);
        assert!(admitted(&core, PEER, 1, &[CLIENT]).await.is_none());
        let _other = admitted(&core, OTHER_PEER, 2, &["203.0.113.2"])
            .await
            .expect("another client is not affected");

        // One over the limit gets the same answer, which says nothing of it; so
        // many are being told that the next one is dropped.
        let health = format!("GET /health HTTP/1.1\r\nX-Forwarded-For: {CLIENT}\r\n\r\n");
        assert_eq!(exchange(&core, &health).await, HEALTHY);
        settle().await;
        let _over = stuck_health_check(&core, PEER, CLIENT).await;
        assert_eq!(exchange(&core, &health).await, "");

        // Not taking the answer does not keep the place.
        assert_eq!(began.elapsed(), Duration::ZERO);
        advance(CONNECT_TIMEOUT).await;
        settle().await;
        assert_eq!(core.usage().connections, 1);
        admitted(&core, PEER, 3, &[CLIENT])
            .await
            .expect("its place is free again");
    }
}

#[tokio::test(start_paused = true)]
async fn plain_requests_count_against_the_total() {
    let core = open(RelayLimits {
        max_connections: 1,
        ..RelayLimits::default()
    });
    let stuck = stuck_health_check(&core, PEER, "203.0.113.1").await;
    let mut dropped = serve_duplex(&core, OTHER_PEER);
    assert_eq!(dropped.read(&mut [0; 1]).await.unwrap(), 0);
    drop(stuck);
    settle().await;
    assert_eq!(core.usage(), Usage::default());
    assert_eq!(ask(&core, "GET /health HTTP/1.1", "").await, HEALTHY);
    settle().await;
    assert_eq!(core.usage(), Usage::default());
}

#[tokio::test]
async fn plain_requests_are_answered_and_closed_over_tcp() {
    let relay = start(RelayLimits::default()).await;
    for (line, expected) in [
        ("GET /health HTTP/1.1", HEALTHY),
        ("GET / HTTP/1.1", NOTHING_HERE),
    ] {
        let mut stream = TcpStream::connect(relay.addr).await.unwrap();
        let request = format!("{line}\r\nHost: relay.test\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut answer = String::new();
        let reading = stream.read_to_string(&mut answer);
        tokio::time::timeout(CONNECT_TIMEOUT / 2, reading)
            .await
            .expect("the relay closes")
            .unwrap();
        assert_eq!(answer, expected);
    }
}

/// Invariant 8: the relay cannot parse what it carries, because it does not
/// even link the code that could.
#[test]
fn relay_has_no_ssh_dependency() {
    let output = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let text = |v: &serde_json::Value| v.as_str().unwrap().to_owned();

    let names: HashMap<String, String> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (text(&p["id"]), text(&p["name"])))
        .collect();
    let nodes: HashMap<String, &serde_json::Value> = metadata["resolve"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (text(&n["id"]), n))
        .collect();
    let root = names
        .iter()
        .find(|(_, name)| *name == "reach-relay")
        .unwrap()
        .0;

    let mut seen = HashSet::new();
    let mut todo = vec![root.clone()];
    while let Some(id) = todo.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dep in nodes[&id]["deps"].as_array().unwrap() {
            // Dev-dependencies count only for the relay itself.
            let shipped = dep["dep_kinds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|k| k["kind"].as_str() != Some("dev"));
            if shipped || id == *root {
                todo.push(text(&dep["pkg"]));
            }
        }
    }

    let tree: HashSet<&str> = seen.iter().map(|id| names[id].as_str()).collect();
    assert!(tree.contains("reach-proto") && tree.contains("tokio-tungstenite"));
    for name in &tree {
        assert!(
            !name.starts_with("russh") && !name.starts_with("ssh-"),
            "reach-relay depends on {name}"
        );
        assert!(
            !name.starts_with("reach") || matches!(*name, "reach-relay" | "reach-proto"),
            "reach-relay depends on {name}"
        );
    }
}
