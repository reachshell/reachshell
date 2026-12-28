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
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use common::{
    FLOOD, PATIENCE, Reply, STALL, USER, code, collect, handshake, handshake_with_window, header,
    header_for, run, sign_in, start,
};
use data_encoding::{BASE64, HEXLOWER};
use reach_audit::{Exit, Record, Side};
use reach_host::{
    Connector, ConnectorError, Decision, EndReason, Host, HostConfig, HostEvent, HostEvents,
    HostHandle, SpendReason,
};
use reach_proto::ids::RelayUrl;
use reach_proto::invite::Invite;
use reach_proto::limits::{
    COMMAND_TEXT_TIMEOUT, EVENT_CHANNEL_CAPACITY, HELPER_SEND_TIMEOUT, INVITE_TTL, MAX_COMMAND_LEN,
    MAX_CONCURRENT_COMMANDS, MAX_EXTRA_CONNECTIONS, MAX_REFUSED_COMMANDS, OUTPUT_EVENT_RESERVE,
};
use russh::ChannelMsg;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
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
    /// How long the relay takes to give the host its place.
    place_after: Duration,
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

struct Rig {
    handle: HostHandle,
    events: HostEvents,
    connector: mpsc::Sender<Result<DuplexStream, ConnectorError>>,
    connector_dropped: Arc<AtomicBool>,
    invite: Invite,
    audit: TempDir,
}

async fn config(audit: PathBuf) -> HostConfig {
    HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        command_files: Some(audit.with_file_name("command_files")),
        audit_dir: audit,
    }
}

impl Rig {
    async fn new() -> Self {
        Self::with_a_place_after(Duration::ZERO).await
    }

    async fn with_a_place_after(place_after: Duration) -> Self {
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

async fn next(events: &mut HostEvents) -> HostEvent {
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
            elevated,
            version,
        } => {
            assert_eq!(*side, Side::Host);
            assert_eq!(*session_id, session);
            assert_eq!(*host_key, rig.invite.host_key.to_string());
            assert!(device_key.starts_with("SHA256:"));
            assert_eq!(helper_label, USER);
            assert_eq!(verification_code, common::CODE);
            assert_eq!(relay, "ws://127.0.0.1:1");
            // The host knows its own rights, unlike the helper.
            assert_eq!(*elevated, Some(reach_host::is_elevated()));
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
    let mut events = rig.events;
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
    // Only once the host has taken them is anything shown by what follows. It
    // handles each before this task runs again.
    timeout(PATIENCE, async {
        while rig.connector.capacity() < rig.connector.max_capacity() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    // What the first command left in the queue aside, nothing says so.
    while let Ok(event) = rig.events.try_recv() {
        assert!(
            !matches!(
                event,
                HostEvent::RelayFailed { .. } | HostEvent::InviteSpent { .. }
            ),
            "{event:?}"
        );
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
    // Fills all but about a MiB of the backlog.
    let fill = native(
        "head -c 15728640 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; 1..240 | ForEach-Object { $o.Write($b,0,$b.Length) }; $o.Flush()",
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
        // Long, so that only a few fit into what is left.
        let mut text = format!("echo x > '{}'\n#", marker.display());
        text.push_str(&"#".repeat(256 * 1024));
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

/// A command text of exactly the longest length, which does `first`.
fn longest_text(first: &str) -> Vec<u8> {
    let mut text = format!("{first}\n#").into_bytes();
    text.resize(MAX_COMMAND_LEN, b'#');
    text
}

/// Starts a command that floods its channel, and leaves the channel unread.
async fn stall(client: &common::Client, header: &str) -> (russh::Channel<russh::client::Msg>, u32) {
    let mut channel = start(client, header, FLOOD.as_bytes()).await;
    let pid = reported(&mut channel).await;
    sleep(STALL).await;
    (channel, pid)
}

/// Every event up to and with the spent invite.
async fn drain(rig: &mut Rig) -> Vec<HostEvent> {
    let mut events = Vec::new();
    loop {
        events.push(rig.event().await);
        if let Some(HostEvent::InviteSpent { .. }) = events.last() {
            return events;
        }
    }
}

fn exit_of(events: &[HostEvent], wanted: u64) -> Option<Exit> {
    events.iter().find_map(|event| match event {
        HostEvent::CommandFinished { seq, exit, .. } if *seq == wanted => Some(exit.clone()),
        _ => None,
    })
}

fn ended_as(events: &[HostEvent]) -> Option<EndReason> {
    events.iter().find_map(|event| match event {
        HostEvent::SessionEnded { reason } => Some(*reason),
        _ => None,
    })
}

/// The live view is bounded in bytes too: a front end that reads nothing never
/// has more than the budget waiting, and no command runs that did not fit.
#[tokio::test]
async fn the_live_view_backlog_is_bounded_by_bytes() {
    const BUDGET: usize = 16 * 1024 * 1024;
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let mut ran = Vec::new();
    for seq in 1..40 {
        let marker = rig.audit.path().join(format!("ran-{seq}"));
        let text = longest_text(&format!("echo x > '{}'", marker.display()));
        let Ok(mut channel) = client.channel_open_session().await else {
            break;
        };
        let _ = channel.exec(true, header(seq, 60)).await;
        let _ = channel.data(&text[..]).await;
        let _ = channel.eof().await;
        collect(&mut channel).await;
        if marker.exists() {
            ran.push(seq);
        }
    }
    let events = drain(&mut rig).await;
    let announced: Vec<(u64, usize)> = events
        .iter()
        .filter_map(|event| match event {
            HostEvent::CommandStarted { seq, text, .. } => Some((*seq, text.len())),
            _ => None,
        })
        .collect();
    assert_eq!(ended_as(&events), Some(EndReason::HostClosed));
    assert!(announced.iter().map(|(_, len)| len).sum::<usize>() <= BUDGET);
    let announced: Vec<u64> = announced.into_iter().map(|(seq, _)| seq).collect();
    assert_eq!(announced, (1..=16).collect::<Vec<_>>());
    assert_eq!(ran, announced);
}

/// A helper that takes nothing cannot keep a session alive whose front end has
/// stopped taking what happens.
#[tokio::test]
async fn a_stalled_helper_does_not_delay_a_front_end_failure() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Nearly the whole backlog; nothing is read from here on.
    for seq in 1..=15 {
        let reply = run(&client, &header(seq, 60), &longest_text("exit 0")).await;
        assert_eq!(reply.exit, Some(0));
    }
    let (_stalled, pid) = stall(&client, &header(16, 600)).await;
    let began = Instant::now();
    let _refused = start(&client, &header(17, 60), &longest_text("exit 0")).await;
    // Without anyone reading anything.
    assert_gone(pid).await;
    let took = began.elapsed();
    assert!(took < Duration::from_secs(12), "{took:?}");
    let events = drain(&mut rig).await;
    assert_eq!(ended_as(&events), Some(EndReason::HostClosed));
    assert_eq!(exit_of(&events, 16), Some(Exit::Killed));
    assert_eq!(exit_of(&events, 17), None);
    let records = rig.records();
    assert!(matches!(
        finished(&records, 16),
        Record::CommandFinished {
            exit: Exit::Killed,
            ..
        }
    ));
    assert!(matches!(records.last(), Some(Record::SessionClosed { .. })));
}

/// The record and the event of a command that was stopped do not wait for a
/// helper that takes nothing.
#[tokio::test]
async fn a_stalled_helper_does_not_delay_the_end_of_a_timed_out_command() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // PowerShell takes its time to start.
    let limit = if WINDOWS { 20 } else { 5 };
    let began = Instant::now();
    let (_stalled, pid) = stall(&client, &header(1, limit)).await;
    let soon = Duration::from_secs(u64::from(limit) + 5);
    let exit = loop {
        let event = timeout(soon, rig.events.recv())
            .await
            .expect("the command is reported as finished")
            .expect("an event");
        if let HostEvent::CommandFinished { exit, .. } = event {
            break exit;
        }
    };
    assert_eq!(exit, Exit::TimedOut);
    assert!(began.elapsed() < soon);
    assert_gone(pid).await;
    let log = std::fs::read_to_string(rig.log_path()).unwrap();
    assert!(log.contains("command_finished"), "no record yet");
}

#[cfg(unix)]
#[tokio::test]
async fn a_host_that_cannot_write_its_audit_folder_does_not_start() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    std::fs::create_dir(&logs).unwrap();
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root writes there all the same.
    if std::fs::write(logs.join("probe"), b"").is_ok() {
        return;
    }
    let (_connector, streams) = mpsc::channel(1);
    let streams = Streams {
        streams,
        dropped: Arc::default(),
        place_after: Duration::ZERO,
    };
    let started = Host::start_with(config(logs).await, streams).await;
    assert!(matches!(started, Err(reach_host::HostError::AuditDir(_))));
}

/// One exec of a short command on a channel of its own, which is not read.
/// `None` if the channel or the command is refused.
async fn attempt_one(
    client: &common::Client,
    seq: u64,
) -> Option<russh::Channel<russh::client::Msg>> {
    let mut channel = client.channel_open_session().await.ok()?;
    channel.exec(true, header(seq, 60)).await.ok()?;
    loop {
        match timeout(PATIENCE, channel.wait()).await.unwrap()? {
            russh::ChannelMsg::Success => break,
            russh::ChannelMsg::Failure => return None,
            _ => {}
        }
    }
    // Either may fail for a command the host has given up on.
    let _ = channel.data(&b"exit 0"[..]).await;
    let _ = channel.eof().await;
    Some(channel)
}

/// Polls until the count of command tasks is `wanted`.
async fn tasks_come_to(rig: &Rig, wanted: usize) {
    timeout(Duration::from_secs(10), async {
        while rig.handle.live_command_tasks() != wanted {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} command tasks", rig.handle.live_command_tasks()));
}

/// A command holds its place until its task is done, so a helper that takes
/// nothing cannot pile tasks up.
#[tokio::test]
async fn a_stalled_helper_cannot_pile_up_command_tasks() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let (stalled, pid) = stall(&client, &header(1, 600)).await;

    // Commands that end, on channels left open.
    let mut held = Vec::new();
    for seq in 2..60 {
        held.extend(attempt_one(&client, seq).await);
        let live = rig.handle.live_command_tasks();
        assert!(live <= MAX_CONCURRENT_COMMANDS, "{live} command tasks");
    }
    assert_eq!(held.len(), MAX_CONCURRENT_COMMANDS - 1);
    tasks_come_to(&rig, MAX_CONCURRENT_COMMANDS).await;

    // Closing a channel ends its task at once.
    for channel in held {
        channel.close().await.unwrap();
    }
    tasks_come_to(&rig, 1).await;

    for seq in 60..120 {
        if let Some(channel) = attempt_one(&client, seq).await {
            channel.close().await.unwrap();
        }
        let live = rig.handle.live_command_tasks();
        assert!(live <= MAX_CONCURRENT_COMMANDS, "{live} command tasks");
    }
    tasks_come_to(&rig, 1).await;
    assert!(alive(pid), "the stalled command goes on");
    stalled.close().await.unwrap();
    assert_gone(pid).await;
    tasks_come_to(&rig, 0).await;
}

/// Lets the limit for a helper that takes nothing pass.
async fn pass_the_send_limit() {
    tokio::time::pause();
    tokio::time::advance(HELPER_SEND_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
}

/// Reads a channel until the connection has no more of it.
async fn until_gone(channel: &mut russh::Channel<russh::client::Msg>) -> Reply {
    let mut reply = Reply::default();
    timeout(PATIENCE, async {
        while let Some(message) = channel.wait().await {
            reply.take(message);
        }
    })
    .await
    .expect("the connection closes");
    reply
}

/// A command that has ended, with output the helper does not take, is not left
/// behind in silence: the session ends.
#[tokio::test]
async fn a_finished_command_the_helper_does_not_take_ends_the_session() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // A little more than the window of the channel (2 MiB), so that all of it
    // leaves the host and the end of it does not arrive.
    let text = native(
        "head -c 2117152 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 2117152; $o.Write($b,0,$b.Length); $o.Flush()",
    );
    let mut channel = start(&client, &header(1, 600), text.as_bytes()).await;
    loop {
        if let HostEvent::CommandFinished { exit, .. } = rig.event().await {
            assert_eq!(exit, Exit::Code(0));
            break;
        }
    }
    sleep(STALL).await;
    pass_the_send_limit().await;
    rig.ends_with(EndReason::HelperStalled, SpendReason::SessionEnded)
        .await;
    let reply = until_gone(&mut channel).await;
    assert_eq!(
        reply.exit, None,
        "the status cannot have overtaken the output"
    );
}

#[tokio::test]
async fn a_running_command_the_helper_does_not_take_ends_the_session() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let (mut channel, pid) = stall(&client, &header(1, 600)).await;
    pass_the_send_limit().await;
    rig.ends_with(EndReason::HelperStalled, SpendReason::SessionEnded)
        .await;
    assert_gone(pid).await;
    until_gone(&mut channel).await;
}

/// The helper's end of a stream that, once told to, takes what the host writes
/// at 8 KiB a second.
struct Slow {
    inner: DuplexStream,
    slow: Arc<AtomicBool>,
    wait: Pin<Box<tokio::time::Sleep>>,
}

impl AsyncRead for Slow {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if !self.slow.load(Ordering::SeqCst) {
            return Pin::new(&mut self.inner).poll_read(cx, buf);
        }
        if self.wait.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        let mut piece = [0; 1024];
        let room = buf.remaining().min(piece.len());
        let mut piece = ReadBuf::new(&mut piece[..room]);
        let read = Pin::new(&mut self.inner).poll_read(cx, &mut piece);
        if let Poll::Ready(Ok(())) = read {
            buf.put_slice(piece.filled());
            let next = tokio::time::Instant::now() + Duration::from_millis(125);
            self.wait.as_mut().reset(next);
        }
        read
    }
}

impl AsyncWrite for Slow {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// The limit is on a helper that takes nothing, not on how long it all takes.
#[tokio::test]
async fn a_slow_link_gets_all_of_a_command() {
    const LENGTH: usize = 1_000_000;
    let mut rig = Rig::new().await;
    let slow = Arc::new(AtomicBool::new(false));
    let stream = Slow {
        inner: rig.dial().await,
        slow: slow.clone(),
        wait: Box::pin(sleep(Duration::ZERO)),
    };
    // A small window, so that the host never has more than that on the way.
    // With more, russh writes its whole queue in one go and reads the answers
    // to its keepalives only by chance, whatever the host core does.
    let mut client = handshake_with_window(stream, rig.invite.host_key, 64 * 1024)
        .await
        .unwrap();
    assert!(sign_in(&mut client, rig.secret()).await);
    rig.approve().await;
    let text = native(
        "head -c 1000000 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 1000000; $o.Write($b,0,$b.Length); $o.Flush()",
    );
    slow.store(true, Ordering::SeqCst);
    let mut channel = start(&client, &header(1, 600), text.as_bytes()).await;
    let mut reply = Reply::default();
    while reply.stdout.is_empty() {
        reply.take(channel.wait().await.expect("the channel stays open"));
    }
    // From here the clock is virtual and driven from here: in steps, so that it
    // cannot run far ahead of the command's process. Left to move
    // by itself it stands still on Windows, where a pipe is read on a blocking
    // thread for as long as the command runs.
    tokio::time::pause();
    let clock = tokio::spawn(async {
        loop {
            tokio::time::advance(Duration::from_millis(130)).await;
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    let began = tokio::time::Instant::now();
    let all = timeout(10 * HELPER_SEND_TIMEOUT, async {
        while !reply.closed {
            reply.take(channel.wait().await.expect("the channel stays open"));
        }
    })
    .await;
    assert!(
        all.is_ok(),
        "no close: {} bytes, status {:?}",
        reply.stdout.len(),
        reply.exit
    );
    let took = began.elapsed();
    clock.abort();
    let _ = clock.await;
    tokio::time::resume();
    assert!(took > 2 * HELPER_SEND_TIMEOUT, "{took:?}");
    assert_eq!(reply.stdout.len(), LENGTH);
    assert_eq!(reply.exit, Some(0));
    assert!(reply.eof);
}

/// Command output never takes the last places of the event channel, and a front
/// end that reads nothing holds nothing up: what does not fit is left out, and
/// once an event that says what happens no longer fits, the session ends.
#[tokio::test]
async fn output_leaves_the_last_places_to_what_happens() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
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
    let mut channel = start(&client, &header(1, 600), text.as_bytes()).await;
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
    let written = reply.stdout.len();
    let mut ran = 1;
    for seq in 2..100 {
        let Ok(mut channel) = client.channel_open_session().await else {
            break;
        };
        let _ = channel.exec(true, header(seq, 60)).await;
        let _ = channel.data(&b"exit 0"[..]).await;
        let _ = channel.eof().await;
        if collect(&mut channel).await.exit != Some(0) {
            break;
        }
        ran = seq;
    }
    let events = drain(&mut rig).await;
    assert_eq!(ended_as(&events), Some(EndReason::HostClosed));
    let shown: Vec<usize> = events
        .iter()
        .filter_map(|event| match event {
            HostEvent::CommandOutput { bytes, .. } => Some(bytes.len()),
            _ => None,
        })
        .collect();
    // All but the start of the command.
    assert_eq!(shown.len(), places - 1);
    let skipped = events.iter().find_map(|event| match event {
        HostEvent::CommandFinished {
            seq: 1,
            output_skipped,
            ..
        } => Some(*output_skipped),
        _ => None,
    });
    let left_out = written - shown.iter().sum::<usize>();
    assert!(left_out > 0);
    assert_eq!(skipped, Some(left_out as u64));
    let announced = events
        .iter()
        .filter(|event| matches!(event, HostEvent::CommandStarted { .. }))
        .count() as u64;
    // The reserved places take the events of the commands after it.
    assert!(ran > 10, "{ran}");
    assert!(announced >= ran, "{announced} announced, {ran} ran");
}

#[tokio::test]
async fn too_many_refused_commands_end_the_session() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    // Refused at the header, at the text, and while the text arrives.
    let too_long = vec![b'#'; MAX_COMMAND_LEN + 1];
    for n in 0..MAX_REFUSED_COMMANDS as u64 {
        let seq = header(n + 1, 60);
        let (head, text): (&str, &[u8]) = match n % 3 {
            0 => ("not a header", b""),
            1 => (&seq, b"\xff"),
            _ => (&seq, &too_long),
        };
        assert_eq!(run(&client, head, text).await.exit, Some(125), "{n}");
    }
    // Still there.
    let last = header(1000, 60);
    assert_eq!(run(&client, &last, b"exit 0").await.exit, Some(0));
    assert!(matches!(
        rig.event().await,
        HostEvent::CommandStarted { .. }
    ));
    assert!(matches!(
        rig.event().await,
        HostEvent::CommandFinished { .. }
    ));
    let one_more = client.channel_open_session().await.unwrap();
    one_more.exec(true, &b"not a header"[..]).await.unwrap();
    rig.ends_with(EndReason::TooManyRefusals, SpendReason::SessionEnded)
        .await;
    assert!(matches!(
        rig.records().last(),
        Some(Record::SessionClosed { .. })
    ));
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

/// The invite's own clock, which decides whether a helper is let in, starts
/// when it is shown, however long the relay took until then.
#[tokio::test(start_paused = true)]
async fn an_invite_shown_late_still_lets_its_helper_in() {
    let mut rig = Rig::with_a_place_after(INVITE_TTL * 2).await;
    // The handshake waits for work that the paused clock does not see.
    tokio::time::resume();
    rig.session().await;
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
    for request in 0..5 {
        match request {
            0 => channel.exec(true, header(2, 60)).await,
            1 => channel.request_shell(true).await,
            2 => channel.set_env(true, "PATH", "/tmp").await,
            3 => channel.request_subsystem(true, "sftp").await,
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
    assert_eq!(answers, [true, false, false, false, false, false]);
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

/// A command runs as the host user and can remove the log. The next record
/// finds that out, and the session ends rather than go on unrecorded. On
/// Windows an open log cannot be removed.
#[cfg(unix)]
#[tokio::test]
async fn a_log_removed_mid_session_ends_the_session_and_its_commands() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let (_running, pid) = stall(&client, &header(1, 600)).await;
    std::fs::remove_file(rig.log_path()).unwrap();
    let _next = start(&client, &header(2, 60), b"exit 0").await;
    let events = rig
        .ends_with(EndReason::AuditFailed, SpendReason::SessionEnded)
        .await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, HostEvent::CommandStarted { seq: 2, .. })),
        "a command ran without its record: {events:?}"
    );
    assert_gone(pid).await;
}

/// Emptied in place, the file is still the same one under its name.
#[cfg(unix)]
#[tokio::test]
async fn a_log_emptied_mid_session_ends_the_session_and_its_commands() {
    let mut rig = Rig::new().await;
    let client = rig.session().await;
    let (_running, pid) = stall(&client, &header(1, 600)).await;
    std::fs::write(rig.log_path(), "").unwrap();
    let _next = start(&client, &header(2, 60), b"exit 0").await;
    let events = rig
        .ends_with(EndReason::AuditFailed, SpendReason::SessionEnded)
        .await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, HostEvent::CommandStarted { seq: 2, .. })),
        "a command ran without its record: {events:?}"
    );
    assert_gone(pid).await;
}

/// With nothing more to record, the end of the session still finds it out, and
/// says so instead of claiming an end in order.
#[cfg(unix)]
#[tokio::test]
async fn a_log_removed_while_idle_is_reported_when_the_session_ends() {
    let mut rig = Rig::new().await;
    let _client = rig.session().await;
    std::fs::remove_file(rig.log_path()).unwrap();
    rig.handle.disconnect().await;
    rig.ends_with(EndReason::AuditFailed, SpendReason::SessionEnded)
        .await;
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
    assert!(matches!(
        next(&mut events).await,
        HostEvent::RelayConnecting { .. }
    ));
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
