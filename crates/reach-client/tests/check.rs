//! Asking a relay whether it lets an address and access token in: against a real
//! relay over loopback, and against servers of the test for what is no relay.
//!
//! Every wait has a bound, so that a mistake fails a test instead of hanging it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use reach_client::{Checked, Trouble, check_relay};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::limits::CONNECT_TIMEOUT;
use reach_proto::setup::RelaySetup;
use reach_relay::{Admission, OpenAdmission, Relay, RelayCore, RelayLimits, TokenAdmission, Usage};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

/// How long anything in here may take before the test counts as hung.
const LIMIT: Duration = Duration::from_secs(20);

async fn soon<F: Future>(future: F) -> F::Output {
    timeout(LIMIT, future).await.expect("hung")
}

fn setup(relay: &str, token: Option<&str>) -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse(relay).unwrap(),
        access_token: token.map(|token| AccessToken::parse(token).unwrap()),
    }
}

/// A relay on a port of this computer that the system chose. It runs until the
/// test is over.
async fn start_relay(admission: Arc<dyn Admission>) -> (String, RelayCore) {
    let relay = Relay::bind(
        "127.0.0.1:0".parse().unwrap(),
        admission,
        RelayLimits::default(),
    )
    .await
    .unwrap();
    let address = format!("ws://{}", relay.local_addr());
    let core = relay.core();
    tokio::spawn(relay.run(std::future::pending()));
    (address, core)
}

async fn relay_that_wants(token: &str) -> (String, RelayCore) {
    start_relay(Arc::new(TokenAdmission(AccessToken::parse(token).unwrap()))).await
}

/// A listener of the test and its address as that of a relay.
async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("ws://{}", listener.local_addr().unwrap());
    (listener, address)
}

/// Takes one connection, answers its request with a web page and says which path
/// it asked for.
async fn answer_as_a_web_server(listener: &TcpListener) -> String {
    let (mut tcp, _): (TcpStream, _) = soon(listener.accept()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        assert!(head.len() < 4096, "a request without an end");
        head.push(soon(tcp.read_u8()).await.unwrap());
    }
    tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
        .await
        .unwrap();
    tcp.shutdown().await.unwrap();
    let head = String::from_utf8(head).unwrap();
    head.split(' ').nth(1).unwrap().to_owned()
}

#[tokio::test]
async fn the_check_tells_a_wrong_token_from_a_right_one() {
    let (closed, _) = relay_that_wants("right-token").await;
    for (token, expected) in [
        (Some("right-token"), Checked::Registered),
        (Some("wrong-token"), Checked::Unauthorized),
        (None, Checked::Unauthorized),
    ] {
        assert_eq!(soon(check_relay(&setup(&closed, token))).await, expected);
    }

    let (open, _) = start_relay(Arc::new(OpenAdmission)).await;
    assert_eq!(
        soon(check_relay(&setup(&open, None))).await,
        Checked::Registered
    );
}

#[tokio::test]
async fn the_check_leaves_nothing_at_the_relay() {
    let (address, core) = relay_that_wants("right-token").await;
    for (token, expected) in [
        ("right-token", Checked::Registered),
        ("wrong-token", Checked::Unauthorized),
    ] {
        let answer = soon(check_relay(&setup(&address, Some(token)))).await;
        assert_eq!(answer, expected);
        timeout(Duration::from_secs(1), async {
            while core.usage() != Usage::default() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("after {expected:?} the relay holds {:?}", core.usage()));
    }
}

/// The paused clock jumps to the next timer whenever all tasks wait, for a socket
/// too. So this measures the limit, whichever step the jump finds the check in.
#[tokio::test(start_paused = true)]
async fn the_check_is_over_within_its_limit() {
    let (listener, address) = listener().await;
    tokio::spawn(async move {
        let _held = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });
    let begun = Instant::now();
    let answer = timeout(CONNECT_TIMEOUT * 3, check_relay(&setup(&address, None)))
        .await
        .expect("no limit at all");
    let passed = begun.elapsed();
    assert_eq!(answer, Checked::NotAsked(Trouble::NoAnswer));
    assert!(passed <= CONNECT_TIMEOUT, "{passed:?}");
}

#[tokio::test]
async fn the_check_sends_no_token_to_a_certificate_that_is_not_trusted() {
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
    let (listener, _) = listener().await;
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        // The request line can only follow a completed handshake.
        acceptor.accept(tcp).await.map(drop)
    });

    let setup = setup(
        &format!("wss://localhost:{port}"),
        Some("never-shown-to-a-stranger"),
    );
    assert_eq!(
        soon(check_relay(&setup)).await,
        Checked::CertificateNotTrusted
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
async fn something_that_answers_but_not_as_a_relay_is_told_apart() {
    let (listener, address) = listener().await;
    let server = tokio::spawn(async move { answer_as_a_web_server(&listener).await });
    assert_eq!(
        soon(check_relay(&setup(&address, None))).await,
        Checked::NotARelay
    );
    soon(server).await.unwrap();
}

/// With one ID for all, two checks at the same time would refuse each other at the
/// relay, and a stranger could hold the place.
#[tokio::test]
async fn two_checks_use_two_session_ids() {
    let (listener, address) = listener().await;
    let server = tokio::spawn(async move {
        [
            answer_as_a_web_server(&listener).await,
            answer_as_a_web_server(&listener).await,
        ]
    });
    let setup = setup(&address, None);
    for _ in 0..2 {
        soon(check_relay(&setup)).await;
    }
    let paths = soon(server).await.unwrap();
    for path in &paths {
        let (_, role) = reach_proto::relay::parse_relay_path(path).unwrap();
        assert_eq!(role, reach_proto::relay::Role::Host);
    }
    assert_eq!(paths.iter().collect::<HashSet<_>>().len(), 2, "{paths:?}");
}
