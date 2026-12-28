//! The helper's client against the real host core over in-memory streams, with
//! the real shells of the system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use reach_audit::{Exit, Record, Side};
use reach_client::{
    ActiveSession, Chunk, ConnectError, DeviceKey, DeviceKeyError, ExecError, PendingSession,
    default_label, open,
};
use reach_host::{
    Connector, ConnectorError, Decision, EndReason, Host, HostConfig, HostEvent, HostEvents,
    HostHandle,
};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    COMMAND_END_GRACE, COMMAND_SILENCE_LIMIT, CONNECT_TIMEOUT, MAX_COMMAND_LEN,
    MAX_CONCURRENT_COMMANDS,
};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet, Preferred, kex};
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::{Instant, timeout};

const PATIENCE: Duration = Duration::from_secs(60);
const LABEL: &str = "anna@laptop";

/// The text for the native shell of this system.
fn native<'a>(unix: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { unix }
}

fn hello() -> &'static str {
    native(
        "printf out; printf err >&2; exit 3",
        "[Console]::Out.Write('out'); [Console]::Error.Write('err'); exit 3",
    )
}

/// Says that it runs and then stays for a minute.
fn sleeper() -> &'static str {
    native(
        "echo up; exec sleep 60",
        "[Console]::Out.WriteLine('up'); Start-Sleep 60",
    )
}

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
    invite: Invite,
    dir: TempDir,
}

impl Rig {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            audit_dir: dir.path().join("host"),
            command_files: Some(dir.path().join("command_files")),
        };
        let (connector, streams) = mpsc::channel(4);
        let (handle, mut events) = Host::start_with(config, Streams(streams)).await.unwrap();
        let invite = match next(&mut events).await {
            HostEvent::InviteReady { invite, .. } => Invite::decode(&invite).unwrap(),
            other => panic!("expected the invite, got {other:?}"),
        };
        Self {
            handle,
            events,
            connector,
            invite,
            dir,
        }
    }

    async fn dial(&self) -> DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connector.send(far).await.unwrap();
        near
    }

    fn key(&self) -> DeviceKey {
        DeviceKey::load_or_create(&self.dir.path().join("device_key")).unwrap()
    }

    async fn pending(&self) -> PendingSession {
        let stream = self.dial().await;
        timeout(PATIENCE, open(stream, &self.invite, &self.key(), LABEL))
            .await
            .unwrap()
            .expect("a pending session")
    }

    fn helper_dir(&self) -> PathBuf {
        self.dir.path().join("helper")
    }

    /// An approved session.
    async fn active(&mut self) -> ActiveSession {
        let stream = self.dial().await;
        self.active_over(stream).await
    }

    async fn active_over(&mut self, stream: DuplexStream) -> ActiveSession {
        let pending = timeout(PATIENCE, open(stream, &self.invite, &self.key(), LABEL))
            .await
            .unwrap()
            .expect("a pending session");
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::ApprovalRequested { .. }
        ));
        self.handle.decide(Decision::Pick(pending.code())).await;
        let session = timeout(PATIENCE, pending.approved(&self.helper_dir()))
            .await
            .unwrap()
            .expect("approval");
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::SessionActive
        ));
        session
    }

    /// Reads events up to the end of the session.
    async fn end(&mut self) -> (Vec<HostEvent>, EndReason) {
        let mut before = Vec::new();
        loop {
            match next(&mut self.events).await {
                HostEvent::SessionEnded { reason } => return (before, reason),
                event => before.push(event),
            }
        }
    }
}

async fn next(events: &mut HostEvents) -> HostEvent {
    timeout(PATIENCE, events.recv())
        .await
        .expect("an event in time")
        .expect("an event")
}

/// Runs one command and gathers its output.
async fn exec(
    session: &ActiveSession,
    text: &str,
    limit: Duration,
) -> (Result<Exit, ExecError>, Vec<u8>, Vec<u8>) {
    let (out, mut chunks) = mpsc::channel(1);
    let gather = async {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        while let Some(chunk) = chunks.recv().await {
            match chunk {
                Chunk::Stdout(bytes) => stdout.extend_from_slice(&bytes),
                Chunk::Stderr(bytes) => stderr.extend_from_slice(&bytes),
            }
        }
        (stdout, stderr)
    };
    let (ended, (stdout, stderr)) = timeout(PATIENCE, async {
        tokio::join!(session.exec(None, text, limit, out), gather)
    })
    .await
    .expect("the command ends");
    (ended, stdout, stderr)
}

const LIMIT: Duration = Duration::from_secs(60);

/// The records of the one log in `dir`, after checking its chain.
fn records(dir: &Path, suffix: &str) -> Vec<Record> {
    let files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(files[0].to_str().unwrap().ends_with(suffix), "{files:?}");
    reach_audit::verify(&files[0]).expect("the audit log verifies");
    std::fs::read_to_string(&files[0])
        .unwrap()
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();
            serde_json::from_value(line["record"].clone()).unwrap()
        })
        .collect()
}

/// What both sides record of each command, by number.
fn commands(records: &[Record]) -> Vec<(u64, String, String)> {
    let mut all: Vec<(u64, String, String)> = records
        .iter()
        .filter_map(|record| match record {
            Record::CommandStarted {
                seq, text_sha256, ..
            } => Some((*seq, "text".to_owned(), text_sha256.clone())),
            Record::CommandFinished {
                seq,
                stdout_sha256,
                stderr_sha256,
                ..
            } => Some((
                *seq,
                "output".to_owned(),
                format!("{stdout_sha256} {stderr_sha256}"),
            )),
            _ => None,
        })
        .collect();
    all.sort();
    all
}

#[tokio::test]
async fn opens_and_reports_a_code_the_host_received() {
    let mut rig = Rig::new().await;
    let pending = rig.pending().await;
    match next(&mut rig.events).await {
        HostEvent::ApprovalRequested {
            label,
            device,
            candidates,
            ..
        } => {
            assert_eq!(label, LABEL);
            assert_eq!(device, rig.key().fingerprint());
            assert!(candidates.contains(&pending.code()));
        }
        other => panic!("expected an approval request, got {other:?}"),
    }
}

/// A raw SSH server that counts every authentication attempt.
struct Counting(Arc<AtomicUsize>);

impl Handler for Counting {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::reject())
    }

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        _key: russh::server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::reject())
    }

    async fn auth_password(&mut self, _user: &str, _password: &str) -> Result<Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Auth::reject())
    }
}

fn host_key() -> (PrivateKey, HostKeyFingerprint) {
    let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
    let digest = PublicKey::from(&key)
        .fingerprint(HashAlg::Sha256)
        .sha256()
        .unwrap();
    (key, HostKeyFingerprint(digest))
}

/// Connects to a raw server with `config`; returns what `open` said and how
/// many authentication attempts the server saw.
async fn open_raw(
    config: Arc<russh::server::Config>,
    pinned: HostKeyFingerprint,
) -> (ConnectError, usize) {
    let dir = tempfile::tempdir().unwrap();
    let key = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
    let invite = Invite {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: pinned,
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let (near, far) = tokio::io::duplex(64 * 1024);
    let attempts = Arc::new(AtomicUsize::new(0));
    let handler = Counting(attempts.clone());
    let server = tokio::spawn(async move {
        if let Ok(session) = russh::server::run_stream(config, far, handler).await {
            let _ = session.await;
        }
    });
    let failed = timeout(PATIENCE, open(near, &invite, &key, LABEL))
        .await
        .unwrap()
        .err()
        .expect("no session");
    timeout(PATIENCE, server).await.unwrap().unwrap();
    (failed, attempts.load(Ordering::SeqCst))
}

#[tokio::test]
async fn invariant_3_wrong_host_key_is_refused_before_auth() {
    let (key, fingerprint) = host_key();
    let config = reach_host::server_config(key);
    let mut other = fingerprint;
    other.0[31] ^= 1;
    let (failed, attempts) = open_raw(config.clone(), other).await;
    assert!(
        matches!(failed, ConnectError::HostKeyMismatch),
        "{failed:?}"
    );
    assert_eq!(attempts, 0);
    // The same server does see the attempt of a helper that trusts it.
    let (failed, attempts) = open_raw(config, fingerprint).await;
    assert!(
        matches!(failed, ConnectError::AuthenticationFailed),
        "{failed:?}"
    );
    assert_eq!(attempts, 1);
}

#[tokio::test]
async fn invariant_2_server_without_mlkem_is_refused() {
    let (key, fingerprint) = host_key();
    let mut config = russh::server::Config::default();
    config.keys = vec![key];
    config.preferred = Preferred {
        kex: Cow::Borrowed(&[
            kex::CURVE25519,
            kex::EXTENSION_SUPPORT_AS_SERVER,
            kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
        ]),
        ..Preferred::DEFAULT
    };
    let (failed, attempts) = open_raw(Arc::new(config), fingerprint).await;
    assert!(
        matches!(failed, ConnectError::KeyExchangeRefused),
        "{failed:?}"
    );
    assert_eq!(attempts, 0);
}

/// What a [`Scripted`] server does with a command.
#[derive(Clone, Copy, PartialEq)]
enum Script {
    /// Each command ends in its own way, chosen by its number.
    ByNumber,
    /// The channel open of the first command is never answered.
    HoldOpen,
    /// The command is taken and nothing more is said.
    Silent,
    /// Says something every 30 seconds for five minutes, then exit status 0.
    Talking,
    /// This exit status after this much silence.
    Late(Duration, u32),
    /// Hundreds of messages that each take a place of their own in the
    /// client's queue, and then goodbye.
    Flood,
    /// A whole result and, in the same breath, goodbye.
    Complete,
    /// An exit status, and the connection goes before the channel is ended.
    StatusOnly,
}

/// A server that lets the helper in and treats its commands by the script.
struct Scripted {
    script: Script,
    /// Channel opens so far; the first is the approval's.
    opens: usize,
    held: Vec<ChannelOpenHandle>,
}

impl Handler for Scripted {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::Reject {
            proceed_with_methods: Some(MethodSet::from([MethodKind::Password].as_slice())),
            partial_success: true,
        })
    }

    async fn auth_password(&mut self, _user: &str, _password: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.opens += 1;
        if self.script == Script::HoldOpen && self.opens > 1 {
            self.held.push(reply);
        } else {
            reply.accept().await;
        }
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.script {
            Script::ByNumber | Script::HoldOpen => {}
            Script::Silent => return session.channel_success(channel),
            Script::Talking | Script::Late(..) => {
                session.channel_success(channel)?;
                let handle = session.handle();
                let script = self.script;
                tokio::spawn(async move {
                    let status = if let Script::Late(after, status) = script {
                        tokio::time::sleep(after).await;
                        status
                    } else {
                        for _ in 0..10 {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            let _ = handle.data(channel, "partial").await;
                        }
                        0
                    };
                    let _ = handle.exit_status_request(channel, status).await;
                    let _ = handle.eof(channel).await;
                    let _ = handle.close(channel).await;
                });
                return Ok(());
            }
            Script::Complete => {
                session.channel_success(channel)?;
                session.data(channel, "done")?;
                session.exit_status_request(channel, 0)?;
                session.eof(channel)?;
                session.close(channel)?;
                return session.disconnect(Disconnect::ByApplication, "", "");
            }
            Script::Flood => {
                session.channel_success(channel)?;
                for _ in 0..200 {
                    session.data(channel, "x")?;
                    session.exit_status_request(channel, 0)?;
                }
                return session.disconnect(Disconnect::ByApplication, "", "");
            }
            Script::StatusOnly => {
                session.channel_success(channel)?;
                session.exit_status_request(channel, 0)?;
                return session.disconnect(Disconnect::ByApplication, "", "");
            }
        }
        let header: Value = serde_json::from_slice(data).unwrap();
        let seq = header["seq"].as_u64().unwrap();
        if seq == 2 {
            session.channel_failure(channel)?;
        } else {
            session.channel_success(channel)?;
        }
        session.data(channel, "partial")?;
        match seq {
            // No exit status at all.
            1 => {}
            // The whole connection goes instead.
            6 => return session.disconnect(Disconnect::ByApplication, "", ""),
            2 => session.exit_status_request(channel, 0)?,
            3 => session.exit_status_request(channel, 124)?,
            4 => session.exit_status_request(channel, 125)?,
            _ => session.exit_status_request(channel, u32::MAX)?,
        }
        session.eof(channel)?;
        session.close(channel)
    }
}

/// An approved session with a [`Scripted`] server.
async fn scripted(script: Script) -> (ActiveSession, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let key = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
    let (host, fingerprint) = host_key();
    let invite = Invite {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: fingerprint,
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let (near, far) = tokio::io::duplex(64 * 1024);
    let config = reach_host::server_config(host);
    let server = Scripted {
        script,
        opens: 0,
        held: Vec::new(),
    };
    tokio::spawn(async move {
        if let Ok(session) = russh::server::run_stream(config, far, server).await {
            let _ = session.await;
        }
    });
    let pending = open(near, &invite, &key, LABEL).await.unwrap();
    let session = pending.approved(&dir.path().join("helper")).await.unwrap();
    (session, dir)
}

/// Far beyond every limit of the client, in paused time.
const FOREVER: Duration = Duration::from_secs(3600);

/// Runs one command in paused time and says how long it took.
async fn timed(session: &ActiveSession, limit: Duration) -> (Result<Exit, ExecError>, Duration) {
    let (out, mut chunks) = mpsc::channel(1);
    let began = Instant::now();
    let (ended, ()) = timeout(FOREVER, async {
        tokio::join!(session.exec(None, "anything", limit, out), async {
            while chunks.recv().await.is_some() {}
        })
    })
    .await
    .expect("the command is given an end");
    (ended, began.elapsed())
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_channel_open_is_given_up() {
    let (session, _dir) = scripted(Script::HoldOpen).await;
    let (ended, took) = timed(&session, Duration::from_secs(1)).await;
    // Not sent, so not "lost".
    assert_eq!(ended, Err(ExecError::Refused));
    assert!(
        took >= CONNECT_TIMEOUT && took < CONNECT_TIMEOUT * 2,
        "{took:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_command_the_host_never_ends_is_given_up() {
    let (session, dir) = scripted(Script::Silent).await;
    let limit = Duration::from_secs(200);
    let (ended, took) = timed(&session, limit).await;
    assert_eq!(ended, Err(ExecError::Lost));
    // Silence counts from the end of the command's own time and the grace.
    let patient = limit + COMMAND_END_GRACE + COMMAND_SILENCE_LIMIT;
    assert!(took >= patient, "{took:?}");
    assert!(took < patient + Duration::from_secs(10), "{took:?}");
    let written = records(&dir.path().join("helper"), "-helper.jsonl");
    assert!(matches!(
        written.last(),
        Some(Record::CommandFinished {
            exit: Exit::Killed,
            ..
        })
    ));
}

#[tokio::test(start_paused = true)]
async fn a_command_that_keeps_talking_is_not_given_up() {
    let (session, _dir) = scripted(Script::Talking).await;
    let (ended, _) = timed(&session, Duration::from_secs(1)).await;
    assert_eq!(ended, Ok(Exit::Code(0)));
}

#[tokio::test(start_paused = true)]
async fn silence_within_the_commands_own_time_is_not_given_up() {
    let (session, _dir) = scripted(Script::Late(Duration::from_secs(600), 0)).await;
    let (ended, _) = timed(&session, Duration::from_secs(900)).await;
    assert_eq!(ended, Ok(Exit::Code(0)));
}

#[tokio::test(start_paused = true)]
async fn a_late_timed_out_status_is_still_reported() {
    let limit = Duration::from_secs(100);
    let late = limit + Duration::from_secs(45);
    let (session, _dir) = scripted(Script::Late(late, 124)).await;
    let (ended, _) = timed(&session, limit).await;
    assert_eq!(ended, Ok(Exit::TimedOut));
}

#[tokio::test(start_paused = true)]
async fn disconnect_ends_a_command_even_while_the_connection_is_stuck() {
    let (session, dir) = scripted(Script::Flood).await;
    // Held, and never read.
    let (out, _chunks) = mpsc::channel(1);
    let running = session.exec(None, "anything", LIMIT, out);
    tokio::pin!(running);
    // The host has said goodbye, but the connection is stuck behind the output
    // nobody takes, so neither side of the helper has heard it.
    let long = Duration::from_secs(600);
    assert!(timeout(long, &mut running).await.is_err());
    assert!(timeout(long, session.closed()).await.is_err());

    let (ended, ()) = timeout(FOREVER, async {
        tokio::join!(running, session.disconnect())
    })
    .await
    .expect("disconnect ends the command");
    assert_eq!(ended, Err(ExecError::Lost));
    timeout(FOREVER, session.closed()).await.unwrap();
    let written = records(&dir.path().join("helper"), "-helper.jsonl");
    assert!(matches!(
        written.as_slice(),
        [
            ..,
            Record::CommandFinished { .. },
            Record::SessionClosed { .. }
        ]
    ));
}

#[tokio::test]
async fn an_exit_status_without_an_end_of_the_channel_is_lost() {
    let (session, _dir) = scripted(Script::StatusOnly).await;
    let (ended, _, _) = exec(&session, "anything", LIMIT).await;
    assert_eq!(ended, Err(ExecError::Lost));
}

#[tokio::test]
async fn only_what_the_host_said_is_a_result() {
    let (session, dir) = scripted(Script::ByNumber).await;
    let logs = dir.path().join("helper");

    let expected = [
        Err(ExecError::Lost),
        Err(ExecError::Refused),
        Ok(Exit::TimedOut),
        Ok(Exit::Killed),
        Ok(Exit::Code(-1)),
        Err(ExecError::Lost),
    ];
    for wanted in expected {
        let (ended, stdout, _) = exec(&session, "anything", LIMIT).await;
        assert_eq!(ended, wanted);
        assert_eq!(stdout, b"partial");
    }
    timeout(PATIENCE, session.closed()).await.unwrap();
    session.disconnect().await;
    let exits: Vec<Exit> = records(&logs, "-helper.jsonl")
        .into_iter()
        .filter_map(|record| match record {
            Record::CommandFinished { exit, .. } => Some(exit),
            _ => None,
        })
        .collect();
    assert_eq!(
        exits,
        [
            Exit::Killed,
            Exit::Code(125),
            Exit::TimedOut,
            Exit::Killed,
            Exit::Code(-1),
            Exit::Killed
        ]
    );
}

#[tokio::test]
async fn a_dropped_session_ends_on_the_host() {
    let mut rig = Rig::new().await;
    drop(rig.active().await);
    let (_, reason) = rig.end().await;
    assert!(
        matches!(
            reason,
            EndReason::HelperDisconnected | EndReason::ConnectionLost
        ),
        "{reason:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_silent_peer_is_given_up() {
    let dir = tempfile::tempdir().unwrap();
    let key = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
    let invite = Invite {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: HostKeyFingerprint([0; 32]),
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let (near, _far) = tokio::io::duplex(64 * 1024);
    let failed = open(near, &invite, &key, LABEL).await.err().unwrap();
    assert!(matches!(failed, ConnectError::Lost), "{failed:?}");
}

#[tokio::test]
async fn wrong_secret_is_authentication_failed() {
    let rig = Rig::new().await;
    let mut wrong = *rig.invite.secret.expose();
    wrong[0] ^= 1;
    let invite = Invite {
        relay: rig.invite.relay.clone(),
        access_token: None,
        session_id: rig.invite.session_id,
        host_key: rig.invite.host_key,
        secret: OneTimeSecret::from_bytes(wrong),
    };
    let stream = rig.dial().await;
    let failed = timeout(PATIENCE, open(stream, &invite, &rig.key(), LABEL))
        .await
        .unwrap()
        .err()
        .expect("no session");
    assert!(
        matches!(failed, ConnectError::AuthenticationFailed),
        "{failed:?}"
    );
}

#[tokio::test]
async fn approved_resolves_after_pick_and_refused_after_deny() {
    let mut picked = Rig::new().await;
    picked.active().await.disconnect().await;
    let (_, reason) = picked.end().await;
    // The host may still be answering the approval channel when the helper
    // leaves, and a failed write then tells it "connection lost" before it has
    // read the goodbye.
    assert!(
        matches!(
            reason,
            EndReason::HelperDisconnected | EndReason::ConnectionLost
        ),
        "{reason:?}"
    );
    let written = records(&picked.helper_dir(), "-helper.jsonl");
    assert!(matches!(
        written.first(),
        Some(Record::SessionOpened {
            side: Side::Helper,
            ..
        })
    ));
    assert_eq!(
        written.last(),
        Some(&Record::SessionClosed {
            reason: "helper disconnected".to_owned()
        })
    );

    let mut denied = Rig::new().await;
    let pending = denied.pending().await;
    next(&mut denied.events).await;
    denied.handle.decide(Decision::Deny).await;
    let failed = timeout(PATIENCE, pending.approved(&denied.helper_dir()))
        .await
        .unwrap()
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::Refused), "{failed:?}");
}

/// The host does not tell the helper, so the helper's log says that it does not
/// know.
#[tokio::test]
async fn the_helper_does_not_claim_to_know_elevation() {
    let mut rig = Rig::new().await;
    rig.active().await.disconnect().await;
    let written = records(&rig.helper_dir(), "-helper.jsonl");
    let opened = serde_json::to_string(written.first().unwrap()).unwrap();
    assert!(opened.contains(r#""elevated":null"#), "{opened}");
}

#[tokio::test]
async fn approved_is_lost_when_the_host_vanishes_without_a_word() {
    let rig = Rig::new().await;
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (mut relayed, host_end) = tokio::io::duplex(64 * 1024);
    let mut far = far;
    rig.connector.send(host_end).await.unwrap();
    let cable = tokio::spawn(async move {
        let _ = tokio::io::copy_bidirectional(&mut far, &mut relayed).await;
    });
    let pending = open(near, &rig.invite, &rig.key(), LABEL).await.unwrap();
    cable.abort();
    let failed = timeout(PATIENCE, pending.approved(&rig.helper_dir()))
        .await
        .unwrap()
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::Lost), "{failed:?}");
}

#[tokio::test]
async fn exec_streams_and_returns_exit() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (ended, stdout, stderr) = exec(&session, hello(), LIMIT).await;
    assert_eq!(ended.unwrap(), Exit::Code(3));
    assert_eq!(stdout, b"out");
    assert_eq!(stderr, b"err");

    // Far more than the window of one channel.
    let much = native(
        "head -c 3000000 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $o.Write((New-Object byte[] 3000000),0,3000000)",
    );
    let (ended, stdout, _) = exec(&session, much, LIMIT).await;
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert_eq!(stdout.len(), 3_000_000);
    session.disconnect().await;
}

/// The helper's log can be removed like the host's. `exec` then says so at
/// once, and nothing is sent.
#[cfg(unix)]
#[tokio::test]
async fn a_command_after_the_log_was_removed_reports_the_log_and_is_not_sent() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    for entry in std::fs::read_dir(rig.helper_dir()).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    for _ in 0..2 {
        let (ended, stdout, _) = exec(&session, hello(), LIMIT).await;
        assert_eq!(ended.unwrap_err(), ExecError::AuditLog);
        assert!(stdout.is_empty());
    }
    session.disconnect().await;
    let (events, _) = rig.end().await;
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, HostEvent::CommandStarted { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_command_over_its_timeout_is_timed_out() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (ended, _, _) = exec(&session, sleeper(), Duration::from_secs(1)).await;
    assert_eq!(ended.unwrap(), Exit::TimedOut);
}

#[tokio::test]
async fn a_command_the_host_could_not_take_is_refused() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let long = "a".repeat(MAX_COMMAND_LEN + 1);
    for (text, limit) in [
        (long.as_str(), LIMIT),
        (hello(), Duration::ZERO),
        (hello(), Duration::from_secs(24 * 60 * 60 + 1)),
    ] {
        let (ended, _, _) = exec(&session, text, limit).await;
        assert!(matches!(ended, Err(ExecError::Refused)), "{ended:?}");
    }
    // None of them took a number.
    exec(&session, hello(), LIMIT).await.0.unwrap();
    let written = records(&rig.helper_dir(), "-helper.jsonl");
    assert_eq!(commands(&written).len(), 2);
    assert_eq!(commands(&written)[0].0, 1);
}

#[tokio::test]
async fn one_command_more_than_the_host_runs_at_once_is_refused() {
    let mut rig = Rig::new().await;
    let session = Arc::new(rig.active().await);
    let mut running = Vec::new();
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        let session = session.clone();
        let (out, mut chunks) = mpsc::channel(4);
        let task = tokio::spawn(async move { session.exec(None, sleeper(), LIMIT, out).await });
        timeout(PATIENCE, chunks.recv()).await.unwrap().unwrap();
        running.push((task, chunks));
    }
    let (ended, _, _) = exec(&session, hello(), LIMIT).await;
    assert!(matches!(ended, Err(ExecError::Refused)), "{ended:?}");
    rig.handle.disconnect().await;
    for (task, mut chunks) in running {
        while chunks.recv().await.is_some() {}
        let ended = timeout(PATIENCE, task).await.unwrap().unwrap();
        assert!(matches!(ended, Err(ExecError::Lost)), "{ended:?}");
    }
}

#[tokio::test]
async fn exec_after_host_disconnect_is_lost() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    rig.handle.disconnect().await;
    timeout(PATIENCE, session.closed()).await.unwrap();
    let (ended, _, _) = exec(&session, hello(), LIMIT).await;
    assert!(matches!(ended, Err(ExecError::Lost)), "{ended:?}");
    session.disconnect().await;
    let written = records(&rig.helper_dir(), "-helper.jsonl");
    assert!(commands(&written).is_empty());
    assert_eq!(
        written.last(),
        Some(&Record::SessionClosed {
            reason: "host disconnected".to_owned()
        })
    );
}

#[tokio::test]
async fn a_command_cut_off_by_the_host_is_lost() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (out, mut chunks) = mpsc::channel(4);
    let cut = async {
        timeout(PATIENCE, chunks.recv()).await.unwrap().unwrap();
        rig.handle.disconnect().await;
        while chunks.recv().await.is_some() {}
    };
    let (ended, ()) = timeout(PATIENCE, async {
        tokio::join!(session.exec(None, sleeper(), LIMIT, out), cut)
    })
    .await
    .unwrap();
    // The host says 125 if its notice got through, which is "killed".
    assert!(
        matches!(ended, Ok(Exit::Killed) | Err(ExecError::Lost)),
        "{ended:?}"
    );
}

/// A command that writes without end.
fn flood() -> &'static str {
    native(
        "exec cat /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; while ($true) { $o.Write($b,0,$b.Length) }",
    )
}

#[tokio::test]
async fn a_session_that_ends_does_not_wait_for_a_reader() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    // Held, and never read.
    let (out, chunks) = mpsc::channel(1);
    let cut = async {
        while chunks.is_empty() {
            tokio::task::yield_now().await;
        }
        rig.handle.disconnect().await;
    };
    let (ended, ()) = timeout(PATIENCE, async {
        tokio::join!(session.exec(None, flood(), LIMIT, out), cut)
    })
    .await
    .expect("the command ends with the session");
    assert_eq!(ended, Err(ExecError::Lost));
    let written = records(&rig.helper_dir(), "-helper.jsonl");
    assert!(matches!(
        written.last(),
        Some(Record::CommandFinished { .. })
    ));
}

#[tokio::test]
async fn disconnect_ends_running_commands_with_their_records() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (out, mut chunks) = mpsc::channel(4);
    let (other, mut others) = mpsc::channel(4);
    let cut = async {
        for running in [&mut chunks, &mut others] {
            timeout(PATIENCE, running.recv()).await.unwrap().unwrap();
        }
        session.disconnect().await;
    };
    let (first, second, ()) = timeout(PATIENCE, async {
        tokio::join!(
            session.exec(None, sleeper(), LIMIT, out),
            session.exec(None, sleeper(), LIMIT, other),
            cut
        )
    })
    .await
    .expect("the commands end with the session");
    assert_eq!(first, Err(ExecError::Lost));
    assert_eq!(second, Err(ExecError::Lost));
    let (after, _, _) = exec(&session, hello(), LIMIT).await;
    assert_eq!(after, Err(ExecError::Lost));
    // A second time does nothing.
    session.disconnect().await;

    let written = records(&rig.helper_dir(), "-helper.jsonl");
    let count = |wanted: fn(&Record) -> bool| written.iter().filter(|r| wanted(r)).count();
    let started = count(|r| matches!(r, Record::CommandStarted { .. }));
    assert_eq!(
        count(|r| matches!(r, Record::CommandFinished { .. })),
        started
    );
    assert_eq!(started, 2);
    assert_eq!(count(|r| matches!(r, Record::SessionClosed { .. })), 1);
    assert_eq!(
        written.last(),
        Some(&Record::SessionClosed {
            reason: "helper disconnected".to_owned()
        })
    );
    let (_, reason) = rig.end().await;
    assert!(
        matches!(
            reason,
            EndReason::HelperDisconnected | EndReason::ConnectionLost
        ),
        "{reason:?}"
    );
}

#[tokio::test]
async fn the_log_is_not_closed_before_a_running_command_is_recorded() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (out, mut chunks) = mpsc::channel(4);
    let running = session.exec(None, sleeper(), LIMIT, out);
    tokio::pin!(running);
    tokio::select! {
        ended = &mut running => panic!("ended: {ended:?}"),
        chunk = chunks.recv() => assert!(chunk.is_some()),
    }
    // From here on the command is not polled, so it cannot write its record.
    let closing = session.disconnect();
    tokio::pin!(closing);
    tokio::select! {
        () = &mut closing => panic!("closed without the command"),
        _ = rig.end() => {}
    }
    tokio::time::pause();
    assert!(
        timeout(Duration::from_secs(1), &mut closing).await.is_err(),
        "closed without the command"
    );
    let (ended, ()) = tokio::join!(running, closing);
    assert_eq!(ended, Err(ExecError::Lost));
    let written = records(&rig.helper_dir(), "-helper.jsonl");
    assert!(matches!(
        written.as_slice(),
        [
            ..,
            Record::CommandFinished { .. },
            Record::SessionClosed { .. }
        ]
    ));
}

#[tokio::test]
async fn a_result_that_arrived_before_the_disconnect_is_kept() {
    let (session, dir) = scripted(Script::Complete).await;
    let (out, mut chunks) = mpsc::channel(4);
    // One task, which looks after the end of the session before the command.
    let close = async {
        session.closed().await;
        session.disconnect().await;
    };
    let ((), ended) = timeout(PATIENCE, async {
        tokio::join!(biased; close, session.exec(None, "anything", LIMIT, out))
    })
    .await
    .unwrap();
    assert_eq!(ended, Ok(Exit::Code(0)));
    assert_eq!(chunks.recv().await, Some(Chunk::Stdout("done".into())));
    let written = records(&dir.path().join("helper"), "-helper.jsonl");
    assert!(written.iter().any(|record| matches!(
        record,
        Record::CommandFinished {
            exit: Exit::Code(0),
            ..
        }
    )));
}

/// A connection to the host on which what the host sends can be held back.
async fn valve(rig: &Rig) -> (DuplexStream, watch::Sender<bool>) {
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (mut from_helper, mut to_helper) = tokio::io::split(far);
    let (mut from_host, mut to_host) = tokio::io::split(rig.dial().await);
    let (open, mut opened) = watch::channel(true);
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut from_helper, &mut to_host).await;
    });
    tokio::spawn(async move {
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = from_host.read(&mut buffer).await {
            if opened.wait_for(|&open| open).await.is_err()
                || to_helper.write_all(&buffer[..read]).await.is_err()
            {
                break;
            }
        }
    });
    (near, open)
}

/// Gets as many commands running at once as the host takes, trying again while
/// it refuses. Hangs if a place was lost.
async fn fill_every_place(rig: &Rig, session: ActiveSession) {
    let session = Arc::new(session);
    let (out, mut chunks) = mpsc::channel(MAX_CONCURRENT_COMMANDS);
    let running: Vec<_> = (0..MAX_CONCURRENT_COMMANDS)
        .map(|_| {
            let (session, out) = (session.clone(), out.clone());
            tokio::spawn(async move {
                loop {
                    let ended = session.exec(None, sleeper(), LIMIT, out.clone()).await;
                    if ended != Err(ExecError::Refused) {
                        return ended;
                    }
                    tokio::task::yield_now().await;
                }
            })
        })
        .collect();
    timeout(PATIENCE, async {
        for _ in 0..MAX_CONCURRENT_COMMANDS {
            chunks.recv().await.unwrap();
        }
    })
    .await
    .expect("every place is free again");
    rig.handle.disconnect().await;
    for task in running {
        let _ = timeout(PATIENCE, task).await.unwrap();
    }
}

#[tokio::test]
async fn a_channel_open_that_timed_out_returns_its_place() {
    let mut rig = Rig::new().await;
    let (stream, host_traffic) = valve(&rig).await;
    let session = Arc::new(rig.active_over(stream).await);
    tokio::time::pause();
    host_traffic.send_replace(false);
    let held: Vec<_> = (0..MAX_CONCURRENT_COMMANDS)
        .map(|_| {
            let session = session.clone();
            tokio::spawn(async move {
                let (out, _chunks) = mpsc::channel(1);
                session.exec(None, hello(), LIMIT, out).await
            })
        })
        .collect();
    for task in held {
        assert_eq!(task.await.unwrap(), Err(ExecError::Refused));
    }
    tokio::time::resume();
    host_traffic.send_replace(true);
    fill_every_place(&rig, Arc::into_inner(session).unwrap()).await;
}

#[tokio::test]
async fn an_exec_dropped_while_its_channel_is_opening_returns_its_place() {
    let mut rig = Rig::new().await;
    let (stream, host_traffic) = valve(&rig).await;
    let session = rig.active_over(stream).await;
    tokio::time::pause();
    host_traffic.send_replace(false);
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        let (out, _chunks) = mpsc::channel(1);
        // Dropped well before the limit of the open.
        let ran = timeout(
            Duration::from_millis(100),
            session.exec(None, hello(), LIMIT, out),
        )
        .await;
        assert!(ran.is_err(), "{ran:?}");
    }
    tokio::time::resume();
    host_traffic.send_replace(true);
    fill_every_place(&rig, session).await;
}

/// A stream whose closing never finishes; says when it is asked to close.
struct NeverCloses {
    inner: DuplexStream,
    asked: Arc<Notify>,
}

impl AsyncRead for NeverCloses {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for NeverCloses {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.asked.notify_one();
        Poll::Pending
    }
}

#[tokio::test]
async fn a_denial_is_refused_even_while_the_goodbye_stalls() {
    let mut rig = Rig::new().await;
    let asked = Arc::new(Notify::new());
    let stream = NeverCloses {
        inner: rig.dial().await,
        asked: asked.clone(),
    };
    let pending = open(stream, &rig.invite, &rig.key(), LABEL).await.unwrap();
    next(&mut rig.events).await;
    rig.handle.decide(Decision::Deny).await;
    // The client has the goodbye and is closing the stream.
    timeout(PATIENCE, asked.notified()).await.unwrap();
    tokio::time::pause();
    let failed = pending
        .approved(&rig.helper_dir())
        .await
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::Refused), "{failed:?}");
}

#[tokio::test]
async fn a_dropped_receiver_still_gets_the_exit_status_into_the_log() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (out, chunks) = mpsc::channel(1);
    drop(chunks);
    let ended = timeout(PATIENCE, session.exec(None, hello(), LIMIT, out))
        .await
        .unwrap();
    assert_eq!(ended.unwrap(), Exit::Code(3));
    session.disconnect().await;
    let (_, _) = rig.end().await;
    assert_eq!(
        commands(&records(&rig.helper_dir(), "-helper.jsonl")),
        commands(&records(&rig.dir.path().join("host"), "-host.jsonl"))
    );
}

#[tokio::test]
async fn a_dropped_exec_kills_its_command() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (out, mut chunks) = mpsc::channel(4);
    {
        let running = session.exec(None, sleeper(), LIMIT, out);
        tokio::pin!(running);
        tokio::select! {
            ended = &mut running => panic!("ended: {ended:?}"),
            chunk = chunks.recv() => assert!(chunk.is_some()),
        }
    }
    loop {
        if let HostEvent::CommandFinished { exit, .. } = next(&mut rig.events).await {
            assert_eq!(exit, Exit::Killed);
            break;
        }
    }
}

#[tokio::test]
async fn two_execs_at_once_keep_their_output_apart() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let many = |word: &str| {
        if cfg!(windows) {
            format!("1..2000 | ForEach-Object {{ [Console]::Out.WriteLine('{word}') }}")
        } else {
            format!("i=0; while [ $i -lt 2000 ]; do echo {word}; i=$((i+1)); done")
        }
    };
    let (one, two) = (many("one"), many("two"));
    let (first, second) = tokio::join!(exec(&session, &one, LIMIT), exec(&session, &two, LIMIT));
    for ((ended, stdout, _), word) in [(first, "one"), (second, "two")] {
        assert_eq!(ended.unwrap(), Exit::Code(0));
        let text = String::from_utf8(stdout).unwrap();
        assert_eq!(text.lines().count(), 2000);
        assert!(text.lines().all(|line| line == word));
    }
}

#[tokio::test]
async fn helper_audit_log_matches_host_log_per_command() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let quiet = native("true", "exit 0");
    let (_, _, _) = tokio::join!(
        exec(&session, hello(), LIMIT),
        exec(&session, quiet, LIMIT),
        exec(&session, "echo third", LIMIT),
    );
    exec(&session, hello(), LIMIT).await.0.unwrap();
    session.disconnect().await;
    rig.end().await;
    let helper = records(&rig.helper_dir(), "-helper.jsonl");
    let host = records(&rig.dir.path().join("host"), "-host.jsonl");
    assert_eq!(commands(&helper).len(), 8);
    assert_eq!(commands(&helper), commands(&host));
}

#[tokio::test]
async fn a_helper_that_cannot_write_its_log_gets_no_session() {
    let mut rig = Rig::new().await;
    let pending = rig.pending().await;
    next(&mut rig.events).await;
    let blocked = rig.dir.path().join("blocked");
    std::fs::write(&blocked, "a file, not a folder").unwrap();
    let failed = timeout(PATIENCE, pending.approved(&blocked))
        .await
        .unwrap()
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::AuditLog), "{failed:?}");
}

#[test]
fn device_key_is_created_once_and_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config").join("device_key");
    let first = DeviceKey::load_or_create(&path).unwrap();
    let written = std::fs::read(&path).unwrap();
    assert!(written.starts_with(b"-----BEGIN OPENSSH PRIVATE KEY-----"));
    let again = DeviceKey::load_or_create(&path).unwrap();
    assert_eq!(first.fingerprint(), again.fingerprint());
    assert_eq!(std::fs::read(&path).unwrap(), written);
    // Nothing else is left beside it.
    assert_eq!(
        std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
        1
    );
    // The same fingerprint the host computes.
    let key = PrivateKey::from_openssh(&written).unwrap();
    let digest = key.public_key().fingerprint(HashAlg::Sha256).sha256();
    assert_eq!(digest, Some(first.fingerprint().0));
    let shown = format!("{first:?}");
    assert_eq!(shown, "DeviceKey(<redacted>)");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
    }
}

#[test]
fn a_damaged_device_key_is_refused_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("device_key");
    DeviceKey::load_or_create(&path).unwrap();
    for bad in [b"".to_vec(), b"not a key".to_vec(), vec![b'a'; 100_000]] {
        std::fs::write(&path, &bad).unwrap();
        let failed = DeviceKey::load_or_create(&path).unwrap_err();
        assert!(matches!(failed, DeviceKeyError::Damaged), "{failed:?}");
        assert_eq!(std::fs::read(&path).unwrap(), bad);
    }
    let failed = DeviceKey::load_or_create(dir.path()).unwrap_err();
    assert!(matches!(failed, DeviceKeyError::Damaged), "{failed:?}");
}

#[cfg(unix)]
#[test]
fn device_key_readable_by_others_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("device_key");
    DeviceKey::load_or_create(&path).unwrap();
    for mode in [0o640, 0o604, 0o620, 0o602] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        let failed = DeviceKey::load_or_create(&path).unwrap_err();
        assert!(matches!(failed, DeviceKeyError::OpenToOthers), "{mode:o}");
    }
}

#[test]
fn the_default_label_names_user_and_machine() {
    let label = default_label();
    let (user, machine) = label.split_once('@').expect("user@machine");
    assert!(!user.is_empty() && !machine.is_empty(), "{label}");
}
