//! What the host person learns about the relay, and when the invite is shown.
//! With a connector whose answers a test scripts, on a paused clock.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use reach_host::{
    Connector, ConnectorError, Host, HostConfig, HostEvent, HostEvents, HostHandle, SpendReason,
    Trouble,
};
use reach_proto::ids::RelayUrl;
use reach_proto::limits::{
    AUTH_TIMEOUT, EVENT_CHANNEL_CAPACITY, EVENT_SEND_TIMEOUT, INVITE_TTL,
    MAX_CONFLICTS_BEFORE_PLACE,
};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};

type Answer<T> = mpsc::Receiver<Result<T, ConnectorError>>;

struct Relayed {
    registrations: Answer<()>,
    streams: Answer<DuplexStream>,
}

impl Connector for Relayed {
    type Stream = DuplexStream;

    fn place(&self) -> Option<String> {
        Some("relay.example".to_owned())
    }

    async fn register(&mut self) -> Result<(), ConnectorError> {
        self.registrations
            .recv()
            .await
            .unwrap_or(Err(ConnectorError::Closed))
    }

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        self.streams
            .recv()
            .await
            .unwrap_or(Err(ConnectorError::Closed))
    }
}

struct Rig {
    handle: HostHandle,
    events: HostEvents,
    registrations: mpsc::Sender<Result<(), ConnectorError>>,
    streams: mpsc::Sender<Result<DuplexStream, ConnectorError>>,
    _audit: TempDir,
}

impl Rig {
    async fn new() -> Self {
        let audit = tempfile::tempdir().unwrap();
        let (registrations, registered) = mpsc::channel(16);
        let (streams, yielded) = mpsc::channel(16);
        let connector = Relayed {
            registrations: registered,
            streams: yielded,
        };
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            audit_dir: audit.path().join("logs"),
            command_files: Some(audit.path().join("command_files")),
        };
        let (handle, events) = Host::start_with(config, connector).await.unwrap();
        let mut rig = Self {
            handle,
            events,
            registrations,
            streams,
            _audit: audit,
        };
        match rig.event().await {
            HostEvent::RelayConnecting { relay } => assert_eq!(relay, "relay.example"),
            other => panic!("{other:?}"),
        }
        rig
    }

    async fn event(&mut self) -> HostEvent {
        timeout(INVITE_TTL * 3, self.events.recv())
            .await
            .expect("an event in time")
            .expect("an event")
    }

    async fn nothing_for(&mut self, time: Duration) {
        let event = timeout(time, self.events.recv()).await;
        assert!(event.is_err(), "{event:?}");
    }

    async fn registers(&self, answer: Result<(), ConnectorError>) {
        self.registrations.send(answer).await.unwrap();
    }

    async fn invite(&mut self) {
        match self.event().await {
            HostEvent::InviteReady { expires_in, .. } => assert_eq!(expires_in, INVITE_TTL),
            other => panic!("{other:?}"),
        }
    }

    async fn unreachable(&mut self, expected: &ConnectorError) {
        match self.event().await {
            HostEvent::RelayUnreachable { error } => assert_eq!(&error, expected),
            other => panic!("{other:?}"),
        }
    }
}

fn unavailable(why: &str) -> ConnectorError {
    ConnectorError::Unavailable(Trouble::Other, why.to_owned())
}

#[tokio::test(start_paused = true)]
async fn the_invite_waits_for_the_place_at_the_relay() {
    let mut rig = Rig::new().await;
    rig.nothing_for(Duration::from_secs(60)).await;
    rig.registers(Ok(())).await;
    rig.invite().await;
}

#[tokio::test(start_paused = true)]
async fn a_line_for_each_changed_state_and_none_for_a_retry() {
    let mut rig = Rig::new().await;
    let refused = unavailable("connection refused");
    let silent = unavailable("no answer");
    for error in [&refused, &refused, &refused, &silent, &silent] {
        rig.registers(Err(error.clone())).await;
    }
    rig.unreachable(&refused).await;
    rig.unreachable(&silent).await;
    rig.registers(Ok(())).await;
    // No "connected again": the invite says it.
    rig.invite().await;
}

/// Fifteen minutes from when the invite is shown, not from the start: before
/// that nobody has it.
#[tokio::test(start_paused = true)]
async fn the_invite_counts_its_time_from_when_it_is_shown() {
    let mut rig = Rig::new().await;
    rig.registers(Err(unavailable("down"))).await;
    rig.unreachable(&unavailable("down")).await;
    sleep(INVITE_TTL * 2).await;
    rig.registers(Ok(())).await;
    rig.invite().await;
    let shown = Instant::now();
    assert!(matches!(
        rig.event().await,
        HostEvent::InviteSpent {
            reason: SpendReason::Expired
        }
    ));
    let lasted = shown.elapsed();
    assert!(
        lasted >= INVITE_TTL - Duration::from_secs(1) && lasted <= INVITE_TTL,
        "{lasted:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lost_place_is_said_only_if_it_cannot_be_had_again() {
    let mut rig = Rig::new().await;
    rig.registers(Ok(())).await;
    rig.invite().await;
    // Lost and had again at once: the invite works as before.
    rig.streams.send(Err(unavailable("lost"))).await.unwrap();
    rig.registers(Ok(())).await;
    rig.nothing_for(Duration::from_secs(60)).await;
    rig.streams.send(Err(unavailable("lost"))).await.unwrap();
    for _ in 0..2 {
        rig.registers(Err(unavailable("down"))).await;
    }
    rig.unreachable(&unavailable("down")).await;
    rig.registers(Ok(())).await;
    assert!(matches!(rig.event().await, HostEvent::RelayRestored));
}

#[tokio::test(start_paused = true)]
async fn a_refusal_ends_the_host_without_an_invite() {
    for error in [ConnectorError::Unauthorized, ConnectorError::Conflict] {
        let mut rig = Rig::new().await;
        rig.registers(Err(error.clone())).await;
        match rig.event().await {
            HostEvent::RelayFailed { error: told } => assert_eq!(told, error),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            rig.event().await,
            HostEvent::InviteSpent {
                reason: SpendReason::HostClosed
            }
        ));
        timeout(Duration::from_secs(5), rig.handle.closed())
            .await
            .unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn the_host_can_be_disconnected_before_it_has_an_invite() {
    let mut rig = Rig::new().await;
    rig.handle.disconnect().await;
    assert!(matches!(
        rig.event().await,
        HostEvent::InviteSpent {
            reason: SpendReason::HostClosed
        }
    ));
}

/// A relay that could not be reached at first has not given this host a place,
/// so a refused token is as final as at the first attempt.
#[tokio::test(start_paused = true)]
async fn refused_access_after_a_failure_and_before_any_place_is_final() {
    let mut rig = Rig::new().await;
    rig.registers(Err(unavailable("down"))).await;
    rig.unreachable(&unavailable("down")).await;
    rig.registers(Err(ConnectorError::Unauthorized)).await;
    match rig.event().await {
        HostEvent::RelayFailed { error } => assert_eq!(error, ConnectorError::Unauthorized),
        other => panic!("{other:?}"),
    }
}

/// An attempt whose answer was lost may have left the relay holding the place
/// for a moment: the conflict that follows is this host's own.
#[tokio::test(start_paused = true)]
async fn a_conflict_after_a_failure_and_before_any_place_is_waited_out() {
    let mut rig = Rig::new().await;
    rig.registers(Err(unavailable("lost"))).await;
    rig.unreachable(&unavailable("lost")).await;
    for _ in 0..MAX_CONFLICTS_BEFORE_PLACE {
        rig.registers(Err(ConnectorError::Conflict)).await;
    }
    rig.unreachable(&ConnectorError::Conflict).await;
    rig.registers(Ok(())).await;
    rig.invite().await;
}

/// But not for ever: then it is someone else's, and the host ends.
#[tokio::test(start_paused = true)]
async fn a_conflict_that_lasts_before_any_place_is_final() {
    let mut rig = Rig::new().await;
    rig.registers(Err(unavailable("lost"))).await;
    rig.unreachable(&unavailable("lost")).await;
    for _ in 0..=MAX_CONFLICTS_BEFORE_PLACE {
        rig.registers(Err(ConnectorError::Conflict)).await;
    }
    rig.unreachable(&ConnectorError::Conflict).await;
    match rig.event().await {
        HostEvent::RelayFailed { error } => assert_eq!(error, ConnectorError::Conflict),
        other => panic!("{other:?}"),
    }
}

/// Once it has had a place, another holder of the session ID is taken for the
/// relay still holding this host's own old one.
#[tokio::test(start_paused = true)]
async fn a_conflict_after_a_place_was_had_is_tried_again() {
    let mut rig = Rig::new().await;
    rig.registers(Ok(())).await;
    rig.invite().await;
    rig.streams.send(Err(unavailable("lost"))).await.unwrap();
    rig.registers(Err(ConnectorError::Conflict)).await;
    rig.unreachable(&ConnectorError::Conflict).await;
    rig.registers(Ok(())).await;
    assert!(matches!(rig.event().await, HostEvent::RelayRestored));
}

/// While a connection has not signed in, the relay is not asked for the next
/// place, so nothing it would answer is met then. Once the connection is gone it
/// is asked, and an answer that is final ends the host in so many words: it never
/// says "unreachable" of a relay it no longer tries.
#[tokio::test(start_paused = true)]
async fn a_final_answer_beside_a_connection_not_signed_in_is_met_after_it_and_said() {
    for error in [ConnectorError::Unauthorized, ConnectorError::Closed] {
        let mut rig = Rig::new().await;
        rig.registers(Ok(())).await;
        rig.invite().await;
        let (helper, stream) = tokio::io::duplex(4096);
        rig.streams.send(Ok(stream)).await.unwrap();
        rig.registers(Err(error.clone())).await;
        rig.nothing_for(AUTH_TIMEOUT / 2).await;
        let waiting = rig.registrations.max_capacity() - rig.registrations.capacity();
        assert_eq!(waiting, 1, "the relay was asked beside the connection");
        drop(helper);
        match rig.event().await {
            HostEvent::RelayFailed { error: told } => assert_eq!(told, error),
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            rig.event().await,
            HostEvent::InviteSpent {
                reason: SpendReason::HostClosed
            }
        ));
    }
}

/// Nobody is served whom nobody was invited for: a front end that does not take
/// the invite ends the host.
#[tokio::test(start_paused = true)]
async fn an_invite_that_cannot_be_handed_over_ends_the_host() {
    let mut rig = Rig::new().await;
    // Lines the front end does not take, until no more fit.
    let errors = [unavailable("one"), unavailable("two")];
    for n in 0..EVENT_CHANNEL_CAPACITY {
        rig.registers(Err(errors[n % 2].clone())).await;
    }
    rig.registers(Ok(())).await;
    // The host has taken it, and waits for room for the invite.
    let taken = timeout(Duration::from_secs(600), async {
        while rig.registrations.capacity() < rig.registrations.max_capacity() {
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await;
    assert!(taken.is_ok(), "the host took no more answers");
    // Past the invite's time to be taken, within that of what follows it.
    sleep(EVENT_SEND_TIMEOUT + Duration::from_secs(1)).await;
    let mut spent = false;
    // Until the channel closes. A host that goes on sends nothing more, or goes
    // on sending: either way the whole has its bound.
    let ended = timeout(Duration::from_secs(60), async {
        while let Some(event) = rig.events.recv().await {
            assert!(!matches!(event, HostEvent::InviteReady { .. }), "{event:?}");
            spent |= matches!(
                event,
                HostEvent::InviteSpent {
                    reason: SpendReason::HostClosed
                }
            );
        }
    })
    .await;
    assert!(ended.is_ok(), "the host went on");
    assert!(spent, "the invite was not said to be spent");
}
