//! A whole host over in-memory streams, for the component tests that need one.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    dead_code
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use data_encoding::HEXLOWER;
use reach_audit::Record;
use reach_host::{
    Connector, ConnectorError, Decision, EndReason, Host, HostConfig, HostEvent, HostEvents,
    HostHandle, SpendReason,
};
use reach_proto::ids::RelayUrl;
use reach_proto::invite::Invite;
use reach_proto::limits::{
    EVENT_CHANNEL_CAPACITY, INVITE_TTL, MAX_COMMAND_LEN, OUTPUT_EVENT_RESERVE,
};
use russh::ChannelMsg;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use crate::common::{
    self, Client, PATIENCE, Reply, code, handshake, header, native, sign_in, start,
};

/// A connector that hands out the streams a test sends it.
pub struct Streams {
    pub streams: mpsc::Receiver<Result<DuplexStream, ConnectorError>>,
    /// Set when the host lets go of the connector.
    pub dropped: Arc<AtomicBool>,
    /// How long the relay takes to give the host its place.
    pub place_after: Duration,
}

impl Connector for Streams {
    type Stream = DuplexStream;

    async fn register(&mut self) -> Result<(), ConnectorError> {
        sleep(self.place_after).await;
        Ok(())
    }

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        self.streams
            .recv()
            .await
            .unwrap_or(Err(ConnectorError::Closed))
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

pub struct Rig {
    pub handle: HostHandle,
    pub events: HostEvents,
    pub connector: mpsc::Sender<Result<DuplexStream, ConnectorError>>,
    pub connector_dropped: Arc<AtomicBool>,
    pub invite: Invite,
    pub audit: TempDir,
}

pub async fn config(audit: PathBuf) -> HostConfig {
    HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        command_files: Some(audit.with_file_name("command_files")),
        audit_dir: audit,
    }
}

impl Rig {
    pub async fn new() -> Self {
        Self::with_a_place_after(Duration::ZERO).await
    }

    pub async fn with_a_place_after(place_after: Duration) -> Self {
        let audit = tempfile::tempdir().unwrap();
        let (connector, streams) = mpsc::channel(16);
        let dropped = Arc::new(AtomicBool::new(false));
        let streams = Streams {
            streams,
            dropped: dropped.clone(),
            place_after,
        };
        let (handle, mut events) =
            Host::start_with(config(audit.path().join("logs")).await, streams)
                .await
                .unwrap();
        let first = timeout(place_after + PATIENCE, events.recv()).await;
        let invite = match first.expect("in time").expect("an event") {
            HostEvent::InviteReady { invite, expires_in } => {
                assert_eq!(expires_in, INVITE_TTL);
                Invite::decode(&invite).unwrap()
            }
            other => panic!("expected the invite, got {other:?}"),
        };
        Self {
            handle,
            events,
            connector,
            connector_dropped: dropped,
            invite,
            audit,
        }
    }

    /// The helper's end of a new stream that the host gets from its connector.
    pub async fn dial(&self) -> DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connector.send(Ok(far)).await.unwrap();
        near
    }

    pub async fn client(&self) -> common::Client {
        let stream = self.dial().await;
        timeout(PATIENCE, handshake(stream, self.invite.host_key))
            .await
            .unwrap()
            .expect("a handshake with the host key of the invite")
    }

    pub fn secret(&self) -> [u8; 32] {
        *self.invite.secret.expose()
    }

    /// An approved session.
    pub async fn session(&mut self) -> common::Client {
        let mut client = self.client().await;
        assert!(sign_in(&mut client, self.secret()).await);
        self.approve().await;
        client
    }

    pub async fn approve(&mut self) {
        match self.event().await {
            HostEvent::ApprovalRequested { .. } => {}
            other => panic!("expected an approval request, got {other:?}"),
        }
        self.handle.decide(Decision::Code(code())).await;
        assert!(matches!(
            self.event().await,
            HostEvent::SessionActive { .. }
        ));
    }

    pub async fn event(&mut self) -> HostEvent {
        next(&mut self.events).await
    }

    /// Reads events until the end and checks that nothing follows it.
    pub async fn ends_with(&mut self, end: EndReason, spent: SpendReason) -> Vec<HostEvent> {
        let mut before = Vec::new();
        loop {
            match self.event().await {
                HostEvent::SessionEnded { reason } => {
                    assert_eq!(reason, end);
                    break;
                }
                HostEvent::InviteSpent { .. } => panic!("spent before the end"),
                event => before.push(event),
            }
        }
        match self.event().await {
            HostEvent::InviteSpent { reason } => assert_eq!(reason, spent),
            other => panic!("expected the invite to be spent, got {other:?}"),
        }
        self.closed().await;
        before
    }

    /// The host core has stopped: no more events, the connector is let go.
    pub async fn closed(&mut self) {
        assert!(
            timeout(PATIENCE, self.events.recv())
                .await
                .unwrap()
                .is_none(),
            "nothing follows the end"
        );
        timeout(PATIENCE, self.handle.closed()).await.unwrap();
        assert!(self.connector_dropped.load(Ordering::SeqCst));
    }

    pub fn log_path(&self) -> PathBuf {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.audit.path().join("logs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files.pop().unwrap()
    }

    /// The records of the audit log, after checking its chain.
    pub fn records(&self) -> Vec<Record> {
        let path = self.log_path();
        reach_audit::verify(&path).expect("the audit log verifies");
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| {
                let line: Value = serde_json::from_str(line).unwrap();
                serde_json::from_value(line["record"].clone()).unwrap()
            })
            .collect()
    }
}

pub async fn next(events: &mut HostEvents) -> HostEvent {
    timeout(PATIENCE, events.recv())
        .await
        .expect("an event in time")
        .expect("an event")
}

pub fn sha(bytes: &[u8]) -> String {
    HEXLOWER.encode(&Sha256::digest(bytes))
}

/// A command text of exactly the longest length, which does `first`.
pub fn longest_text(first: &str) -> Vec<u8> {
    let mut text = format!("{first}\n#").into_bytes();
    text.resize(MAX_COMMAND_LEN, b'#');
    text
}

/// Polls until the count of command tasks is `wanted`.
pub async fn tasks_come_to(rig: &Rig, wanted: usize) {
    timeout(Duration::from_secs(10), async {
        while rig.handle.live_command_tasks() != wanted {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} command tasks", rig.handle.live_command_tasks()));
}

/// Runs command 1, whose output takes every place of the event channel that
/// output may take, provided that nothing reads the events. Afterwards the
/// channel has `EVENT_CHANNEL_CAPACITY - OUTPUT_EVENT_RESERVE` events up to the
/// output and one more, the end of the command.
pub async fn flood_with_small_pieces(rig: &Rig, client: &Client) -> Reply {
    let places = EVENT_CHANNEL_CAPACITY - OUTPUT_EVENT_RESERVE;
    // Pieces of two bytes, far below the byte budget, until the helper has had
    // more of them than there are places. How many writes a read of the host
    // takes together is up to the system, so the command is not told a number:
    // it writes until the test has seen enough, and its time does not hang on
    // how long a sleep or the start of a process takes. The empty loop keeps
    // the pieces small.
    let enough = places + 50;
    let stop = rig.audit.path().join("enough");
    let stop_at = stop.display();
    let unix = format!(
        "while [ ! -e '{stop_at}' ]; do echo x; j=0; while [ $j -lt 100 ]; do j=$((j+1)); done; done"
    );
    let powershell = format!(
        "$o = [Console]::OpenStandardOutput(); $b = [byte[]](120,10); \
         while (-not [IO.File]::Exists('{stop_at}')) {{ $o.Write($b,0,2); $o.Flush(); \
         for ($j = 0; $j -lt 100; $j++) {{ }} }}"
    );
    let text = native(&unix, &powershell);
    let mut channel = start(client, &header(1, 600), text.as_bytes()).await;
    let (mut reply, mut pieces) = (Reply::default(), 0);
    timeout(PATIENCE, async {
        while let Some(message) = channel.wait().await {
            if matches!(message, ChannelMsg::Data { .. }) {
                pieces += 1;
                if pieces == enough {
                    std::fs::write(&stop, "").unwrap();
                }
            }
            reply.take(message);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{pieces} pieces of {enough} in time"));
    assert_eq!(reply.exit, Some(0));
    assert!(pieces >= enough, "{pieces}");
    reply
}
