//! The host core from invite to end, driven by a raw SSH client over in-memory
//! streams, with the real shells of the system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{
    PATIENCE, Reply, USER, code, collect, handshake, header, header_for, run, sign_in, start,
};
use data_encoding::{BASE64, HEXLOWER};
use reach_audit::{Exit, Record, Side};
use reach_host::{
    Connector, ConnectorError, Decision, EndReason, Host, HostConfig, HostEvent, HostHandle,
    SpendReason,
};
use reach_proto::ids::RelayUrl;
use reach_proto::invite::Invite;
use reach_proto::limits::{
    COMMAND_TEXT_TIMEOUT, INVITE_TTL, MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS,
    MAX_EXTRA_CONNECTIONS,
};
use russh::ChannelMsg;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const WINDOWS: bool = cfg!(windows);

/// The text for the native shell of this system.
fn native<'a>(unix: &'a str, powershell: &'a str) -> &'a str {
    if WINDOWS { powershell } else { unix }
}

/// Says hello and then stays for a minute, having said which process it is.
fn sleeper() -> &'static str {
    native(
        "echo pid:$$\nexec sleep 60\n",
        "[Console]::Out.WriteLine(\"pid:$PID\")\nStart-Sleep 60\n",
    )
}

/// A connector that hands out the streams a test sends it.
struct Streams {
    streams: mpsc::Receiver<Result<DuplexStream, ConnectorError>>,
    /// Set when the host lets go of the connector.
    dropped: Arc<AtomicBool>,
}

impl Connector for Streams {
    type Stream = DuplexStream;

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

struct Rig {
    handle: HostHandle,
    events: mpsc::Receiver<HostEvent>,
    connector: mpsc::Sender<Result<DuplexStream, ConnectorError>>,
    connector_dropped: Arc<AtomicBool>,
    invite: Invite,
    audit: TempDir,
}

async fn config(audit: PathBuf) -> HostConfig {
    HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        audit_dir: audit,
    }
}

impl Rig {
    async fn new() -> Self {
        let audit = tempfile::tempdir().unwrap();
        let (connector, streams) = mpsc::channel(16);
        let dropped = Arc::new(AtomicBool::new(false));
        let streams = Streams {
            streams,
            dropped: dropped.clone(),
        };
        let (handle, mut events) =
            Host::start_with(config(audit.path().join("logs")).await, streams)
                .await
                .unwrap();
        let invite = match next(&mut events).await {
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
    async fn dial(&self) -> DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connector.send(Ok(far)).await.unwrap();
        near
    }

    async fn client(&self) -> common::Client {
        let stream = self.dial().await;
        timeout(PATIENCE, handshake(stream, self.invite.host_key))
            .await
            .unwrap()
            .expect("a handshake with the host key of the invite")
    }

    fn secret(&self) -> [u8; 32] {
        *self.invite.secret.expose()
    }

    /// An approved session.
    async fn session(&mut self) -> common::Client {
        let mut client = self.client().await;
        assert!(sign_in(&mut client, self.secret()).await);
        self.approve().await;
        client
    }

    async fn approve(&mut self) {
        match self.event().await {
            HostEvent::ApprovalRequested { .. } => {}
            other => panic!("expected an approval request, got {other:?}"),
        }
        self.handle.decide(Decision::Pick(code())).await;
        assert!(matches!(self.event().await, HostEvent::SessionActive));
    }

    async fn event(&mut self) -> HostEvent {
        next(&mut self.events).await
    }

    /// Reads events until the end and checks that nothing follows it.
    async fn ends_with(&mut self, end: EndReason, spent: SpendReason) -> Vec<HostEvent> {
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
    async fn closed(&mut self) {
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

    fn log_path(&self) -> PathBuf {
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.audit.path().join("logs"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files.pop().unwrap()
    }

    /// The records of the audit log, after checking its chain.
    fn records(&self) -> Vec<Record> {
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

async fn next(events: &mut mpsc::Receiver<HostEvent>) -> HostEvent {
    timeout(PATIENCE, events.recv())
        .await
        .expect("an event in time")
        .expect("an event")
}

fn pid_in(text: &[u8]) -> Option<u32> {
    String::from_utf8_lossy(text)
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .find_map(|line| line.trim().strip_prefix("pid:")?.parse().ok())
}

/// Reads a channel until the command has said which process it is, and checks
/// that the process is alive, so that "gone" later means something.
async fn reported(channel: &mut russh::Channel<russh::client::Msg>) -> u32 {
    let mut reply = Reply::default();
    let pid = timeout(PATIENCE, async {
        loop {
            if let Some(pid) = pid_in(&reply.stdout) {
                return pid;
            }
            reply.take(channel.wait().await.expect("the channel stays open"));
        }
    })
    .await
    .expect("a report of the process");
    assert!(alive(pid), "process {pid} should be running");
    pid
}

/// Whether the system still has a running process with this ID.
fn alive(pid: u32) -> bool {
    let mut query = std::process::Command::new(if WINDOWS { "tasklist" } else { "ps" });
    if WINDOWS {
        query.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]);
    } else {
        query.args(["-o", "stat=", "-p", &pid.to_string()]);
    }
    let output = query.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    if WINDOWS {
        text.contains(&format!("\"{pid}\""))
    } else {
        !text.trim().is_empty() && !text.trim().starts_with('Z')
    }
}

async fn assert_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while alive(pid) {
        assert!(Instant::now() < deadline, "process {pid} is still alive");
        sleep(Duration::from_millis(50)).await;
    }
}

fn sha(bytes: &[u8]) -> String {
    HEXLOWER.encode(&Sha256::digest(bytes))
}

fn finished(records: &[Record], wanted: u64) -> &Record {
    records
        .iter()
        .find(|record| matches!(record, Record::CommandFinished { seq, .. } if *seq == wanted))
        .expect("a finished record")
}

#[tokio::test]
async fn full_session_runs_a_command() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = run(&client, &header(1, 60), b"echo hello").await;
    assert_eq!(reply.accepted, Some(true));
    assert_eq!(String::from_utf8_lossy(&reply.stdout).trim(), "hello");
    assert_eq!(reply.exit, Some(0));
    assert!(reply.eof && reply.closed);

    match rig.event().await {
        HostEvent::CommandStarted { seq, text, .. } => {
            assert_eq!((seq, text.as_str()), (1, "echo hello"));
        }
        other => panic!("{other:?}"),
    }
    let mut shown = Vec::new();
    loop {
        match rig.event().await {
            HostEvent::CommandOutput { seq, stderr, bytes } => {
                assert_eq!((seq, stderr), (1, false));
                shown.extend_from_slice(&bytes);
            }
            HostEvent::CommandFinished {
                seq,
                exit,
                output_skipped,
            } => {
                assert_eq!((seq, exit, output_skipped), (1, Exit::Code(0), 0));
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(shown, reply.stdout);

    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
}

#[tokio::test]
async fn helper_gets_exit_status_and_split_streams() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let text = native(
        "echo out; echo err >&2; exit 3",
        "[Console]::Out.Write('out'); [Console]::Error.Write('err'); exit 3",
    );
    let reply = run(&client, &header(1, 60), text.as_bytes()).await;
    assert_eq!(String::from_utf8_lossy(&reply.stdout).trim(), "out");
    assert_eq!(String::from_utf8_lossy(&reply.stderr).trim(), "err");
    assert_eq!(reply.exit, Some(3));

    // A timeout is exit status 124.
    let reply = run(
        &client,
        &header(2, 2),
        native("sleep 60", "Start-Sleep 60").as_bytes(),
    )
    .await;
    assert_eq!(reply.exit, Some(124));
}

#[tokio::test]
async fn live_view_and_audit_log_match_what_the_helper_got() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Not UTF-8, on both streams, more than one chunk.
    let text = native(
        "i=0; while [ $i -lt 3000 ]; do printf '\\377\\000line %s of the output\\n' $i; i=$((i+1)); done; printf '\\376' >&2",
        "$o = [Console]::OpenStandardOutput(); 0..2999 | ForEach-Object { $b = [byte[]](255,0) + [Text.Encoding]::ASCII.GetBytes(\"line $_ of the output`n\"); $o.Write($b,0,$b.Length) }; $o.Flush(); $e = [Console]::OpenStandardError(); $e.Write([byte[]](254),0,1); $e.Flush()",
    );
    // The live view is read while the command runs.
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let seen = async {
        loop {
            match next(&mut rig.events).await {
                HostEvent::CommandStarted { .. } => {}
                HostEvent::CommandOutput {
                    stderr: false,
                    bytes,
                    ..
                } => stdout.extend_from_slice(&bytes),
                HostEvent::CommandOutput { bytes, .. } => stderr.extend_from_slice(&bytes),
                HostEvent::CommandFinished { output_skipped, .. } => {
                    assert_eq!(output_skipped, 0);
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
    };
    let header = header(7, 60);
    let (reply, ()) = tokio::join!(run(&client, &header, text.as_bytes()), seen);
    assert_eq!(reply.exit, Some(0));
    assert!(reply.stdout.len() > 64 * 1024);
    assert_eq!(sha(&stdout), sha(&reply.stdout));
    assert_eq!(sha(&stderr), sha(&reply.stderr));

    // The record is written before the helper has the exit status.
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
    let records = rig.records();
    match finished(&records, 7) {
        Record::CommandFinished {
            stdout_sha256,
            stderr_sha256,
            stdout: kept,
            truncated,
            ..
        } => {
            assert_eq!(*stdout_sha256, sha(&reply.stdout));
            assert_eq!(*stderr_sha256, sha(&reply.stderr));
            assert_eq!(BASE64.decode(kept.as_bytes()).unwrap(), reply.stdout);
            assert!(!truncated);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn audit_log_verifies_and_has_expected_records() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = run(&client, &header(1, 60), b"echo one").await;
    assert_eq!(reply.exit, Some(0));
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;

    let name = rig
        .log_path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let session = rig.invite.session_id.to_string();
    let parts: Vec<&str> = name.split('-').collect();
    assert_eq!(parts.len(), 3, "{name}");
    assert_eq!(parts[0].len(), "20261227T120000Z".len(), "{name}");
    assert_eq!(parts[1], &session[..8], "{name}");
    assert_eq!(parts[2], "host.jsonl", "{name}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&rig.log_path()), 0o600);
        assert_eq!(mode(&rig.audit.path().join("logs")), 0o700);
    }

    let records = rig.records();
    assert_eq!(records.len(), 4, "{records:?}");
    match &records[0] {
        Record::SessionOpened {
            side,
            session_id,
            host_key,
            device_key,
            helper_label,
            verification_code,
            relay,
            version,
            ..
        } => {
            assert_eq!(*side, Side::Host);
            assert_eq!(*session_id, session);
            assert_eq!(*host_key, rig.invite.host_key.to_string());
            assert!(device_key.starts_with("SHA256:"));
            assert_eq!(helper_label, USER);
            assert_eq!(verification_code, common::CODE);
            assert_eq!(relay, "ws://127.0.0.1:1");
            assert!(!version.is_empty());
        }
        other => panic!("{other:?}"),
    }
    match &records[1] {
        Record::CommandStarted {
            seq,
            shell,
            text,
            text_sha256,
        } => {
            assert_eq!(*seq, 1);
            assert_eq!(*shell, reach_host::Runner::default_shell().to_string());
            assert_eq!(text, "echo one");
            assert_eq!(*text_sha256, sha(b"echo one"));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        records[2],
        Record::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            ..
        }
    ));
    assert_eq!(
        records[3],
        Record::SessionClosed {
            reason: "helper disconnected".to_owned()
        }
    );
}

#[tokio::test]
async fn invariant_6_disconnect_kills_running_command_and_spends_invite() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut channel = start(&client, &header(1, 600), sleeper().as_bytes()).await;
    let pid = reported(&mut channel).await;
    rig.handle.disconnect().await;
    rig.handle.disconnect().await;
    assert_gone(pid).await;
    let before = rig
        .ends_with(EndReason::HostDisconnected, SpendReason::SessionEnded)
        .await;
    assert!(
        before.iter().any(|event| matches!(
            event,
            HostEvent::CommandFinished {
                exit: Exit::Killed,
                ..
            }
        )),
        "{before:?}"
    );
    let records = rig.records();
    assert!(matches!(
        finished(&records, 1),
        Record::CommandFinished {
            exit: Exit::Killed,
            ..
        }
    ));
    assert_eq!(
        records.last(),
        Some(&Record::SessionClosed {
            reason: "host disconnected".to_owned()
        })
    );
    timeout(PATIENCE, client).await.unwrap().ok();
}

#[tokio::test]
async fn dropping_the_host_kills_everything() {
    for drop_handle in [true, false] {
        let mut rig = Rig::new().await;
        let client = rig.session().await;
        let mut channel = start(&client, &header(1, 600), sleeper().as_bytes()).await;
        let pid = reported(&mut channel).await;
        let Rig {
            handle,
            events,
            connector,
            connector_dropped,
            audit,
            ..
        } = rig;
        // Either alone stops the host core.
        let kept = if drop_handle {
            let clone = handle.clone();
            drop(handle);
            sleep(Duration::from_millis(100)).await;
            assert!(alive(pid), "a clone of the handle is left");
            drop(clone);
            (Some(events), None)
        } else {
            drop(events);
            (None, Some(handle))
        };
        assert_gone(pid).await;
        if let Some(mut events) = kept.0 {
            timeout(PATIENCE, async { while events.recv().await.is_some() {} })
                .await
                .unwrap();
        }
        if let Some(handle) = kept.1 {
            timeout(PATIENCE, handle.closed()).await.unwrap();
        }
        assert!(connector_dropped.load(Ordering::SeqCst));
        drop((connector, audit));
    }
}

#[tokio::test]
async fn stream_eof_mid_command_ends_session_and_kills() {
    let mut rig = Rig::new().await;
    // A stream the test can cut: the client sits behind a copying task.
    let (near, relay_near) = tokio::io::duplex(64 * 1024);
    let (relay_far, far) = tokio::io::duplex(64 * 1024);
    let relay = tokio::spawn(async move {
        let (mut a, mut b) = (relay_near, relay_far);
        let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
    });
    rig.connector.send(Ok(far)).await.unwrap();
    let mut client = handshake(near, rig.invite.host_key).await.unwrap();
    assert!(sign_in(&mut client, rig.secret()).await);
    rig.approve().await;
    let mut channel = start(&client, &header(1, 600), sleeper().as_bytes()).await;
    let pid = reported(&mut channel).await;
    relay.abort();
    assert_gone(pid).await;
    let mut reason = None;
    loop {
        match rig.event().await {
            HostEvent::SessionEnded { reason: end } => reason = Some(end),
            HostEvent::InviteSpent { .. } => break,
            _ => {}
        }
    }
    assert!(
        matches!(
            reason,
            Some(EndReason::HelperDisconnected | EndReason::ConnectionLost)
        ),
        "{reason:?}"
    );
    rig.closed().await;
    assert!(matches!(
        rig.records().last(),
        Some(Record::SessionClosed { .. })
    ));
}

#[tokio::test]
async fn closing_the_channel_or_a_signal_kills_the_command() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Events are drained elsewhere, so that the host never waits for them.
    let mut events = std::mem::replace(&mut rig.events, mpsc::channel(1).1);
    let (seen, mut exits) = mpsc::channel(8);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if let HostEvent::CommandFinished { seq, exit, .. } = event {
                seen.send((seq, exit)).await.unwrap();
            }
        }
    });

    let mut channel = start(&client, &header(1, 600), sleeper().as_bytes()).await;
    let pid = reported(&mut channel).await;
    channel.close().await.unwrap();
    assert_gone(pid).await;
    assert_eq!(exits.recv().await, Some((1, Exit::Killed)));

    let mut channel = start(&client, &header(2, 600), sleeper().as_bytes()).await;
    let pid = reported(&mut channel).await;
    channel.signal(russh::Sig::TERM).await.unwrap();
    let reply = collect(&mut channel).await;
    assert_eq!(reply.exit, Some(125));
    assert_gone(pid).await;
    assert_eq!(exits.recv().await, Some((2, Exit::Killed)));

    // The session goes on.
    assert_eq!(run(&client, &header(3, 60), b"exit 0").await.exit, Some(0));
}

#[tokio::test]
async fn invariant_4_invite_admits_one_session_only() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
    // The right key and secret again: there is nobody to talk to any more.
    let (_near, far) = tokio::io::duplex(1024);
    assert!(rig.connector.send(Ok(far)).await.is_err());
}

#[tokio::test]
async fn second_connection_during_session_is_refused() {
    let mut rig = Rig::new().await;
    let session = rig.session().await;
    for _ in 0..3 {
        let mut second = rig.client().await;
        assert!(!sign_in(&mut second, rig.secret()).await);
    }
    // Pending connections that say nothing do not pile up: beyond the bound a
    // stream is dropped.
    let mut silent = Vec::new();
    for _ in 0..MAX_EXTRA_CONNECTIONS {
        silent.push(rig.client().await);
    }
    let dropped = rig.dial().await;
    assert!(
        timeout(PATIENCE, handshake(dropped, rig.invite.host_key))
            .await
            .unwrap()
            .is_err()
    );
    assert!(rig.events.try_recv().is_err(), "no event for any of them");
    assert_eq!(run(&session, &header(1, 60), b"exit 0").await.exit, Some(0));
    // Nothing the connector says now ends the session.
    for error in [ConnectorError::Conflict, ConnectorError::Unauthorized] {
        rig.connector.send(Err(error)).await.unwrap();
    }
    assert_eq!(run(&session, &header(2, 60), b"exit 0").await.exit, Some(0));
}

#[tokio::test]
async fn second_connection_while_pending_is_refused() {
    let mut rig = Rig::new().await;
    let mut first = rig.client().await;
    assert!(sign_in(&mut first, rig.secret()).await);
    assert!(matches!(
        rig.event().await,
        HostEvent::ApprovalRequested { .. }
    ));
    let mut second = rig.client().await;
    assert!(!sign_in(&mut second, rig.secret()).await);
    rig.handle.decide(Decision::Pick(code())).await;
    assert!(matches!(rig.event().await, HostEvent::SessionActive));
}

#[tokio::test]
async fn pre_auth_drop_leaves_invite_usable() {
    let mut rig = Rig::new().await;
    drop(rig.dial().await);
    let client = rig.client().await;
    drop(client);
    let client = rig.session().await;
    assert_eq!(run(&client, &header(1, 60), b"exit 0").await.exit, Some(0));
}

#[tokio::test]
async fn denial_ends_the_host() {
    let mut rig = Rig::new().await;
    let mut client = rig.client().await;
    assert!(sign_in(&mut client, rig.secret()).await);
    assert!(matches!(
        rig.event().await,
        HostEvent::ApprovalRequested { .. }
    ));
    rig.handle.decide(Decision::Deny).await;
    rig.ends_with(EndReason::HostDisconnected, SpendReason::Denied)
        .await;
    assert!(
        !rig.audit
            .path()
            .join("logs")
            .read_dir()
            .unwrap()
            .any(|_| true),
        "no session, no log"
    );
}

#[tokio::test]
async fn disconnect_before_any_session_closes_the_host() {
    let mut rig = Rig::new().await;
    rig.handle.disconnect().await;
    assert!(matches!(
        rig.event().await,
        HostEvent::InviteSpent {
            reason: SpendReason::HostClosed
        }
    ));
    rig.closed().await;
}

#[tokio::test]
async fn disconnect_while_pending_is_a_refusal() {
    let mut rig = Rig::new().await;
    let mut client = rig.client().await;
    assert!(sign_in(&mut client, rig.secret()).await);
    assert!(matches!(
        rig.event().await,
        HostEvent::ApprovalRequested { .. }
    ));
    rig.handle.disconnect().await;
    rig.ends_with(EndReason::HostDisconnected, SpendReason::Denied)
        .await;
}

/// Without a live view nothing runs: a front end that stops taking events ends
/// the session, and every command that ran was announced to it first.
#[tokio::test]
async fn a_front_end_that_takes_nothing_ends_the_session() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Fills the places that output may take.
    let fill = native(
        "head -c 52428800 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; 1..800 | ForEach-Object { $o.Write($b,0,$b.Length) }; $o.Flush()",
    );
    assert_eq!(
        run(&client, &header(1, 600), fill.as_bytes()).await.exit,
        Some(0)
    );
    let mut ran = Vec::new();
    for seq in 2..100 {
        let marker = rig.audit.path().join(format!("ran-{seq}"));
        let Ok(mut channel) = client.channel_open_session().await else {
            break;
        };
        let text = format!("echo x > '{}'", marker.display());
        let _ = channel.exec(true, header(seq, 60)).await;
        let _ = channel.data(text.as_bytes()).await;
        let _ = channel.eof().await;
        collect(&mut channel).await;
        if marker.exists() {
            ran.push(seq);
        }
    }
    let mut announced = Vec::new();
    let reason = loop {
        match rig.event().await {
            HostEvent::CommandStarted { seq, .. } if seq > 1 => announced.push(seq),
            HostEvent::SessionEnded { reason } => break reason,
            _ => {}
        }
    };
    assert_eq!(reason, EndReason::HostClosed);
    assert!(!ran.is_empty());
    assert_eq!(ran, announced);
}

#[tokio::test(start_paused = true)]
async fn unused_invite_expires() {
    let mut rig = Rig::new().await;
    let began = tokio::time::Instant::now();
    let event = timeout(2 * INVITE_TTL, rig.events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            event,
            HostEvent::InviteSpent {
                reason: SpendReason::Expired
            }
        ),
        "{event:?}"
    );
    let waited = began.elapsed();
    assert!(
        waited >= INVITE_TTL - Duration::from_secs(1) && waited <= INVITE_TTL,
        "{waited:?}"
    );
    rig.closed().await;
}

#[tokio::test(start_paused = true)]
async fn five_wrong_secrets_end_the_host() {
    let mut rig = Rig::new().await;
    let mut client = rig.client().await;
    for _ in 0..5 {
        assert!(!sign_in(&mut client, [1; 32]).await);
    }
    drop(client);
    assert!(matches!(
        rig.event().await,
        HostEvent::InviteSpent {
            reason: SpendReason::TooManyFailures
        }
    ));
    rig.closed().await;
}

#[tokio::test(start_paused = true)]
async fn a_relay_that_refuses_access_ends_the_host() {
    for error in [ConnectorError::Unauthorized, ConnectorError::Conflict] {
        let mut rig = Rig::new().await;
        rig.connector.send(Err(error.clone())).await.unwrap();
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
        rig.closed().await;
    }
}

#[tokio::test(start_paused = true)]
async fn an_unavailable_relay_is_tried_again() {
    let rig = Rig::new().await;
    let began = tokio::time::Instant::now();
    for _ in 0..10 {
        let error = ConnectorError::Unavailable("no network".to_owned());
        rig.connector.send(Err(error)).await.unwrap();
    }
    let stream = rig.dial().await;
    timeout(INVITE_TTL, handshake(stream, rig.invite.host_key))
        .await
        .unwrap()
        .unwrap();
    // 0.5 s doubling to 16 s, then four times the cap of 30 s.
    let waited = began.elapsed();
    let expected = Duration::from_millis(151_500);
    assert!(
        waited >= expected && waited < expected + Duration::from_secs(1),
        "{waited:?}"
    );
}

/// A network that drops while the host waits can leave the relay holding the
/// old registration for a while.
#[tokio::test(start_paused = true)]
async fn a_conflict_after_a_lost_connection_is_tried_again() {
    let mut rig = Rig::new().await;
    let lost = ConnectorError::Unavailable("the connection was lost".to_owned());
    for error in [lost, ConnectorError::Conflict] {
        rig.connector.send(Err(error)).await.unwrap();
    }
    rig.session().await;
}

#[tokio::test]
async fn bad_exec_headers_are_refused() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let long = format!(
        r#"{{"seq":1,"shell":null,"timeout_secs":5{}}}"#,
        " ".repeat(1024)
    );
    let bad = [
        r#"{"seq":1,"shell":null,"timeout_secs":5,"cwd":"/"}"#,
        r#"{"seq":1,"shell":null,"timeout_secs":0}"#,
        r#"{"seq":1,"shell":null,"timeout_secs":86401}"#,
        r#"{"seq":0,"shell":null,"timeout_secs":5}"#,
        "echo not a header",
        long.as_str(),
    ];
    for bad in bad {
        let marker = rig.audit.path().join("ran");
        let text = format!("echo x > '{}'", marker.display());
        let reply = run(&client, bad, text.as_bytes()).await;
        assert_eq!(reply.accepted, Some(false), "{bad}");
        assert_eq!(reply.exit, Some(125), "{bad}");
        assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
        assert!(reply.stdout.is_empty());
        assert!(!marker.exists(), "{bad}");
    }
    assert!(rig.events.try_recv().is_err(), "no command was reported");
    assert_eq!(run(&client, &header(1, 60), b"exit 0").await.exit, Some(0));
}

#[tokio::test]
async fn the_command_number_must_increase() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    assert_eq!(run(&client, &header(5, 60), b"exit 0").await.exit, Some(0));
    for seq in [5, 4, 1] {
        let reply = run(&client, &header(seq, 60), b"exit 0").await;
        assert_eq!(reply.accepted, Some(false), "{seq}");
        assert_eq!(reply.exit, Some(125));
    }
    assert_eq!(run(&client, &header(6, 60), b"exit 0").await.exit, Some(0));
}

#[tokio::test]
async fn a_command_text_over_the_limit_is_refused() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut channel = client.channel_open_session().await.unwrap();
    channel.exec(true, header(1, 60)).await.unwrap();
    // One byte too many and no end of the text: the host does not wait for it.
    channel
        .data(&vec![b'#'; MAX_COMMAND_LEN + 1][..])
        .await
        .unwrap();
    let reply = collect(&mut channel).await;
    assert_eq!(reply.accepted, Some(true));
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
    assert!(rig.events.try_recv().is_err(), "no command was reported");

    // Exactly the limit is run.
    let mut text = b"exit 0\n#".to_vec();
    text.resize(MAX_COMMAND_LEN, b'#');
    assert_eq!(run(&client, &header(2, 60), &text).await.exit, Some(0));
}

#[tokio::test]
async fn a_command_text_that_is_not_utf8_is_refused() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = run(&client, &header(1, 60), b"echo \xff").await;
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
    assert!(rig.events.try_recv().is_err(), "no command was reported");
}

#[tokio::test(start_paused = true)]
async fn a_command_text_that_never_ends_is_refused() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut channel = client.channel_open_session().await.unwrap();
    let began = tokio::time::Instant::now();
    channel.exec(true, header(1, 60)).await.unwrap();
    channel.data(&b"echo half"[..]).await.unwrap();
    let mut reply = Reply::default();
    while let Some(message) = timeout(2 * COMMAND_TEXT_TIMEOUT, channel.wait())
        .await
        .unwrap()
    {
        reply.take(message);
    }
    assert_eq!(reply.exit, Some(125));
    assert!(reply.closed);
    assert!(began.elapsed() >= COMMAND_TEXT_TIMEOUT);
    assert!(rig.events.try_recv().is_err(), "no command was reported");
}

/// A text the helper did not end is half a command: nothing of it runs.
#[tokio::test]
async fn a_command_whose_text_is_not_ended_does_not_run() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let marker = rig.audit.path().join("ran");
    let channel = client.channel_open_session().await.unwrap();
    channel.exec(true, header(1, 60)).await.unwrap();
    let text = format!("echo x > '{}'", marker.display());
    channel.data(text.as_bytes()).await.unwrap();
    channel.close().await.unwrap();
    // A later command has run, so the closed channel has been dealt with.
    assert_eq!(run(&client, &header(2, 60), b"exit 0").await.exit, Some(0));
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
    assert!(!marker.exists());
    // Opened, the second command's two records, closed.
    assert_eq!(rig.records().len(), 4);
}

/// Text before its request would be lost, and the rest of it would run.
#[tokio::test]
async fn text_sent_before_the_request_refuses_the_command() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut channel = client.channel_open_session().await.unwrap();
    channel.data(&b"echo the first half "[..]).await.unwrap();
    channel.exec(true, header(1, 60)).await.unwrap();
    let _ = channel.data(&b"and the second"[..]).await;
    let _ = channel.eof().await;
    let reply = collect(&mut channel).await;
    assert_eq!(reply.accepted, Some(false));
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
    assert!(rig.events.try_recv().is_err(), "no command was reported");
}

#[tokio::test]
async fn one_channel_is_one_command() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut channel = client.channel_open_session().await.unwrap();
    channel.exec(true, header(1, 60)).await.unwrap();
    for request in 0..4 {
        match request {
            0 => channel.exec(true, header(2, 60)).await,
            1 => channel.request_shell(true).await,
            2 => channel.set_env(true, "PATH", "/tmp").await,
            _ => channel.request_pty(true, "xterm", 80, 24, 0, 0, &[]).await,
        }
        .unwrap();
    }
    channel.data(&b"exit 0"[..]).await.unwrap();
    channel.eof().await.unwrap();
    let (mut answers, mut exit) = (Vec::new(), None);
    while let Some(message) = timeout(PATIENCE, channel.wait()).await.unwrap() {
        match message {
            ChannelMsg::Success => answers.push(true),
            ChannelMsg::Failure => answers.push(false),
            ChannelMsg::ExitStatus { exit_status } => exit = Some(exit_status),
            _ => {}
        }
    }
    assert_eq!(answers, [true, false, false, false, false]);
    assert_eq!(exit, Some(0));
}

#[tokio::test]
async fn commands_run_concurrently_up_to_the_limit() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut running = Vec::new();
    for seq in 1..=MAX_CONCURRENT_COMMANDS as u64 {
        let text = sleeper();
        let channel = if seq <= 2 {
            start(&client, &header(seq, 600), text.as_bytes()).await
        } else {
            client.channel_open_session().await.unwrap()
        };
        running.push(channel);
    }
    let first = reported(&mut running[0]).await;
    let second = reported(&mut running[1]).await;
    assert!(alive(first) && alive(second));
    assert!(matches!(
        client.channel_open_session().await,
        Err(russh::Error::ChannelOpenFailure(_))
    ));
    // A closed channel makes room.
    running.remove(0).close().await.unwrap();
    assert_gone(first).await;
    let deadline = Instant::now() + PATIENCE;
    while client.channel_open_session().await.is_err() {
        assert!(Instant::now() < deadline, "no room was made");
        sleep(Duration::from_millis(20)).await;
    }
    rig.handle.disconnect().await;
    assert_gone(second).await;
}

#[tokio::test]
async fn a_shell_that_is_missing_is_reported() {
    if WINDOWS {
        // Every shell of the protocol that Windows can have may be installed.
        return;
    }
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let reply = run(&client, &header_for(1, "cmd", 60), b"exit 0").await;
    assert_eq!(reply.accepted, Some(true));
    assert_eq!(reply.exit, Some(125));
    assert!(reply.stderr.starts_with(b"reachshell: "), "{reply:?}");
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    rig.ends_with(EndReason::HelperDisconnected, SpendReason::SessionEnded)
        .await;
    match finished(&rig.records(), 1) {
        Record::CommandFinished {
            exit,
            stderr_sha256,
            ..
        } => {
            assert_eq!(*exit, Exit::Code(125));
            assert_eq!(*stderr_sha256, sha(&reply.stderr));
        }
        other => panic!("{other:?}"),
    }
}

/// Review focus: a front end that lags costs the live view output, never the
/// command or the helper.
#[tokio::test]
async fn slow_front_end_does_not_stall_the_command() {
    const SIZE: usize = 50 * 1024 * 1024;
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // No event is read while the command runs.
    let text = native(
        "head -c 52428800 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; 1..800 | ForEach-Object { $o.Write($b,0,$b.Length) }; $o.Flush()",
    );
    let reply = run(&client, &header(1, 600), text.as_bytes()).await;
    assert_eq!(reply.stdout.len(), SIZE);
    assert_eq!(reply.exit, Some(0));

    let mut shown = 0;
    let skipped = loop {
        match rig.event().await {
            HostEvent::CommandStarted { .. } => {}
            HostEvent::CommandOutput { bytes, .. } => shown += bytes.len(),
            HostEvent::CommandFinished {
                exit,
                output_skipped,
                ..
            } => {
                assert_eq!(exit, Exit::Code(0));
                break output_skipped;
            }
            other => panic!("{other:?}"),
        }
    };
    assert!(skipped > 0);
    assert_eq!(shown + skipped as usize, SIZE);
    // The session is still there.
    assert_eq!(run(&client, &header(2, 60), b"exit 0").await.exit, Some(0));
    client
        .disconnect(russh::Disconnect::ByApplication, "", "")
        .await
        .unwrap();
    loop {
        if let HostEvent::InviteSpent { .. } = rig.event().await {
            break;
        }
    }
    match finished(&rig.records(), 1) {
        Record::CommandFinished {
            stdout_sha256,
            truncated,
            ..
        } => {
            assert!(*truncated);
            assert_eq!(*stdout_sha256, sha(&vec![0; SIZE]));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_session_whose_log_cannot_be_opened_does_not_become_active() {
    let mut rig = Rig::new().await;
    let logs = rig.audit.path().join("logs");
    std::fs::remove_dir(&logs).unwrap();
    std::fs::write(&logs, b"not a directory").unwrap();
    let mut client = rig.client().await;
    assert!(sign_in(&mut client, rig.secret()).await);
    assert!(matches!(
        rig.event().await,
        HostEvent::ApprovalRequested { .. }
    ));
    rig.handle.decide(Decision::Pick(code())).await;
    rig.ends_with(EndReason::AuditFailed, SpendReason::SessionEnded)
        .await;
    assert!(client.channel_open_session().await.is_err());
}

/// The host core against a real relay, with the connector it uses in earnest.
#[tokio::test]
async fn a_session_through_the_relay() {
    let relay = reach_relay::Relay::bind(
        "127.0.0.1:0".parse().unwrap(),
        Arc::new(reach_relay::OpenAdmission),
        reach_relay::RelayLimits::default(),
    )
    .await
    .unwrap();
    let url = RelayUrl::parse(&format!("ws://{}", relay.local_addr())).unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(relay.run(async {
        let _ = stopped.await;
    }));
    let audit = tempfile::tempdir().unwrap();
    let mut config = config(audit.path().join("logs")).await;
    config.relay = url.clone();
    let (handle, mut events) = Host::start(config).await.unwrap();
    let invite = match next(&mut events).await {
        HostEvent::InviteReady { invite, .. } => Invite::decode(&invite).unwrap(),
        other => panic!("{other:?}"),
    };
    assert_eq!(invite.relay, url);

    let stream = timeout(PATIENCE, async {
        loop {
            match reach_tunnel::connect(
                &url,
                None,
                &invite.session_id,
                reach_proto::relay::Role::Helper,
            )
            .await
            {
                Ok(stream) => break stream,
                // The host has not registered yet.
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .unwrap();
    let mut client = handshake(stream, invite.host_key).await.unwrap();
    assert!(sign_in(&mut client, *invite.secret.expose()).await);
    assert!(matches!(
        next(&mut events).await,
        HostEvent::ApprovalRequested { .. }
    ));
    handle.decide(Decision::Pick(code())).await;
    assert!(matches!(next(&mut events).await, HostEvent::SessionActive));
    // The relay answers the host's further registrations with a conflict,
    // which must not end the session. The wait covers the first ones.
    sleep(Duration::from_secs(1)).await;
    assert_eq!(run(&client, &header(1, 60), b"exit 0").await.exit, Some(0));
    handle.disconnect().await;
    let mut ended = false;
    loop {
        match next(&mut events).await {
            HostEvent::SessionEnded { reason } => {
                assert_eq!(reason, EndReason::HostDisconnected);
                ended = true;
            }
            HostEvent::InviteSpent { .. } => break,
            HostEvent::RelayFailed { error } => panic!("{error:?}"),
            _ => {}
        }
    }
    assert!(ended);
    timeout(PATIENCE, handle.closed()).await.unwrap();
    drop(stop);
}
