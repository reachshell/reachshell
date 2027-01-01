//! What needs more control over the host than its public interface gives: a
//! known host key, a fixed clock, an audit log on a failing disk and a disk that
//! stands still.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[path = "../../tests/common/mod.rs"]
mod common;
mod disconnect;
#[cfg(debug_assertions)] // No other build can plant a panic.
mod panics;
mod slow_disk;

use crate::HostEvents;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use common::{FLOOD, PATIENCE, STALL, code, collect, handshake, header, run, sign_in, start};
use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL_NOPAD, HEXLOWER, HEXUPPER};
use reach_audit::Record;
use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::transfer::{PushHeader, Request, encode_request};
use sha2::{Digest, Sha256};
use tokio::io::DuplexStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id};
use tracing::{Metadata, Subscriber};
use zeroize::Zeroizing;

use super::{Identity, Options, launch};
use crate::{
    Connector, ConnectorError, Decision, EndReason, HostConfig, HostEvent, HostHandle, SpendReason,
};

const SECRET: [u8; 32] = [0xa7; 32];
const HOST_KEY: [u8; 32] = [0x5e; 32];
const TOKEN: &str = "relay-token-Zq81kP";
/// 2026-12-27 12:00:00 UTC.
const NOON: u64 = 1_798_372_800;

struct Streams(mpsc::Receiver<DuplexStream>);

impl Connector for Streams {
    type Stream = DuplexStream;

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        self.0.recv().await.ok_or(ConnectorError::Closed)
    }
}

struct Rig {
    handle: HostHandle,
    events: HostEvents,
    connector: mpsc::Sender<DuplexStream>,
    invite: Zeroizing<String>,
    audit: tempfile::TempDir,
    /// Not in `audit`, which holds the logs and nothing else.
    _command_files: tempfile::TempDir,
}

impl Rig {
    async fn new(audit_records: Option<usize>) -> Self {
        let audit = tempfile::tempdir().unwrap();
        let command_files = tempfile::tempdir().unwrap();
        let (connector, streams) = mpsc::channel(4);
        let ticks = Arc::new(AtomicU64::new(0));
        let options = Options {
            clock: Arc::new(move || {
                UNIX_EPOCH
                    + Duration::from_secs(NOON)
                    + Duration::from_millis(ticks.fetch_add(1, Ordering::SeqCst))
            }),
            audit_records,
        };
        let identity = Identity {
            session_id: SessionId::from_bytes([0x0c; 16]),
            secret: Zeroizing::new(SECRET),
            host_key_seed: Zeroizing::new(HOST_KEY),
        };
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: Some(AccessToken::parse(TOKEN).unwrap()),
            audit_dir: audit.path().to_owned(),
            command_files: Some(command_files.path().join("command_files")),
        };
        let (handle, mut events) = launch(config, Streams(streams), identity, options)
            .await
            .unwrap();
        let Some(HostEvent::InviteReady { invite, .. }) = events.recv().await else {
            panic!("expected the invite");
        };
        Self {
            handle,
            events,
            connector,
            invite,
            audit,
            _command_files: command_files,
        }
    }

    async fn event(&mut self) -> HostEvent {
        timeout(PATIENCE, self.events.recv())
            .await
            .expect("an event in time")
            .expect("an event")
    }

    async fn session(&mut self) -> common::Client {
        let invite = Invite::decode(&self.invite).unwrap();
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connector.send(far).await.unwrap();
        let mut client = handshake(near, invite.host_key).await.unwrap();
        assert!(sign_in(&mut client, SECRET).await);
        assert!(matches!(
            self.event().await,
            HostEvent::ApprovalRequested { .. }
        ));
        self.handle.decide(Decision::Code(code())).await;
        assert!(matches!(
            self.event().await,
            HostEvent::SessionActive { .. }
        ));
        client
    }

    async fn ended(&mut self) -> (EndReason, SpendReason) {
        let mut reason = None;
        loop {
            match self.event().await {
                HostEvent::SessionEnded { reason: end } => reason = Some(end),
                HostEvent::InviteSpent { reason: spent } => {
                    timeout(PATIENCE, self.handle.closed()).await.unwrap();
                    return (reason.expect("a session end first"), spent);
                }
                _ => {}
            }
        }
    }

    fn log(&self) -> (String, String) {
        let mut files = std::fs::read_dir(self.audit.path()).unwrap();
        let path = files.next().expect("a log").unwrap().path();
        assert!(files.next().is_none());
        reach_audit::verify(&path).expect("the audit log verifies");
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        (name, std::fs::read_to_string(path).unwrap())
    }

    fn records(&self) -> Vec<Record> {
        self.log()
            .1
            .lines()
            .map(|line| {
                let line: serde_json::Value = serde_json::from_str(line).unwrap();
                serde_json::from_value(line["record"].clone()).unwrap()
            })
            .collect()
    }
}

#[tokio::test]
async fn the_log_is_named_and_stamped_by_the_clock() {
    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ended().await;
    let (name, text) = rig.log();
    assert_eq!(name, "20261227T120000Z-0c0c0c0c-host.jsonl");
    let first: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(first["time"], serde_json::json!(NOON * 1000 + 1));
}

/// A session that gets no log does not begin, and the host person reads why. The
/// file is not named: its folder was shown when the host started.
#[tokio::test]
async fn a_log_that_cannot_be_made_is_reported_with_the_reason() {
    let mut rig = Rig::new(None).await;
    let invite = Invite::decode(&rig.invite).unwrap();
    let (near, far) = tokio::io::duplex(64 * 1024);
    rig.connector.send(far).await.unwrap();
    let mut client = handshake(near, invite.host_key).await.unwrap();
    assert!(sign_in(&mut client, SECRET).await);
    assert!(matches!(
        rig.event().await,
        HostEvent::ApprovalRequested { .. }
    ));
    let folder = rig.audit.path().to_owned();
    std::fs::remove_dir(&folder).unwrap();
    let expected = std::fs::read_dir(&folder).unwrap_err().raw_os_error();
    let expected = std::io::Error::from_raw_os_error(expected.unwrap()).to_string();
    rig.handle.decide(Decision::Code(code())).await;
    match rig.event().await {
        HostEvent::AuditLogUnavailable { reason } => assert_eq!(reason, expected),
        other => panic!("expected the reason, got {other:?}"),
    }
    assert_eq!(
        rig.ended().await,
        (EndReason::AuditFailed, SpendReason::SessionEnded)
    );
}

/// Audit first: a command whose start cannot be recorded does not run.
#[tokio::test]
async fn a_command_that_cannot_be_recorded_does_not_run() {
    // Room for the session record only.
    let mut rig = Rig::new(Some(1)).await;
    let client = rig.session().await;
    let marker = rig.audit.path().parent().unwrap().join(format!(
        "{}-ran",
        rig.audit.path().file_name().unwrap().to_string_lossy()
    ));
    let text = format!("echo x > '{}'", marker.display());
    let reply = run(&client, &header(1, 60), text.as_bytes()).await;
    assert_eq!(reply.accepted, Some(true));
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
    assert_eq!(
        rig.ended().await,
        (EndReason::AuditFailed, SpendReason::SessionEnded)
    );
    assert!(!marker.exists(), "the command ran without its record");
    assert_eq!(rig.records().len(), 1);
}

#[tokio::test]
async fn an_end_that_cannot_be_recorded_ends_the_session() {
    // The session and the start of the command, not its end.
    let mut rig = Rig::new(Some(2)).await;
    let client = rig.session().await;
    let reply = run(&client, &header(1, 60), b"exit 0").await;
    assert_eq!(reply.exit, Some(0), "it ran: its start was recorded");
    assert_eq!(rig.ended().await.0, EndReason::AuditFailed);
    assert_eq!(rig.records().len(), 2);
}

/// The log fails at the start and at the end of a transfer.
#[tokio::test]
async fn the_audit_log_failing_ends_the_session_during_a_transfer() {
    // Room for the session record, and for the start of the transfer as well.
    for (records, written) in [(1, false), (2, true)] {
        let mut rig = Rig::new(Some(records)).await;
        let client = rig.session().await;
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("file");
        let push = encode_request(&Request::Push(PushHeader {
            seq: 1,
            path: target.to_str().unwrap().to_owned(),
            size: 0,
            force: false,
        }));
        let nothing = Sha256::digest(b"");
        let reply = run(&client, std::str::from_utf8(&push).unwrap(), &nothing).await;
        assert_eq!(reply.exit, Some(if written { 0 } else { 125 }), "{reply:?}");
        assert_eq!(rig.ended().await.0, EndReason::AuditFailed);
        assert_eq!(target.exists(), written, "written only with its record");
        assert_eq!(rig.records().len(), records);
    }
}

/// Nothing is said about this computer without a record of it.
#[tokio::test]
async fn information_that_cannot_be_recorded_is_not_sent() {
    let mut rig = Rig::new(Some(1)).await;
    let client = rig.session().await;
    let reply = run(&client, r#"{"op":"info","seq":1}"#, b"").await;
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stdout.is_empty());
    assert_eq!(rig.ended().await.0, EndReason::AuditFailed);
}

/// The audit failure ends the session however little the helper takes.
#[tokio::test]
async fn a_stalled_helper_does_not_delay_an_audit_failure() {
    // The session and the start of the first command.
    let mut rig = Rig::new(Some(2)).await;
    let client = rig.session().await;
    let mut stalled = start(&client, &header(1, 600), FLOOD.as_bytes()).await;
    // Reading once shows that it runs; after that nothing is read.
    timeout(PATIENCE, stalled.wait()).await.unwrap().unwrap();
    tokio::time::sleep(STALL).await;
    let began = tokio::time::Instant::now();
    let _refused = start(&client, &header(2, 60), b"exit 0").await;
    let mut killed = false;
    let mut ended = None;
    let spent = timeout(Duration::from_secs(10), async {
        loop {
            match rig.events.recv().await.expect("an event") {
                HostEvent::CommandFinished { seq: 1, exit, .. } => {
                    killed = exit == reach_audit::Exit::Killed;
                }
                HostEvent::SessionEnded { reason } => ended = Some(reason),
                HostEvent::InviteSpent { reason } => break reason,
                _ => {}
            }
        }
    })
    .await
    .expect("the session ends");
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert!(killed, "the running command was not killed");
    assert_eq!(ended, Some(EndReason::AuditFailed));
    assert_eq!(spent, SpendReason::SessionEnded);
    timeout(PATIENCE, rig.handle.closed()).await.unwrap();
    assert_eq!(rig.records().len(), 2);
}

/// The helper is told how its command or transfer ended also if that could not
/// be recorded, and gets a moment for it when it is behind with something else.
#[tokio::test]
async fn an_end_that_cannot_be_recorded_still_reaches_a_helper_that_lags() {
    let directory = tempfile::tempdir().unwrap();
    let push = encode_request(&Request::Push(PushHeader {
        seq: 2,
        path: directory.path().join("file").to_str().unwrap().to_owned(),
        size: 0,
        force: false,
    }));
    let nothing = Sha256::digest(b"");
    let asked: [(&str, &[u8], u32); 2] = [
        (&header(2, 60), b"exit 7", 7),
        (std::str::from_utf8(&push).unwrap(), &nothing, 0),
    ];
    for (header_of_it, sent, status) in asked {
        // The session and both starts.
        let mut rig = Rig::new(Some(3)).await;
        let client = rig.session().await;
        let mut stalled = start(&client, &header(1, 600), FLOOD.as_bytes()).await;
        timeout(PATIENCE, stalled.wait()).await.unwrap().unwrap();
        tokio::time::sleep(STALL).await;
        let mut behind = start(&client, header_of_it, sent).await;
        // The first command is killed because the session is ending. Nothing
        // gets past its output until that is read.
        let (mut first, mut second) = (false, false);
        while !(first && second) {
            match rig.event().await {
                HostEvent::CommandFinished { seq: 1, .. } => first = true,
                HostEvent::CommandFinished { seq: 2, .. }
                | HostEvent::TransferFinished { seq: 2, .. } => second = true,
                _ => {}
            }
        }
        let reading = tokio::spawn(async move { while stalled.wait().await.is_some() {} });
        let reply = collect(&mut behind).await;
        assert_eq!(reply.exit, Some(status), "{header_of_it}");
        assert_eq!(rig.ended().await.0, EndReason::AuditFailed);
        reading.abort();
    }
}

/// Everything this crate and the others of the workspace log, at every level.
#[derive(Clone, Default)]
pub(crate) struct Captured(Arc<Mutex<String>>);

impl Captured {
    pub(crate) fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }
}

struct Line<'a>(&'a mut String);

impl Visit for Line<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Captured {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // russh and tungstenite log what passes through them; the executable
        // filters those targets.
        metadata.target().starts_with("reach_")
    }

    fn new_span(&self, attributes: &Attributes<'_>) -> Id {
        attributes.record(&mut Line(&mut self.0.lock().unwrap()));
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, values: &tracing::span::Record<'_>) {
        values.record(&mut Line(&mut self.0.lock().unwrap()));
    }

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = self.0.lock().unwrap();
        let _ = write!(text, "\n{}:", event.metadata().target());
        event.record(&mut Line(&mut text));
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

/// The ways bytes could show in a text.
fn spellings(bytes: &[u8]) -> Vec<String> {
    let list = |radix16: bool| {
        bytes
            .iter()
            .map(|b| {
                if radix16 {
                    format!("{b:x}")
                } else {
                    b.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    vec![
        String::from_utf8_lossy(bytes).into_owned(),
        BASE64.encode(bytes),
        BASE64_NOPAD.encode(bytes),
        BASE64URL_NOPAD.encode(bytes),
        HEXLOWER.encode(bytes),
        HEXUPPER.encode(bytes),
        list(false),
        list(true),
    ]
}

#[tokio::test]
async fn invariant_7_secrets_never_reach_diagnostic_logs() {
    let captured = Captured::default();
    tracing::subscriber::set_global_default(captured.clone()).unwrap();

    let mut rig = Rig::new(None).await;
    let client = rig.session().await;
    let reply = run(&client, &header(1, 60), b"echo marker-in-output").await;
    assert_eq!(reply.exit, Some(0));
    let reply = run(&client, "not a header", b"echo marker-in-refusal").await;
    assert_eq!(reply.exit, Some(125));
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ended().await;

    let log = captured.text();
    for expected in ["helper authenticated", "session approved", "session ended"] {
        assert!(log.contains(expected), "{expected:?} was not captured");
    }
    let invite = rig.invite.as_str();
    let forbidden = [
        ("the invite", vec![invite.to_owned()]),
        (
            "the invite without its prefix",
            vec![invite.trim_start_matches("rs1.").to_owned()],
        ),
        ("the verification code", vec![common::CODE.to_owned()]),
        ("the relay token", vec![TOKEN.to_owned()]),
        ("a command or its output", vec!["marker-in".to_owned()]),
        ("a refused header", vec!["not a header".to_owned()]),
        ("the one-time secret", spellings(&SECRET)),
        ("the host key", spellings(&HOST_KEY)),
    ];
    // Says which and in which spelling, and shows neither it nor the log: the
    // output of a failed test is a log too.
    for (name, spellings) in forbidden {
        for (n, spelling) in spellings.iter().enumerate() {
            assert!(
                !log.contains(spelling),
                "{name} is in the log, spelling {n}"
            );
        }
    }
}

/// What an earlier host left and cannot be removed is said once, before the
/// invite, and the host starts all the same.
#[tokio::test]
async fn leftovers_that_stay_are_announced_and_do_not_stop_the_start() {
    let temp = tempfile::tempdir().unwrap();
    // An elevated host on Windows says where the directory really is.
    let place = temp.path().canonicalize().unwrap();
    let place = place.to_str().unwrap();
    let parent = Path::new(place.strip_prefix(r"\\?\").unwrap_or(place)).join("command_files");
    // A directory in a run directory is left as it is, by every account.
    let stuck = parent.join("run-aaaaaaaaaaaaaaaa").join("planted");
    // Private from the start, as the host insists on Unix.
    drop(crate::Runner::in_directory(&parent).unwrap());
    std::fs::create_dir_all(&stuck).unwrap();

    let (_connector, streams) = mpsc::channel(1);
    let config = HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        audit_dir: temp.path().join("logs"),
        command_files: Some(parent.clone()),
    };
    let identity = Identity {
        session_id: SessionId::from_bytes([0x0c; 16]),
        secret: Zeroizing::new(SECRET),
        host_key_seed: Zeroizing::new(HOST_KEY),
    };
    let (_handle, mut events) = launch(config, Streams(streams), identity, Options::default())
        .await
        .unwrap();
    let first = events.recv().await;
    let Some(HostEvent::LeftoversRemain {
        directory,
        entry,
        reason,
    }) = &first
    else {
        panic!("{first:?}");
    };
    assert_eq!(*directory, parent);
    assert_eq!(*entry, parent.join("run-aaaaaaaaaaaaaaaa"));
    assert_eq!(reason, "it holds a directory");
    assert!(matches!(
        events.recv().await,
        Some(HostEvent::InviteReady { .. })
    ));
}
