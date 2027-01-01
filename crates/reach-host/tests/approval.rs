//! The approval gate, driven by a raw SSH client over an in-memory stream.
//!
//! Tests that wait for "nothing to happen" or for a long timeout run with the
//! clock paused. Nothing here touches a socket, so tokio moves the clock only
//! when every task is waiting, and the outcome does not depend on the machine.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reach_host::{
    Admission, AdmissionPolicy, Decision, EndReason, HostError, HostEvent, InvitePolicy,
    InviteState, SpendReason, serve, server_config,
};
use reach_proto::code::VerificationCode;
use reach_proto::exec::AuthPassword;
use reach_proto::ids::{DeviceKeyFingerprint, OneTimeSecret};
use reach_proto::limits::{
    APPROVAL_TIMEOUT, EVENT_SEND_TIMEOUT, KEEPALIVE_INTERVAL, MAX_CONCURRENT_COMMANDS,
    SHUTDOWN_TIMEOUT,
};
use russh::client::{self, AuthResult, DisconnectReason};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, PrivateKey, PrivateKeyWithHashAlg};
use russh::{ChannelMsg, Preferred, kex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

const SECRET: [u8; 32] = [0x42; 32];
const USER: &str = "anna@laptop";
const CODE: &str = "483921";
/// Long enough for anything that is going to happen on a paused clock.
const SOON: Duration = Duration::from_secs(1);

/// Whether the client was told goodbye by the host.
#[derive(Clone, Default)]
struct Goodbye(Arc<Mutex<bool>>);

impl Goodbye {
    fn received(&self) -> bool {
        *self.0.lock().unwrap()
    }
}

impl client::Handler for Goodbye {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        if matches!(reason, DisconnectReason::ReceivedDisconnect(_)) {
            *self.0.lock().unwrap() = true;
        }
        Ok(())
    }
}

type Client = client::Handle<Goodbye>;
type Server = JoinHandle<Result<EndReason, HostError>>;

struct Host {
    config: Arc<russh::server::Config>,
    policy: Arc<dyn AdmissionPolicy>,
    invite: Arc<Mutex<InviteState>>,
}

/// One connection as the front end and the helper see it.
struct Conn {
    client: Client,
    goodbye: Goodbye,
    server: Server,
    events: mpsc::Receiver<HostEvent>,
    decisions: mpsc::Sender<Decision>,
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn code() -> VerificationCode {
    CODE.parse().unwrap()
}

fn password(secret: [u8; 32]) -> String {
    AuthPassword {
        secret: OneTimeSecret::from_bytes(secret),
        code: code(),
    }
    .encode()
    .to_string()
}

fn client_config() -> Arc<client::Config> {
    const KEX: &[kex::Name] = &[
        kex::MLKEM768X25519_SHA256,
        kex::EXTENSION_SUPPORT_AS_CLIENT,
        kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
    ];
    let mut config = client::Config::default();
    config.preferred = Preferred {
        kex: Cow::Borrowed(KEX),
        ..Preferred::DEFAULT
    };
    Arc::new(config)
}

async fn connect<S>(stream: S) -> (Client, Goodbye)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let goodbye = Goodbye::default();
    let client = client::connect_stream(client_config(), stream, goodbye.clone())
        .await
        .unwrap();
    (client, goodbye)
}

async fn prove(client: &mut Client) {
    let key = PrivateKeyWithHashAlg::new(Arc::new(new_key()), None);
    let result = client.authenticate_publickey(USER, key).await.unwrap();
    assert!(matches!(
        result,
        AuthResult::Failure {
            partial_success: true,
            ..
        }
    ));
}

async fn sign_in(client: &mut Client, secret: [u8; 32]) -> bool {
    client
        .authenticate_password(USER, password(secret))
        .await
        .unwrap()
        .success()
}

impl Host {
    fn new() -> Self {
        Self {
            config: server_config(new_key()),
            policy: Arc::new(InvitePolicy::new(OneTimeSecret::from_bytes(SECRET))),
            invite: Arc::new(Mutex::new(InviteState::new(now()))),
        }
    }

    /// Serves `stream`. The only event sender is the one moved into `serve`, so
    /// the events end when the connection does.
    fn serve(
        &self,
        stream: DuplexStream,
        events: mpsc::Sender<HostEvent>,
        decisions: mpsc::Receiver<Decision>,
    ) -> Server {
        tokio::spawn(serve(
            stream,
            self.config.clone(),
            self.policy.clone(),
            self.invite.clone(),
            events,
            decisions,
            true,
        ))
    }

    async fn connect(&self) -> Conn {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connect_over(near, far).await
    }

    async fn connect_over<S>(&self, near: S, far: DuplexStream) -> Conn
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (events, received) = mpsc::channel(8);
        let (decisions, taken) = mpsc::channel(4);
        let server = self.serve(far, events, taken);
        let (client, goodbye) = connect(near).await;
        Conn {
            client,
            goodbye,
            server,
            events: received,
            decisions,
        }
    }

    async fn authenticated(&self) -> Conn {
        let mut conn = self.connect().await;
        prove(&mut conn.client).await;
        assert!(sign_in(&mut conn.client, SECRET).await);
        conn
    }

    /// An authenticated connection whose approval request has arrived.
    async fn pending(&self) -> Conn {
        let mut conn = self.authenticated().await;
        conn.approval_request().await;
        conn
    }

    async fn active(&self) -> Conn {
        let mut conn = self.pending().await;
        conn.decide(Decision::Code(code())).await;
        assert!(matches!(
            conn.event().await,
            HostEvent::SessionActive { .. }
        ));
        conn
    }

    fn spent(&self) -> Option<SpendReason> {
        self.invite.lock().unwrap().spent(now())
    }
}

impl Conn {
    async fn event(&mut self) -> HostEvent {
        timeout(2 * APPROVAL_TIMEOUT, self.events.recv())
            .await
            .expect("an event in time")
            .expect("an event")
    }

    async fn approval_request(&mut self) {
        match self.event().await {
            HostEvent::ApprovalRequested { .. } => {}
            other => panic!("expected an approval request, got {other:?}"),
        }
    }

    async fn decide(&self, decision: Decision) {
        self.decisions.send(decision).await.unwrap();
    }

    /// The rest of the events after the host ended the connection: nothing
    /// follows the end.
    async fn ends_with(&mut self, spent: Option<SpendReason>, end: EndReason) {
        if let Some(expected) = spent {
            match self.event().await {
                HostEvent::InviteSpent { reason } => assert_eq!(reason, expected),
                other => panic!("expected the invite to be spent, got {other:?}"),
            }
        }
        match self.event().await {
            HostEvent::SessionEnded { reason } => assert_eq!(reason, end),
            other => panic!("expected the end of the session, got {other:?}"),
        }
        assert!(
            self.events.recv().await.is_none(),
            "nothing follows the end"
        );
        assert_eq!((&mut self.server).await.unwrap().unwrap(), end);
    }

    async fn assert_closed_by_host(&mut self) {
        timeout(SOON, &mut self.client)
            .await
            .expect("the connection is closed")
            .ok();
        assert!(self.goodbye.received(), "no SSH disconnect");
        assert!(self.client.channel_open_session().await.is_err());
    }
}

/// The helper's code with one digit mistyped.
fn wrong_code() -> VerificationCode {
    let wrong = "483920".parse().unwrap();
    assert_ne!(wrong, code());
    wrong
}

#[tokio::test(start_paused = true)]
async fn channel_open_waits_for_approval() {
    let host = Host::new();
    let conn = host.pending().await;
    let mut open = Box::pin(conn.client.channel_open_session());
    assert!(timeout(SOON, &mut open).await.is_err(), "answered early");
    conn.decisions.send(Decision::Code(code())).await.unwrap();
    timeout(SOON, open).await.unwrap().unwrap();
}

/// Lets everybody in, whatever they show.
struct Everybody;

impl AdmissionPolicy for Everybody {
    fn admit(&self, _: &DeviceKeyFingerprint, _: &OneTimeSecret) -> Admission {
        Admission::Admitted
    }
}

/// Being let in is not being approved: whatever a policy says, the host person is
/// asked and nothing opens before they answer.
#[tokio::test(start_paused = true)]
async fn invariant_1_no_policy_opens_a_channel_without_approval() {
    let host = Host {
        policy: Arc::new(Everybody),
        ..Host::new()
    };
    let mut conn = host.connect().await;
    prove(&mut conn.client).await;
    assert!(
        sign_in(&mut conn.client, [0; 32]).await,
        "it was the policy"
    );
    conn.approval_request().await;
    no_channel_without_approval(conn).await;
}

#[tokio::test(start_paused = true)]
async fn invariant_1_no_channel_before_approval() {
    no_channel_without_approval(Host::new().pending().await).await;
}

/// For a connection whose approval request has arrived.
async fn no_channel_without_approval(mut conn: Conn) {
    let mut open = Box::pin(conn.client.channel_open_session());
    // Nearly the whole time the host person has.
    assert!(
        timeout(APPROVAL_TIMEOUT - SOON, &mut open).await.is_err(),
        "a channel was answered before approval"
    );
    // Without a channel there is nothing to send an exec on, and the host
    // reports no command.
    assert!(matches!(
        conn.events.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    conn.decisions.send(Decision::Deny).await.unwrap();
    assert!(open.await.is_err(), "the held channel was accepted");
    while let Some(event) = conn.events.recv().await {
        assert!(
            matches!(
                event,
                HostEvent::InviteSpent { .. } | HostEvent::SessionEnded { .. }
            ),
            "{event:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn wrong_code_closes_and_spends() {
    let host = Host::new();
    let mut conn = host.pending().await;
    conn.decide(Decision::Code(wrong_code())).await;
    conn.ends_with(Some(SpendReason::WrongCode), EndReason::HostDisconnected)
        .await;
    assert_eq!(host.spent(), Some(SpendReason::WrongCode));
    conn.assert_closed_by_host().await;
}

#[tokio::test(start_paused = true)]
async fn deny_closes_and_spends() {
    let host = Host::new();
    let mut conn = host.pending().await;
    conn.decide(Decision::Deny).await;
    conn.ends_with(Some(SpendReason::Denied), EndReason::HostDisconnected)
        .await;
    assert_eq!(host.spent(), Some(SpendReason::Denied));
    conn.assert_closed_by_host().await;
}

#[tokio::test(start_paused = true)]
async fn approval_times_out_after_five_minutes() {
    assert_eq!(APPROVAL_TIMEOUT, Duration::from_secs(300));
    let host = Host::new();
    let mut conn = host.pending().await;
    let asked = Instant::now();
    assert!(
        timeout(APPROVAL_TIMEOUT - SOON, conn.events.recv())
            .await
            .is_err()
    );
    assert_eq!(host.spent(), None);
    conn.ends_with(Some(SpendReason::Denied), EndReason::HostDisconnected)
        .await;
    let waited = asked.elapsed();
    assert!(
        waited >= APPROVAL_TIMEOUT && waited < APPROVAL_TIMEOUT + SOON,
        "{waited:?}"
    );
    assert_eq!(host.spent(), Some(SpendReason::Denied));
    conn.assert_closed_by_host().await;
}

/// Without `..`: a field that hands the front end a code to show would not
/// compile here.
#[tokio::test]
async fn the_request_carries_no_code() {
    let host = Host::new();
    let mut conn = host.authenticated().await;
    let event = conn.event().await;
    let HostEvent::ApprovalRequested {
        label,
        device: _,
        elevated,
    } = event
    else {
        panic!("expected an approval request, got {event:?}");
    };
    assert_eq!(label, USER);
    assert!(elevated, "passed through");
}

#[tokio::test(start_paused = true)]
async fn event_order_is_approval_then_active() {
    let host = Host::new();
    let mut conn = host.authenticated().await;
    conn.approval_request().await;
    assert!(
        timeout(SOON, conn.events.recv()).await.is_err(),
        "one approval request and nothing else"
    );
    conn.decide(Decision::Code(code())).await;
    assert!(matches!(
        conn.event().await,
        HostEvent::SessionActive { .. }
    ));
    conn.client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    conn.ends_with(None, EndReason::HelperDisconnected).await;
    assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
}

#[tokio::test(start_paused = true)]
async fn a_front_end_that_cannot_decide_any_more_is_a_denial() {
    let host = Host::new();
    let mut conn = host.pending().await;
    let (closed, _) = mpsc::channel(1);
    drop(std::mem::replace(&mut conn.decisions, closed));
    conn.ends_with(Some(SpendReason::Denied), EndReason::HostDisconnected)
        .await;
    conn.assert_closed_by_host().await;
}

#[tokio::test(start_paused = true)]
async fn the_helper_leaving_while_pending_voids_the_request() {
    for goodbye in [true, false] {
        let host = Host::new();
        let conn = host.pending().await;
        if goodbye {
            conn.client
                .disconnect(russh::Disconnect::ByApplication, "", "")
                .await
                .unwrap();
        }
        let Conn {
            client,
            server,
            mut events,
            decisions,
            ..
        } = conn;
        drop(client);
        // A stream that just ends is not the helper's goodbye: the relay or the
        // network can end it too.
        let reason = if goodbye {
            EndReason::HelperDisconnected
        } else {
            EndReason::ConnectionLost
        };
        let ended = timeout(SOON, events.recv()).await.unwrap();
        assert!(
            matches!(ended, Some(HostEvent::SessionEnded { reason: said }) if said == reason),
            "{ended:?}, not {reason:?}"
        );
        // Too late: there is nothing to approve.
        let _ = decisions.send(Decision::Code(code())).await;
        assert!(events.recv().await.is_none());
        assert_eq!(server.await.unwrap().unwrap(), reason);
        assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
    }
}

/// A connection that is dropped at any moment after the helper signed in, by a
/// program that ends or a task that is stopped, leaves no invite to use again.
#[tokio::test(start_paused = true)]
async fn invariant_4_a_connection_dropped_after_sign_in_spends_the_invite() {
    let host = Host::new();
    let conn = host.pending().await;
    assert_eq!(host.spent(), None);
    conn.server.abort();
    assert!(conn.server.await.unwrap_err().is_cancelled());
    assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
}

#[tokio::test(start_paused = true)]
async fn a_decision_sent_before_the_request_is_ignored() {
    for early in [Decision::Deny, Decision::Code(code())] {
        let host = Host::new();
        let mut conn = host.connect().await;
        prove(&mut conn.client).await;
        conn.decide(early).await;
        assert!(sign_in(&mut conn.client, SECRET).await);
        conn.approval_request().await;
        assert!(
            timeout(SOON, conn.events.recv()).await.is_err(),
            "{early:?} was kept for later"
        );
        conn.decide(Decision::Code(code())).await;
        assert!(matches!(
            conn.event().await,
            HostEvent::SessionActive { .. }
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn a_decision_after_approval_is_ignored() {
    let host = Host::new();
    let mut conn = host.active().await;
    conn.decide(Decision::Deny).await;
    conn.decide(Decision::Code(code())).await;
    assert!(timeout(SOON, conn.events.recv()).await.is_err());
    assert!(!conn.client.is_closed());
    conn.client.channel_open_session().await.unwrap();
    assert_eq!(host.spent(), None);
}

#[tokio::test(start_paused = true)]
async fn only_one_channel_open_is_held_while_pending() {
    let host = Host::new();
    let conn = host.pending().await;
    let mut first = Box::pin(conn.client.channel_open_session());
    assert!(timeout(SOON, &mut first).await.is_err());
    let second = timeout(SOON, conn.client.channel_open_session())
        .await
        .expect("the second is refused at once");
    assert!(matches!(second, Err(russh::Error::ChannelOpenFailure(_))));
    conn.decisions.send(Decision::Code(code())).await.unwrap();
    first.await.unwrap();
    // The bound on pending opens is gone with the approval.
    conn.client.channel_open_session().await.unwrap();
}

/// Everything but a session channel.
async fn other_channels_and_forwarding_are_refused(client: &Client) {
    let refused = |result: Result<russh::Channel<client::Msg>, russh::Error>| {
        assert!(
            matches!(result, Err(russh::Error::ChannelOpenFailure(_))),
            "{:?}",
            result.map(|_| "channel opened")
        );
    };
    refused(client.channel_open_x11("127.0.0.1", 1).await);
    refused(
        client
            .channel_open_direct_tcpip("localhost", 22, "127.0.0.1", 1)
            .await,
    );
    refused(client.channel_open_direct_streamlocal("/tmp/socket").await);
    assert!(client.tcpip_forward("localhost", 0).await.is_err());
    assert!(client.cancel_tcpip_forward("localhost", 22).await.is_err());
    assert!(client.streamlocal_forward("/tmp/socket").await.is_err());
}

#[tokio::test(start_paused = true)]
async fn only_session_channels_up_to_the_limit_and_nothing_else() {
    let host = Host::new();
    let mut conn = host.pending().await;
    other_channels_and_forwarding_are_refused(&conn.client).await;
    conn.decide(Decision::Code(code())).await;
    assert!(matches!(
        conn.event().await,
        HostEvent::SessionActive { .. }
    ));
    let mut channels = Vec::new();
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        channels.push(conn.client.channel_open_session().await.unwrap());
    }
    let over = conn.client.channel_open_session().await;
    assert!(matches!(over, Err(russh::Error::ChannelOpenFailure(_))));
    other_channels_and_forwarding_are_refused(&conn.client).await;
    // A closed channel makes room for one.
    channels.remove(0).close().await.unwrap();
    conn.client.channel_open_session().await.unwrap();
    let over = conn.client.channel_open_session().await;
    assert!(matches!(over, Err(russh::Error::ChannelOpenFailure(_))));
}

#[tokio::test(start_paused = true)]
async fn every_request_on_the_channel_fails() {
    let host = Host::new();
    let mut conn = host.active().await;
    let mut channel = conn.client.channel_open_session().await.unwrap();
    for request in 0..6 {
        match request {
            0 => channel.exec(true, "id").await,
            1 => channel.request_shell(true).await,
            2 => channel.request_pty(true, "xterm", 80, 24, 0, 0, &[]).await,
            3 => channel.set_env(true, "PATH", "/tmp").await,
            4 => channel.request_subsystem(true, "sftp").await,
            _ => channel.request_x11(true, false, "cookie", "00", 0).await,
        }
        .unwrap();
        let answer = loop {
            match timeout(SOON, channel.wait()).await.unwrap() {
                Some(ChannelMsg::WindowAdjusted { .. }) => {}
                other => break other,
            }
        };
        assert!(
            matches!(answer, Some(ChannelMsg::Failure)),
            "request {request}: {answer:?}"
        );
    }
    assert!(conn.events.try_recv().is_err(), "no command was reported");
}

#[tokio::test(start_paused = true)]
async fn strangers_cannot_change_the_invite_during_a_session() {
    let host = Host::new();
    let mut conn = host.pending().await;
    for approve in [false, true] {
        if approve {
            conn.decide(Decision::Code(code())).await;
            assert!(matches!(
                conn.event().await,
                HostEvent::SessionActive { .. }
            ));
        }
        for _ in 0..2 {
            let mut stranger = host.connect().await;
            prove(&mut stranger.client).await;
            for secret in [[1; 32]; 4].into_iter().chain([SECRET]) {
                assert!(!sign_in(&mut stranger.client, secret).await);
            }
            assert!(stranger.events.try_recv().is_err());
        }
        assert_eq!(host.spent(), None);
    }
}

#[tokio::test(start_paused = true)]
async fn an_event_channel_that_is_not_drained_ends_the_connection() {
    let host = Host::new();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (events, mut received) = mpsc::channel(1);
    events
        .try_send(HostEvent::SessionActive { audit_log: None })
        .unwrap();
    let (_decisions, taken) = mpsc::channel(1);
    let server = host.serve(far, events, taken);
    let (mut client, goodbye) = connect(near).await;
    prove(&mut client).await;
    assert!(sign_in(&mut client, SECRET).await);
    let asked = Instant::now();
    let mut open = Box::pin(client.channel_open_session());
    assert!(
        timeout(2 * EVENT_SEND_TIMEOUT, &mut open)
            .await
            .expect("the open is settled")
            .is_err()
    );
    drop(open);
    assert_eq!(host.spent(), Some(SpendReason::HostClosed));
    assert!(asked.elapsed() >= EVENT_SEND_TIMEOUT);
    assert!(goodbye.received());
    // The front end comes back: it is told that the session is over.
    assert!(matches!(
        received.recv().await,
        Some(HostEvent::SessionActive { .. })
    ));
    assert!(matches!(
        received.recv().await,
        Some(HostEvent::SessionEnded {
            reason: EndReason::HostClosed
        })
    ));
    assert!(received.recv().await.is_none());
    assert_eq!(server.await.unwrap().unwrap(), EndReason::HostClosed);
}

#[tokio::test(start_paused = true)]
async fn an_event_channel_that_never_drains_does_not_keep_the_host_waiting() {
    let host = Host::new();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (events, _received) = mpsc::channel(1);
    events
        .try_send(HostEvent::SessionActive { audit_log: None })
        .unwrap();
    let (_decisions, taken) = mpsc::channel(1);
    let server = host.serve(far, events, taken);
    let (mut client, _goodbye) = connect(near).await;
    prove(&mut client).await;
    assert!(sign_in(&mut client, SECRET).await);
    let end = timeout(3 * EVENT_SEND_TIMEOUT + SHUTDOWN_TIMEOUT, server)
        .await
        .expect("serve returns")
        .unwrap();
    assert_eq!(end.unwrap(), EndReason::HostClosed);
    assert_eq!(host.spent(), Some(SpendReason::HostClosed));
}

#[tokio::test(start_paused = true)]
async fn a_front_end_that_stops_listening_ends_the_session() {
    for approve in [false, true] {
        let host = Host::new();
        let mut conn = if approve {
            host.active().await
        } else {
            host.pending().await
        };
        conn.events.close();
        assert_eq!(
            timeout(SOON, &mut conn.server)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            EndReason::HostClosed
        );
        assert_eq!(host.spent(), Some(SpendReason::HostClosed));
        conn.assert_closed_by_host().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_decision_sent_before_the_request_is_delivered_does_not_approve() {
    let host = Host::new();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (events, mut received) = mpsc::channel(1);
    events
        .try_send(HostEvent::SessionActive { audit_log: None })
        .unwrap();
    let (decisions, taken) = mpsc::channel(1);
    let _server = host.serve(far, events, taken);
    let (mut client, _goodbye) = connect(near).await;
    prove(&mut client).await;
    assert!(sign_in(&mut client, SECRET).await);
    // The host is now waiting for room for its request.
    sleep(SOON).await;
    decisions.send(Decision::Code(code())).await.unwrap();
    sleep(SOON).await;
    // Room appears: the dummy goes, the request arrives.
    assert!(matches!(
        received.recv().await,
        Some(HostEvent::SessionActive { .. })
    ));
    assert!(matches!(
        received.recv().await,
        Some(HostEvent::ApprovalRequested { .. })
    ));
    assert!(
        timeout(SOON, received.recv()).await.is_err(),
        "approved before the request was seen"
    );
    assert_eq!(host.spent(), None);
}

/// Dropping the decisions sender is the front end's disconnect control.
#[tokio::test(start_paused = true)]
async fn dropping_the_decisions_sender_ends_an_active_session() {
    let host = Host::new();
    let mut conn = host.active().await;
    let (closed, _) = mpsc::channel(1);
    drop(std::mem::replace(&mut conn.decisions, closed));
    conn.ends_with(None, EndReason::HostDisconnected).await;
    assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
    conn.assert_closed_by_host().await;
}

/// Copies `from` to `to` until told to stop taking anything, and never passes on
/// that `from` has ended.
async fn forward(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut silenced: watch::Receiver<bool>,
) {
    let mut buffer = [0; 4096];
    loop {
        let read = tokio::select! {
            biased;
            _ = silenced.wait_for(|silent| *silent) => break,
            read = from.read(&mut buffer) => read,
        };
        match read {
            Ok(n) if n > 0 => {
                if to.write_all(&buffer[..n]).await.is_err() {
                    break;
                }
            }
            _ => break,
        }
    }
    std::future::pending::<()>().await;
}

/// A connection through a relay that can go deaf towards the host and that
/// holds on to the stream. `capacity` is how much the host can write before it
/// has to wait.
async fn relayed(host: &Host, capacity: usize) -> (Conn, watch::Sender<bool>) {
    let (near, relay_near) = tokio::io::duplex(64 * 1024);
    let (relay_far, far) = tokio::io::duplex(capacity);
    let (from_helper, to_helper) = tokio::io::split(relay_near);
    let (from_host, to_host) = tokio::io::split(relay_far);
    let (silence, silenced) = watch::channel(false);
    tokio::spawn(forward(from_helper, to_host, silenced.clone()));
    tokio::spawn(forward(from_host, to_helper, silenced));
    let mut conn = host.connect_over(near, far).await;
    prove(&mut conn.client).await;
    assert!(sign_in(&mut conn.client, SECRET).await);
    conn.approval_request().await;
    (conn, silence)
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_stops_reading_does_not_hold_up_the_shutdown() {
    let host = Host::new();
    let (mut conn, silence) = relayed(&host, 16).await;
    silence.send(true).unwrap();
    // Let the relay take the hint before anything more is written.
    sleep(SOON).await;
    let denied = Instant::now();
    conn.decide(Decision::Deny).await;
    conn.ends_with(Some(SpendReason::Denied), EndReason::HostDisconnected)
        .await;
    assert!(denied.elapsed() <= SHUTDOWN_TIMEOUT + SOON);
}

#[tokio::test(start_paused = true)]
async fn a_goodbye_without_closing_does_not_hold_up_the_end() {
    let host = Host::new();
    let (mut conn, _silence) = relayed(&host, 64 * 1024).await;
    let left = Instant::now();
    conn.client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    conn.ends_with(None, EndReason::HelperDisconnected).await;
    assert!(left.elapsed() <= SHUTDOWN_TIMEOUT + SOON);
}

#[tokio::test(start_paused = true)]
async fn a_silent_helper_is_given_up_by_the_keepalive() {
    let host = Host::new();
    let (mut conn, silence) = relayed(&host, 64 * 1024).await;
    silence.send(true).unwrap();
    let silent = Instant::now();
    conn.ends_with(None, EndReason::ConnectionLost).await;
    assert!(silent.elapsed() <= 5 * KEEPALIVE_INTERVAL);
    assert_eq!(host.spent(), Some(SpendReason::SessionEnded));
}
