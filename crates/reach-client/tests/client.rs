//! The helper's client against the real host core over in-memory streams, with
//! the real shells of the system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

use std::borrow::Cow;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use data_encoding::HEXLOWER;
use reach_audit::{Exit, Record, Side, TransferResult};
use reach_client::{
    ActiveSession, Chunk, ConnectError, DeviceKey, DeviceKeyError, ExecError, PendingSession,
    TransferError, Transferred, default_label, open,
};
use reach_host::{
    Connector, ConnectorError, Decision, EndReason, Host, HostConfig, HostEvent, HostEvents,
    HostHandle,
};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    APPROVAL_TIMEOUT, AUDIT_OUTPUT_CAP, COMMAND_END_GRACE, COMMAND_SILENCE_LIMIT, CONNECT_TIMEOUT,
    HELPER_SEND_TIMEOUT, INACTIVITY_TIMEOUT, MAX_COMMAND_LEN, MAX_COMMAND_TIMEOUT,
    MAX_CONCURRENT_COMMANDS, MAX_TRANSFER_PATH_LEN, MAX_TRANSFER_SIZE, OPEN_ANSWER_LIMIT,
    READ_AHEAD_LIMIT, TRANSFER_BLOCK, TRANSFER_IDLE_LIMIT,
};
use reach_proto::transfer::{ACK, Direction, Failure, HostInfo, REPLACED_LINE};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet, Preferred, Sig, kex};
use serde_json::Value;
use sha2::{Digest, Sha256};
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

    async fn active_over<S>(&mut self, stream: S) -> ActiveSession
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let pending = timeout(PATIENCE, open(stream, &self.invite, &self.key(), LABEL))
            .await
            .unwrap()
            .expect("a pending session");
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::ApprovalRequested { .. }
        ));
        self.handle.decide(Decision::Code(pending.code())).await;
        let session = timeout(PATIENCE, pending.approved(&self.helper_dir()))
            .await
            .unwrap()
            .expect("approval");
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::SessionActive { .. }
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
        HostEvent::ApprovalRequested { label, device, .. } => {
            assert_eq!(label, LABEL);
            assert_eq!(device, rig.key().fingerprint());
        }
        other => panic!("expected an approval request, got {other:?}"),
    }
    // The code it reports is the one that approves.
    rig.handle.decide(Decision::Code(pending.code())).await;
    assert!(matches!(
        next(&mut rig.events).await,
        HostEvent::SessionActive { .. }
    ));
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
    /// An exit status and the end of the output, and the channel is never
    /// closed.
    StatusAndEnd,
    /// An exit status, and the channel is closed without the end of the output.
    StatusAndClose,
    /// Not even the first channel open, which asks for the approval, is
    /// answered.
    HoldApproval,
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
        if self.script == Script::HoldApproval || self.script == Script::HoldOpen && self.opens > 1
        {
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
            Script::ByNumber | Script::HoldOpen | Script::HoldApproval => {}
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
            Script::StatusAndEnd => {
                session.channel_success(channel)?;
                session.exit_status_request(channel, 0)?;
                return session.eof(channel);
            }
            Script::StatusAndClose => {
                session.channel_success(channel)?;
                session.exit_status_request(channel, 0)?;
                return session.close(channel);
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
    served(Scripted {
        script,
        opens: 0,
        held: Vec::new(),
    })
    .await
}

/// An approved session with this server.
async fn served<H: Handler<Error = russh::Error> + Send + 'static>(
    server: H,
) -> (ActiveSession, TempDir) {
    served_with(server, None).await
}

/// [`served`] by a host that lets the helper send only this many bytes at first.
async fn served_with<H: Handler<Error = russh::Error> + Send + 'static>(
    server: H,
    window: Option<u32>,
) -> (ActiveSession, TempDir) {
    let (near, far) = tokio::io::duplex(64 * 1024);
    served_over(server, near, far, |config| {
        config.window_size = window.unwrap_or(config.window_size);
    })
    .await
}

/// [`served`] over a connection that is there already, by a host set up as
/// `change` leaves it.
async fn served_over<H, S>(
    server: H,
    near: S,
    far: DuplexStream,
    change: impl FnOnce(&mut russh::server::Config),
) -> (ActiveSession, TempDir)
where
    H: Handler<Error = russh::Error> + Send + 'static,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (pending, dir) = pending_over(server, near, far, change).await;
    let session = pending.approved(&dir.path().join("helper")).await.unwrap();
    (session, dir)
}

/// [`served_over`] up to the wait for the approval.
async fn pending_over<H, S>(
    server: H,
    near: S,
    far: DuplexStream,
    change: impl FnOnce(&mut russh::server::Config),
) -> (PendingSession, TempDir)
where
    H: Handler<Error = russh::Error> + Send + 'static,
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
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
    let mut config = reach_host::server_config(host);
    change(Arc::get_mut(&mut config).unwrap());
    tokio::spawn(async move {
        if let Ok(session) = russh::server::run_stream(config, far, server).await {
            let _ = session.await;
        }
    });
    let pending = open(near, &invite, &key, LABEL).await.unwrap();
    (pending, dir)
}

/// [`served`] over a connection that ends, without a word of SSH, when `cut`
/// turns true.
async fn served_cut<H: Handler<Error = russh::Error> + Send + 'static>(
    server: H,
    mut cut: watch::Receiver<bool>,
) -> (ActiveSession, TempDir) {
    let (near, helper_side) = tokio::io::duplex(64 * 1024);
    let (host_side, far) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let (mut helper_side, mut host_side) = (helper_side, host_side);
        tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut helper_side, &mut host_side) => {}
            _ = cut.wait_for(|cut| *cut) => {}
        }
        // Both ends are dropped here.
    });
    served_over(server, near, far, |_| {}).await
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

/// The host person has all of their time to decide, and a host that never says
/// anything is given up after that.
#[tokio::test(start_paused = true)]
async fn an_approval_is_waited_for_a_little_longer_than_the_host_has_for_it() {
    let (near, far) = tokio::io::duplex(64 * 1024);
    let server = Scripted {
        script: Script::HoldApproval,
        opens: 0,
        held: Vec::new(),
    };
    let (pending, dir) = pending_over(server, near, far, |_| {}).await;
    let began = Instant::now();
    let logs = dir.path().join("helper");
    let failed = timeout(FOREVER, pending.approved(&logs))
        .await
        .expect("it is given up")
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::Lost), "{failed:?}");
    let took = began.elapsed();
    assert!(
        took >= APPROVAL_TIMEOUT && took < APPROVAL_TIMEOUT + 2 * CONNECT_TIMEOUT,
        "{took:?}"
    );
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

/// Either says that nothing follows the status.
#[tokio::test(start_paused = true)]
async fn an_exit_status_counts_with_the_end_of_the_output_or_of_the_channel() {
    for script in [Script::StatusAndEnd, Script::StatusAndClose] {
        let (session, _dir) = scripted(script).await;
        let (ended, _) = timed(&session, Duration::from_secs(1)).await;
        assert_eq!(ended, Ok(Exit::Code(0)));
    }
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
async fn approved_resolves_after_the_code_and_refused_after_deny() {
    let mut typed = Rig::new().await;
    typed.active().await.disconnect().await;
    let (_, reason) = typed.end().await;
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
    let written = records(&typed.helper_dir(), "-helper.jsonl");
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

/// The longest is a day, on both sides, and a part of a second counts as one.
#[tokio::test]
async fn a_timeout_is_taken_up_to_the_longest_and_no_longer() {
    let day = Duration::from_secs(24 * 60 * 60);
    assert_eq!(MAX_COMMAND_TIMEOUT, day);
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let quiet = native("exit 4", "exit 4");
    let (ended, _, _) = exec(&session, quiet, day).await;
    assert_eq!(ended, Ok(Exit::Code(4)));
    let (ended, _, _) = exec(&session, quiet, day + Duration::from_nanos(1)).await;
    assert_eq!(ended, Err(ExecError::Refused));
    // Not none at all, which would be refused. The command takes longer.
    let (ended, _, _) = exec(&session, sleeper(), Duration::from_nanos(1)).await;
    assert_eq!(ended, Ok(Exit::TimedOut));
}

/// The log says that it does not have all of an output, whichever it was.
#[tokio::test]
async fn output_that_was_cut_in_the_log_is_marked_there() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let much = native(
        "head -c 1048577 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 1048577; $o.Write($b,0,$b.Length); $o.Flush()",
    );
    for (text, cut) in [(much, true), (hello(), false)] {
        let (_, stdout, _) = exec(&session, text, LIMIT).await;
        assert_eq!(stdout.len() > AUDIT_OUTPUT_CAP, cut);
        let written = records(&rig.helper_dir(), "-helper.jsonl");
        match written.last() {
            Some(Record::CommandFinished { truncated, .. }) => assert_eq!(*truncated, cut),
            other => panic!("{other:?}"),
        }
    }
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
    // As many as the host has places. Their callers give up, the connection does
    // not yet.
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
    assert!(matches!(failed, ConnectError::AuditLog(_)), "{failed:?}");
}

/// Found out before the wait: nobody approves here.
#[cfg(unix)]
#[tokio::test]
async fn a_helper_whose_log_others_could_replace_is_not_left_waiting() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new().await;
    let pending = rig.pending().await;
    let open = rig.helper_dir();
    std::fs::create_dir(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
    let failed = timeout(PATIENCE, pending.approved(&open))
        .await
        .expect("no wait")
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::AuditLog(_)), "{failed:?}");
    let why = "the audit log cannot be written: others can write in it (mode 777)";
    assert_eq!(failed.to_string(), why);
}

/// The directory is looked at again when the log is made in it: during the wait
/// for approval it can have been opened to others.
#[cfg(unix)]
#[tokio::test]
async fn a_helper_whose_log_others_could_replace_by_then_gets_no_session() {
    use std::os::unix::fs::PermissionsExt;

    let mut rig = Rig::new().await;
    let pending = rig.pending().await;
    let code = pending.code();
    next(&mut rig.events).await;
    let logs = rig.helper_dir();
    let approved = tokio::spawn({
        let logs = logs.clone();
        async move { pending.approved(&logs).await }
    });
    // It is made before the wait, which nothing ends until the decision below.
    timeout(PATIENCE, async {
        while !logs.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    std::fs::set_permissions(&logs, std::fs::Permissions::from_mode(0o777)).unwrap();
    rig.handle.decide(Decision::Code(code)).await;
    let failed = timeout(PATIENCE, approved)
        .await
        .unwrap()
        .unwrap()
        .err()
        .expect("no session");
    assert!(matches!(failed, ConnectError::AuditLog(_)), "{failed:?}");
    let why = "the audit log cannot be written: others can write in it (mode 777)";
    assert_eq!(failed.to_string(), why);
    assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 0);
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
    // It names a person and their machine, so no message here prints it.
    let label = default_label();
    let (user, machine) = label.split_once('@').expect("user@machine");
    assert!(!user.is_empty(), "no user");
    assert!(!machine.is_empty(), "no machine");
    // Tests cannot set these, so the label is held to what is there.
    #[cfg(unix)]
    if let Ok(name) = std::env::var("USER").or_else(|_| std::env::var("LOGNAME"))
        && !name.is_empty()
    {
        let named = label.starts_with(&format!("{name}@"));
        assert!(named, "not the user of the environment");
    }
    #[cfg(unix)]
    {
        let said = std::process::Command::new("uname").arg("-n").output();
        let said = String::from_utf8(said.unwrap().stdout).unwrap();
        assert!(machine == said.trim_end(), "not the name `uname` says");
    }
}

fn content(size: usize) -> Vec<u8> {
    (0..size).map(|at| (at % 251) as u8).collect()
}

fn hash(content: &[u8]) -> [u8; 32] {
    Sha256::digest(content).into()
}

fn done(content: &[u8], replaced: bool) -> Transferred {
    Transferred {
        size: content.len() as u64,
        sha256: HEXLOWER.encode(&hash(content)),
        replaced,
    }
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// What is in a directory, by name.
fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A new directory of this name in `dir`.
fn directory(dir: &TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::create_dir(&path).unwrap();
    path
}

/// Everything but the opening and closing of the session.
fn work(records: &[Record]) -> Vec<Record> {
    let edges = |record: &&Record| {
        !matches!(
            record,
            Record::SessionOpened { .. } | Record::SessionClosed { .. }
        )
    };
    records.iter().filter(edges).cloned().collect()
}

fn helper_records(dir: &TempDir) -> Vec<Record> {
    work(&records(&dir.path().join("helper"), "-helper.jsonl"))
}

fn started(seq: u64, direction: Direction, path: &str, force: bool) -> Record {
    Record::TransferStarted {
        seq,
        direction,
        path: path.to_owned(),
        force,
    }
}

fn finished(seq: u64, result: TransferResult, content: &[u8]) -> Record {
    Record::TransferFinished {
        seq,
        result,
        size: content.len() as u64,
        sha256: HEXLOWER.encode(&hash(content)),
    }
}

/// Ends the session on both sides and returns the records of host and helper.
async fn both_logs(mut rig: Rig, session: ActiveSession) -> (Vec<Record>, Vec<Record>) {
    session.disconnect().await;
    rig.end().await;
    let host = work(&records(&rig.dir.path().join("host"), "-host.jsonl"));
    (host, helper_records(&rig.dir))
}

#[tokio::test]
async fn a_push_sends_size_content_and_hash_and_records_both_ends() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    let there = directory(&rig.dir, "there");
    let mut expected = Vec::new();
    // The last is more than may be on the way at once.
    let sizes = [0, 1, TRANSFER_BLOCK, 20 * TRANSFER_BLOCK + 5];
    for (seq, size) in (1..).zip(sizes) {
        let sent = content(size);
        let source = here.join(size.to_string());
        std::fs::write(&source, &sent).unwrap();
        let target = there.join(size.to_string());
        let result = session.push(&source, &text(&target), false).await;
        assert_eq!(result, Ok(done(&sent, false)));
        assert!(std::fs::read(&target).unwrap() == sent, "{size}");
        expected.push(started(seq, Direction::ToHost, &text(&target), false));
        expected.push(finished(seq, TransferResult::Done, &sent));
    }
    // Which is a file the push replaced.
    let replaced = text(&there.join("0"));
    let result = session.push(&here.join("1"), &replaced, true).await;
    assert_eq!(result, Ok(done(&content(1), true)));
    expected.push(started(5, Direction::ToHost, &text(&there.join("0")), true));
    expected.push(finished(5, TransferResult::Replaced, &content(1)));
    assert_eq!(names(&there).len(), sizes.len());
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(helper, expected);
    assert_eq!(host, expected);
}

#[tokio::test]
async fn a_pull_writes_only_the_named_local_path() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let there = directory(&rig.dir, "there");
    let mut expected = Vec::new();
    let sizes = [0, 1, TRANSFER_BLOCK, 20 * TRANSFER_BLOCK + 5];
    for (seq, size) in (1..).zip(sizes) {
        let here = directory(&rig.dir, &format!("here {size}"));
        let source = there.join(size.to_string());
        std::fs::write(&source, content(size)).unwrap();
        let target = here.join("mine");
        let result = session.pull(&text(&source), &target, false).await;
        assert_eq!(result, Ok(done(&content(size), false)));
        assert_eq!(names(&here), ["mine"], "and nothing the host named");
        assert!(std::fs::read(&target).unwrap() == content(size), "{size}");
        expected.push(started(seq, Direction::FromHost, &text(&source), false));
        expected.push(finished(seq, TransferResult::Done, &content(size)));
    }
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(helper, expected);
    assert_eq!(host, expected);
}

/// What each side has to send in the tests of both directions at once: many
/// times what the windows, the queues and the pipe hold.
const BULK: u64 = 64 * 1024 * 1024;

/// A file of [`BULK`] bytes that begins with `mark` and takes no room on the
/// disk.
fn bulk(path: &Path, mark: &str) {
    let mut file = std::fs::File::create(path).unwrap();
    io::Write::write_all(&mut file, mark.as_bytes()).unwrap();
    file.set_len(BULK).unwrap();
}

/// The hash of a file, in hexadecimal.
fn hash_of(path: &Path) -> String {
    HEXLOWER.encode(&hash(&std::fs::read(path).unwrap()))
}

/// Checks that `source` arrived whole as `target`.
fn arrived(moved: Result<Transferred, TransferError>, source: &Path, target: &Path) {
    let moved = moved.expect("the transfer is done");
    assert_eq!(moved.size, BULK);
    assert_eq!(moved.sha256, hash_of(source));
    assert_eq!(moved.sha256, hash_of(target));
}

/// Both sides have much to send at the same time, over a pipe that holds little.
/// russh does not read while it writes, so without the read-ahead each waits for
/// the other to read.
#[tokio::test]
async fn a_push_beside_a_pull_over_a_small_pipe_both_arrive() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (mine, theirs) = (rig.dir.path().join("mine"), rig.dir.path().join("theirs"));
    bulk(&mine, "mine");
    bulk(&theirs, "theirs");
    let (pushed, pulled) = (rig.dir.path().join("pushed"), rig.dir.path().join("pulled"));
    let (target, source) = (text(&pushed), text(&theirs));
    let (push, pull) = timeout(PATIENCE, async {
        tokio::join!(
            session.push(&mine, &target, false),
            session.pull(&source, &pulled, false),
        )
    })
    .await
    .expect("both end");
    arrived(push, &mine, &pushed);
    arrived(pull, &theirs, &pulled);
}

/// As above, with the output of a command as what the host has to send.
#[tokio::test]
async fn a_push_beside_a_command_with_much_output_both_arrive() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let (mine, pushed) = (rig.dir.path().join("mine"), rig.dir.path().join("pushed"));
    bulk(&mine, "mine");
    let much = native(
        "head -c 67108864 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; for ($i = 0; $i -lt 1024; $i++) { $o.Write($b,0,$b.Length) }",
    );
    let target = text(&pushed);
    let (push, (ended, stdout, stderr)) = tokio::join!(
        session.push(&mine, &target, false),
        exec(&session, much, LIMIT),
    );
    assert_eq!(ended, Ok(Exit::Code(0)));
    assert!(stderr.is_empty());
    assert_eq!(stdout.len() as u64, BULK);
    arrived(push, &mine, &pushed);
}

/// Only the helper knows whether a pull may replace, and whether it did.
#[tokio::test]
async fn a_pull_replaces_a_local_file_only_if_asked() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    let source = rig.dir.path().join("source");
    std::fs::write(&source, b"new").unwrap();
    std::fs::write(here.join("file"), b"old").unwrap();
    let result = session.pull(&text(&source), &here.join("file"), true).await;
    assert_eq!(result, Ok(done(b"new", true)));
    assert_eq!(std::fs::read(here.join("file")).unwrap(), b"new");
    assert_eq!(names(&here), ["file"]);
    let (host, helper) = both_logs(rig, session).await;
    let path = text(&source);
    let from = Direction::FromHost;
    assert_eq!(
        helper,
        [
            started(1, from, &path, true),
            finished(1, TransferResult::Replaced, b"new")
        ]
    );
    assert_eq!(
        host,
        [
            started(1, from, &path, false),
            finished(1, TransferResult::Done, b"new")
        ]
    );
}

#[tokio::test]
async fn what_the_host_refuses_is_the_hosts_reason_and_recorded_alike() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    let there = directory(&rig.dir, "there");
    std::fs::write(here.join("file"), content(40 * TRANSFER_BLOCK)).unwrap();
    std::fs::write(there.join("file"), b"old").unwrap();
    let taken = text(&there.join("file"));
    let pushed = session.push(&here.join("file"), &taken, false).await;
    assert_eq!(pushed, Err(TransferError::Remote(Failure::Exists)));
    assert_eq!(std::fs::read(there.join("file")).unwrap(), b"old");
    let missing = text(&there.join("missing"));
    let pulled = session.pull(&missing, &here.join("mine"), false).await;
    assert_eq!(pulled, Err(TransferError::Remote(Failure::NotFound)));
    assert_eq!(names(&here), ["file"]);
    let (host, helper) = both_logs(rig, session).await;
    // How much of the push had left when the host refused it is chance.
    let result = |record: &Record| match record {
        Record::TransferFinished { seq, result, .. } => Some((*seq, result.clone())),
        _ => None,
    };
    let results = [
        (1, TransferResult::Failed(Failure::Exists)),
        (2, TransferResult::Failed(Failure::NotFound)),
    ];
    assert_eq!(host.iter().filter_map(result).collect::<Vec<_>>(), results);
    assert_eq!(
        helper.iter().filter_map(result).collect::<Vec<_>>(),
        results
    );
}

#[tokio::test]
async fn an_existing_local_file_is_refused_before_anything_is_sent_and_takes_no_number() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    std::fs::write(here.join("file"), b"old").unwrap();
    for (target, failure) in [
        (here.join("file"), Failure::Exists),
        (here.clone(), Failure::IsADirectory),
        (here.join("none").join("file"), Failure::NoParent),
    ] {
        let result = session.pull("anything", &target, false).await;
        assert_eq!(result, Err(TransferError::Local(failure)));
    }
    assert_eq!(std::fs::read(here.join("file")).unwrap(), b"old");
    assert_eq!(names(&here), ["file"]);
    session.info().await.unwrap();
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(helper, [Record::InfoSent { seq: 1 }]);
    assert_eq!(host, helper);
}

#[tokio::test]
async fn a_missing_local_file_takes_no_number() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    for (source, failure) in [
        (here.join("file"), Failure::NotFound),
        (here.clone(), Failure::NotAFile),
    ] {
        let result = session.push(&source, "anything", false).await;
        assert_eq!(result, Err(TransferError::Local(failure)));
    }
    session.info().await.unwrap();
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(helper, [Record::InfoSent { seq: 1 }]);
    assert_eq!(host, helper);
}

#[tokio::test]
async fn a_path_on_the_host_that_is_none_is_not_sent() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let here = directory(&rig.dir, "here");
    std::fs::write(here.join("file"), b"new").unwrap();
    for path in ["", "a\0b", &"a".repeat(MAX_TRANSFER_PATH_LEN + 1)] {
        let pushed = session.push(&here.join("file"), path, false).await;
        assert_eq!(pushed, Err(TransferError::Refused));
        let pulled = session.pull(path, &here.join("mine"), false).await;
        assert_eq!(pulled, Err(TransferError::Refused));
    }
    // One that is only as long as allowed is the host's to judge.
    let longest = "a".repeat(MAX_TRANSFER_PATH_LEN);
    let pulled = session.pull(&longest, &here.join("mine"), false).await;
    assert!(
        matches!(pulled, Err(TransferError::Remote(_))),
        "{pulled:?}"
    );
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(host, helper);
    assert_eq!(helper.len(), 2, "{helper:?}");
}

#[tokio::test]
async fn information_is_passed_on_as_the_host_said_it() {
    let mut rig = Rig::new().await;
    let session = rig.active().await;
    let info = session.info().await.unwrap();
    assert_eq!(info.os, std::env::consts::OS);
    assert_eq!(info.arch, std::env::consts::ARCH);
    assert!(info.shells.contains(&info.default_shell));
    let (host, helper) = both_logs(rig, session).await;
    assert_eq!(helper, [Record::InfoSent { seq: 1 }]);
    assert_eq!(host, helper);

    // Untidy text is not this crate's to tidy.
    let odd = r#"{"version":"\u001b[31m","os":"","arch":"x","release":null,"user":"r\u202et","elevated":true,"default_shell":"sh","shells":[]}"#;
    let (session, _dir) = hostile(move |mut host| async move {
        host.say(odd).await;
        host.end(0).await;
    })
    .await;
    let expected: HostInfo = serde_json::from_str(odd).unwrap();
    assert_eq!(session.info().await, Ok(expected));
}

/// What a [`Hostile`] server learns of a channel.
#[derive(Debug, PartialEq)]
enum Got {
    Data(Vec<u8>),
    Eof,
    Closed,
    /// The helper took something; whether anything still waits to be sent.
    Taken {
        pending: bool,
    },
}

/// One channel as the host sees it. It is played by the test.
struct Stage {
    handle: russh::server::Handle,
    channel: ChannelId,
    header: Value,
    got: mpsc::UnboundedReceiver<Got>,
    accepted: bool,
}

impl Stage {
    /// Accepts the header, as an honest host does before anything else.
    async fn accept(&mut self) {
        if !std::mem::replace(&mut self.accepted, true) {
            let _ = self.handle.channel_success(self.channel).await;
        }
    }

    async fn say(&mut self, bytes: impl AsRef<[u8]>) {
        self.accept().await;
        let bytes = bytes.as_ref().to_vec();
        let _ = self.handle.data(self.channel, bytes).await;
    }

    async fn complain(&mut self, line: &str) {
        let line = line.to_owned();
        let _ = self.handle.extended_data(self.channel, 1, line).await;
    }

    async fn end(&mut self, status: u32) {
        let _ = self.handle.exit_status_request(self.channel, status).await;
        let _ = self.handle.eof(self.channel).await;
        let _ = self.handle.close(self.channel).await;
    }

    async fn vanish(&mut self) {
        let (none, handle) = (String::new(), &self.handle);
        let _ = handle
            .disconnect(Disconnect::ByApplication, none.clone(), none)
            .await;
    }

    /// Reads `count` bytes from the helper.
    async fn read(&mut self, count: usize) -> Vec<u8> {
        self.accept().await;
        let mut read = Vec::new();
        while read.len() < count {
            match self.got.recv().await {
                Some(Got::Data(bytes)) => read.extend(bytes),
                Some(Got::Taken { .. }) => {}
                other => panic!("{other:?} after {} bytes", read.len()),
            }
        }
        read
    }

    /// Takes a push of `size` bytes to its end and acknowledges it.
    async fn take(&mut self, size: usize) {
        self.read(size).await;
        self.say(vec![ACK; size.div_ceil(TRANSFER_BLOCK)]).await;
        self.read(32).await;
    }
}

type Play = Box<dyn Fn(Stage) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// A server that lets the helper in and leaves each request to the test.
struct Hostile {
    play: Play,
    channels: HashMap<ChannelId, mpsc::UnboundedSender<Got>>,
    /// Whether the window is not opened again and again.
    stingy: bool,
    blocking: Option<Blocking>,
}

/// Stops the connection at the moment `a_header_that_does_not_leave_is_lost`
/// needs.
struct Blocking {
    /// Channels opened and windows adjusted so far.
    opened: usize,
    adjusted: usize,
    /// Whether what the host sends, and what the helper sends, goes through.
    from_host: watch::Sender<bool>,
    to_host: watch::Sender<bool>,
}

impl Hostile {
    fn tell(&self, channel: ChannelId, got: Got) {
        if let Some(stage) = self.channels.get(&channel) {
            let _ = stage.send(got);
        }
    }
}

impl Handler for Hostile {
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
        if let Some(blocking) = &mut self.blocking {
            blocking.opened += 1;
            // After those of the approval and the first transfer.
            if blocking.opened == 3 {
                blocking.to_host.send_replace(false);
            }
        }
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Whether the request is accepted is left to the test too.
        let (tell, got) = mpsc::unbounded_channel();
        self.channels.insert(channel, tell);
        tokio::spawn((self.play)(Stage {
            handle: session.handle(),
            channel,
            header: serde_json::from_slice(data).unwrap(),
            got,
            accepted: false,
        }));
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.tell(channel, Got::Data(data.to_vec()));
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.tell(channel, Got::Eof);
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.tell(channel, Got::Closed);
        Ok(())
    }

    /// No more than was granted at first and once more: only a host that has set
    /// its window aside for a test ever gets below it.
    fn adjust_window(&mut self, _channel: ChannelId, current: u32) -> u32 {
        if let Some(blocking) = &mut self.blocking {
            blocking.adjusted += 1;
            // The first one only gives back what was used, the second opens the
            // window wide. It is not sent yet.
            if blocking.adjusted == 2 {
                blocking.from_host.send_replace(false);
            }
            return 1024 * 1024;
        }
        if self.stingy { 1 } else { current }
    }

    async fn window_adjusted(
        &mut self,
        channel: ChannelId,
        _new_size: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let pending = session.has_pending_data(channel);
        self.tell(channel, Got::Taken { pending });
        Ok(())
    }
}

/// An approved session with a host that answers each request as `play` does.
async fn hostile<F>(play: impl Fn(Stage) -> F + Send + 'static) -> (ActiveSession, TempDir)
where
    F: Future<Output = ()> + Send + 'static,
{
    hostile_with(None, play).await
}

/// [`hostile`] by a host that lets the helper send little: this window, which it
/// opens at most once more.
async fn hostile_with<F>(
    window: Option<u32>,
    play: impl Fn(Stage) -> F + Send + 'static,
) -> (ActiveSession, TempDir)
where
    F: Future<Output = ()> + Send + 'static,
{
    let server = Hostile {
        play: Box::new(move |stage| Box::pin(play(stage))),
        channels: HashMap::new(),
        stingy: window.is_some(),
        blocking: None,
    };
    served_with(server, window).await
}

/// The stream of a pull that states `size`.
fn pulled(size: u64, content: &[u8], hash: [u8; 32]) -> Vec<u8> {
    [&size.to_be_bytes(), content, &hash].concat()
}

/// Pulls from a host that says `stream` and then success. Nothing may be left
/// of it, whatever `result` is. Returns what was written before it failed.
async fn refuses(stream: Vec<u8>, result: TransferError) -> (u64, String) {
    let (session, dir) = hostile(move |mut host| {
        let stream = stream.clone();
        async move {
            host.say(stream).await;
            host.end(0).await;
        }
    })
    .await;
    let here = directory(&dir, "here");
    let target = here.join("mine");
    let pull = session.pull("theirs", &target, false);
    assert_eq!(timeout(PATIENCE, pull).await.unwrap(), Err(result));
    assert_eq!(names(&here), [""; 0]);
    let TransferError::Local(failure) = result else {
        panic!("{result:?}");
    };
    let mut records = helper_records(&dir);
    match records.pop() {
        Some(Record::TransferFinished {
            seq: 1,
            result: TransferResult::Failed(recorded),
            size,
            sha256,
        }) if recorded == failure => (size, sha256),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_pull_larger_than_the_limit_writes_nothing() {
    for size in [MAX_TRANSFER_SIZE + 1, u64::MAX] {
        let stream = pulled(size, &content(2 * TRANSFER_BLOCK), [0; 32]);
        let moved = refuses(stream, TransferError::Local(Failure::TooLarge)).await;
        assert_eq!(moved, (0, HEXLOWER.encode(&hash(b""))));
    }
}

#[tokio::test]
async fn a_pull_whose_hash_is_wrong_leaves_no_file() {
    let sent = content(TRANSFER_BLOCK + 3);
    let mut wrong = hash(&sent);
    wrong[31] ^= 1;
    let stream = pulled(sent.len() as u64, &sent, wrong);
    let moved = refuses(stream, TransferError::Local(Failure::Mismatch)).await;
    // What was moved is recorded, not what was said.
    assert_eq!(moved, (sent.len() as u64, HEXLOWER.encode(&hash(&sent))));
}

#[tokio::test]
async fn a_pull_with_more_or_fewer_bytes_than_stated_leaves_no_file() {
    let sent = content(TRANSFER_BLOCK + 3);
    let right = hash(&sent);
    let size = sent.len() as u64;
    for stream in [
        pulled(size - 1, &sent, right),
        pulled(size + 1, &sent, right),
        pulled(size + 100, &sent, right),
        // Everything right, and one byte more.
        [pulled(size, &sent, right), vec![0]].concat(),
        // No hash, half a hash, and not even a size.
        pulled(size, &sent, right)[..8 + sent.len()].to_vec(),
        pulled(size, &sent, right)[..8 + sent.len() + 16].to_vec(),
        vec![0; 7],
        Vec::new(),
    ] {
        refuses(stream, TransferError::Local(Failure::Mismatch)).await;
    }
}

/// A failure the host states after it has sent everything is still one.
#[tokio::test]
async fn a_whole_file_without_the_hosts_success_is_not_kept() {
    let stream = pulled(3, b"new", hash(b"new"));
    let (session, dir) = hostile(move |mut host| {
        let stream = stream.clone();
        async move {
            host.say(stream).await;
            host.complain("no permission\n").await;
            host.end(1).await;
        }
    })
    .await;
    let here = directory(&dir, "here");
    let result = session.pull("theirs", &here.join("mine"), false).await;
    assert_eq!(result, Err(TransferError::Remote(Failure::Denied)));
    assert_eq!(names(&here), [""; 0]);
}

const INFO: &str = r#"{"version":"1","os":"linux","arch":"x","release":null,"user":"anna","elevated":false,"default_shell":"sh","shells":["sh"]}"#;

/// What a host says before the connection goes, when it says everything but
/// the end of the channel.
#[derive(Clone, Copy, Debug)]
enum Unfinished {
    /// The connection is closed with a goodbye.
    Goodbye,
    /// The stream under it ends.
    Cut,
}

/// A status alone says nothing: only end of file or close after it makes it a
/// result. A connection that goes after the status is neither.
#[tokio::test]
async fn a_status_and_then_no_connection_confirms_nothing() {
    for how in [Unfinished::Goodbye, Unfinished::Cut] {
        let (cut, is_cut) = watch::channel(false);
        let cut = Arc::new(cut);
        let stream = pulled(3, b"new", hash(b"new"));
        let cutting = cut.clone();
        let play = move |mut host: Stage| {
            let (stream, cut) = (stream.clone(), cutting.clone());
            async move {
                match host.header["op"].as_str() {
                    Some("pull") => host.say(stream).await,
                    Some("push") => host.take(3).await,
                    _ => host.say(INFO).await,
                }
                let _ = host.handle.exit_status_request(host.channel, 0).await;
                match how {
                    Unfinished::Goodbye => host.vanish().await,
                    Unfinished::Cut => {
                        // Once the status is with the helper, of which the
                        // host hears nothing. Cut sooner, the transfer is lost
                        // all the same and the test says less.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        cut.send_replace(true);
                    }
                }
                std::future::pending::<()>().await;
            }
        };
        for op in ["pull", "push", "info"] {
            let server = Hostile {
                play: Box::new({
                    let play = play.clone();
                    move |stage| Box::pin(play(stage))
                }),
                channels: HashMap::new(),
                stingy: false,
                blocking: None,
            };
            let (session, dir) = served_cut(server, is_cut.clone()).await;
            let here = directory(&dir, "here");
            let mine = here.join("mine");
            std::fs::write(&mine, "before").unwrap();
            let source = dir.path().join("source");
            std::fs::write(&source, b"new").unwrap();
            match op {
                "pull" => {
                    let result = timeout(PATIENCE, session.pull("theirs", &mine, true)).await;
                    assert_eq!(result.unwrap(), Err(TransferError::Lost), "{how:?}");
                    assert_eq!(std::fs::read(&mine).unwrap(), b"before", "{how:?}");
                    assert_eq!(names(&here), ["mine"], "{how:?}");
                }
                "push" => {
                    let result = timeout(PATIENCE, session.push(&source, "theirs", true)).await;
                    assert_eq!(result.unwrap(), Err(TransferError::Lost), "{how:?}");
                }
                _ => {
                    let result = timeout(PATIENCE, session.info()).await;
                    assert_eq!(result.unwrap(), Err(ExecError::Lost), "{how:?}");
                }
            }
            cut.send_replace(false);
        }
    }
}

/// Success is only that of a host that took the header.
#[tokio::test]
async fn success_without_the_header_accepted_is_none() {
    let stream = pulled(3, b"new", hash(b"new"));
    let (session, dir) = hostile(move |mut host| {
        let said = match host.header["op"].as_str() {
            Some("pull") => stream.clone(),
            _ => INFO.as_bytes().to_vec(),
        };
        async move {
            // Not `say`, which accepts first.
            let _ = host.handle.data(host.channel, said).await;
            host.end(0).await;
        }
    })
    .await;
    let here = directory(&dir, "here");
    let result = session.pull("theirs", &here.join("mine"), false).await;
    assert_eq!(result, Err(TransferError::Local(Failure::Mismatch)));
    assert_eq!(names(&here), [""; 0]);
    assert_eq!(session.info().await, Err(ExecError::BadAnswer));
}

/// An honest host states one status. A second one, the same or another, makes
/// neither of them a result.
#[tokio::test]
async fn two_statuses_are_no_result() {
    for (first, second) in [(0, 1), (0, 0), (1, 0)] {
        let stream = pulled(3, b"new", hash(b"new"));
        let (session, dir) = hostile(move |mut host| {
            let stream = stream.clone();
            async move {
                match host.header["op"].as_str() {
                    Some("pull") => host.say(stream).await,
                    Some("push") => host.take(3).await,
                    _ => host.say(INFO).await,
                }
                let _ = host.handle.exit_status_request(host.channel, first).await;
                host.end(second).await;
            }
        })
        .await;
        let here = directory(&dir, "here");
        let result = session.pull("theirs", &here.join("mine"), false).await;
        assert_eq!(result, BROKEN, "{first} {second}");
        assert_eq!(names(&here), [""; 0]);
        let source = dir.path().join("source");
        std::fs::write(&source, b"new").unwrap();
        let result = session.push(&source, "theirs", false).await;
        assert_eq!(result, BROKEN, "{first} {second}");
        assert_eq!(session.info().await, Err(ExecError::BadAnswer));
    }
}

/// A host that says it replaced a file was not asked to, unless it was.
#[tokio::test]
async fn a_push_that_may_not_replace_has_not_replaced() {
    let (session, dir) = hostile(|mut host| async move {
        host.take(3).await;
        host.say(format!("{REPLACED_LINE}\n")).await;
        host.end(0).await;
    })
    .await;
    let source = dir.path().join("source");
    std::fs::write(&source, b"new").unwrap();
    assert_eq!(session.push(&source, "theirs", false).await, BROKEN);
    let replaced = session.push(&source, "theirs", true).await;
    assert_eq!(replaced, Ok(done(b"new", true)));
    let finished: Vec<_> = helper_records(&dir)
        .into_iter()
        .filter_map(|record| match record {
            Record::TransferFinished { result, .. } => Some(result),
            _ => None,
        })
        .collect();
    let mismatch = TransferResult::Failed(Failure::Mismatch);
    assert_eq!(finished, [mismatch, TransferResult::Replaced]);
}

/// The disk stands still while the host sends 24 blocks. That the helper goes on
/// reading, and what it makes of the 17th, does not depend on who is faster.
#[test]
fn a_host_that_sends_without_waiting_for_acknowledgements_is_failed() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let sent = content(24 * TRANSFER_BLOCK);
        let (session, dir) = hostile(move |mut host| {
            let stream = pulled(sent.len() as u64, &sent, hash(&sent));
            async move {
                // The one thread for the disk.
                let (go_on, held) = std::sync::mpsc::channel::<()>();
                let (busy, is_busy) = tokio::sync::oneshot::channel();
                tokio::task::spawn_blocking(move || {
                    let _ = busy.send(());
                    let _ = held.recv();
                });
                is_busy.await.unwrap();
                host.say(stream).await;
                // Nothing pending: all but one window was read by the helper.
                while host.got.recv().await != Some(Got::Taken { pending: false }) {}
                drop(go_on);
                host.end(0).await;
            }
        })
        .await;
        let here = directory(&dir, "here");
        let target = here.join("mine");
        let pull = session.pull("theirs", &target, false);
        let result = timeout(PATIENCE, pull).await.expect("an end");
        assert_eq!(result, Err(TransferError::Local(Failure::Overrun)));
        assert_eq!(names(&here), [""; 0]);
        // One block was on its way to the disk.
        assert_eq!(
            helper_records(&dir).pop(),
            Some(finished(
                1,
                TransferResult::Failed(Failure::Overrun),
                &content(TRANSFER_BLOCK)
            ))
        );
    });
}

/// The one file beside the target, by its size.
fn beside(here: &Path) -> Option<u64> {
    let names = names(here);
    assert!(names.len() <= 1, "{names:?}");
    let name = names.first()?;
    assert!(name.starts_with(".reachshell-"), "{name}");
    Some(std::fs::metadata(here.join(name)).unwrap().len())
}

#[tokio::test]
async fn a_block_is_acknowledged_only_once_it_is_on_the_disk() {
    let place = Arc::new(std::sync::Mutex::new(PathBuf::new()));
    let seen = place.clone();
    let (session, dir) = hostile(move |mut host| {
        let here = seen.lock().unwrap().clone();
        async move {
            let sent = content(3 * TRANSFER_BLOCK);
            assert_eq!(beside(&here), Some(0));
            host.say((sent.len() as u64).to_be_bytes()).await;
            for (n, block) in (1..).zip(sent.chunks(TRANSFER_BLOCK)) {
                // Not for a part of a block, however long the helper has had
                // it: a look at once would find nothing either way.
                host.say(&block[..TRANSFER_BLOCK - 1]).await;
                let early = timeout(Duration::from_millis(300), async {
                    // That the helper took it is no acknowledgement.
                    while let Some(Got::Taken { .. }) = host.got.recv().await {}
                })
                .await;
                assert!(early.is_err(), "acknowledged a part of block {n}");
                host.say(&block[TRANSFER_BLOCK - 1..]).await;
                assert_eq!(host.read(1).await, [ACK]);
                let written = beside(&here);
                assert!(written >= Some(n * TRANSFER_BLOCK as u64), "{written:?}");
            }
            host.say(hash(&sent)).await;
            host.end(0).await;
        }
    })
    .await;
    let here = directory(&dir, "here");
    *place.lock().unwrap() = here.clone();
    let target = here.join("mine");
    let pull = session.pull("theirs", &target, false);
    let result = timeout(PATIENCE, pull).await.expect("an end");
    assert_eq!(result, Ok(done(&content(3 * TRANSFER_BLOCK), false)));
}

/// How a pull can end while its content is on the way.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Middle {
    HostGone,
    Disconnected,
    Dropped,
}

#[tokio::test]
async fn a_lost_session_in_the_middle_removes_the_beside_file() {
    for middle in [Middle::HostGone, Middle::Disconnected, Middle::Dropped] {
        let (reached, mut is_reached) = mpsc::channel(1);
        let (session, dir) = hostile(move |mut host| {
            let reached = reached.clone();
            async move {
                host.say((3 * TRANSFER_BLOCK as u64).to_be_bytes()).await;
                host.say(content(TRANSFER_BLOCK + 9)).await;
                host.read(1).await;
                reached.send(()).await.unwrap();
                if middle == Middle::HostGone {
                    // Once the test has looked.
                    reached.closed().await;
                    host.vanish().await;
                }
                std::future::pending::<()>().await;
            }
        })
        .await;
        let here = directory(&dir, "here");
        let session = Arc::new(session);
        let pull = tokio::spawn({
            let (session, target) = (session.clone(), here.join("mine"));
            async move { session.pull("theirs", &target, false).await }
        });
        timeout(PATIENCE, is_reached.recv()).await.unwrap().unwrap();
        assert_eq!(beside(&here), Some(TRANSFER_BLOCK as u64), "{middle:?}");
        match middle {
            Middle::HostGone => drop(is_reached),
            Middle::Disconnected => session.disconnect().await,
            Middle::Dropped => pull.abort(),
        }
        let ended = timeout(PATIENCE, pull).await.expect("an end");
        if middle == Middle::Dropped {
            assert!(ended.unwrap_err().is_cancelled());
            assert_eq!(names(&here), [""; 0]);
            continue;
        }
        assert_eq!(ended.unwrap(), Err(TransferError::Lost), "{middle:?}");
        assert_eq!(names(&here), [""; 0], "{middle:?}");
        let last = finished(
            1,
            TransferResult::Failed(Failure::Mismatch),
            &content(TRANSFER_BLOCK),
        );
        assert_eq!(helper_records(&dir).pop(), Some(last), "{middle:?}");
    }
}

/// Pushes `size` bytes to a host that plays by `play`.
async fn push_to<F>(
    size: usize,
    play: impl Fn(Stage) -> F + Send + 'static,
) -> Result<Transferred, TransferError>
where
    F: Future<Output = ()> + Send + 'static,
{
    let (session, dir) = hostile(play).await;
    let source = dir.path().join("source");
    std::fs::write(&source, content(size)).unwrap();
    let push = session.push(&source, "theirs", true);
    let result = timeout(FOREVER, push).await.expect("an end");
    let recorded = match helper_records(&dir).pop() {
        Some(Record::TransferFinished { result, .. }) => result,
        other => panic!("{other:?}"),
    };
    let expected = match result {
        Ok(Transferred { replaced: true, .. }) => TransferResult::Replaced,
        Ok(_) => TransferResult::Done,
        Err(TransferError::Local(failure) | TransferError::Remote(failure)) => {
            TransferResult::Failed(failure)
        }
        Err(TransferError::Lost) => TransferResult::Failed(Failure::Mismatch),
        Err(_) => TransferResult::Failed(Failure::Io),
    };
    assert_eq!(recorded, expected);
    result
}

const BROKEN: Result<Transferred, TransferError> = Err(TransferError::Local(Failure::Mismatch));

/// A host that says it failed, but not why in words of the closed set.
const UNKNOWN: Result<Transferred, TransferError> = Err(TransferError::Remote(Failure::Io));

#[tokio::test]
async fn acknowledgements_that_are_none_or_too_many_fail_a_push() {
    let size = 2 * TRANSFER_BLOCK;
    for wrong in [vec![0x07], vec![ACK, 0], b"replaced\n".to_vec()] {
        let result = push_to(size, move |mut host| {
            let wrong = wrong.clone();
            async move {
                host.read(size).await;
                host.say(wrong).await;
                std::future::pending::<()>().await;
            }
        });
        assert_eq!(result.await, Err(TransferError::Local(Failure::Mismatch)));
    }
    // Before anything was sent, and after everything was acknowledged.
    let early = push_to(20 * TRANSFER_BLOCK, |mut host| async move {
        host.say([ACK; 17]).await;
        std::future::pending::<()>().await;
    });
    assert_eq!(early.await, Err(TransferError::Local(Failure::Mismatch)));
    let late = push_to(size, move |mut host| async move {
        host.take(size).await;
        host.say([ACK]).await;
        host.end(0).await;
    });
    assert_eq!(late.await, Err(TransferError::Local(Failure::Mismatch)));
}

#[tokio::test]
async fn only_the_one_line_says_that_a_push_replaced_a_file() {
    let line = format!("{REPLACED_LINE}\n");
    for (said, expected) in [
        ("", Ok(done(b"\0", false))),
        (line.as_str(), Ok(done(b"\0", true))),
        (REPLACED_LINE, BROKEN),
        ("\n", BROKEN),
        ("Replaced\n", BROKEN),
        ("replaced\nreplaced\n", BROKEN),
        ("something else, and longer than any line\n", BROKEN),
    ] {
        let line = said.to_owned();
        let result = push_to(1, move |mut host| {
            let line = line.clone();
            async move {
                host.take(1).await;
                host.say(line).await;
                host.end(0).await;
            }
        });
        assert_eq!(result.await, expected, "{said:?}");
    }
}

#[tokio::test]
async fn success_that_comes_too_early_or_with_a_reason_is_none() {
    let size = 20 * TRANSFER_BLOCK;
    // Before all of it was sent.
    let early = push_to(size, |mut host| async move { host.end(0).await });
    assert_eq!(early.await, BROKEN);
    let waited = push_to(size, |mut host| async move {
        host.read(16 * TRANSFER_BLOCK).await;
        host.end(0).await;
    });
    assert_eq!(waited.await, BROKEN);
    // Not everything acknowledged.
    let silent = push_to(1, |mut host| async move {
        host.read(33).await;
        host.end(0).await;
    });
    assert_eq!(silent.await, BROKEN);
    let reason = push_to(1, |mut host| async move {
        host.take(1).await;
        host.complain("no permission\n").await;
        host.end(0).await;
    });
    assert_eq!(reason.await, BROKEN);
}

/// An empty file has no acknowledgement whose absence would show it.
#[tokio::test]
async fn success_before_an_empty_file_was_sent_is_none() {
    let result = push_to(0, |mut host| async move { host.end(0).await });
    assert_eq!(result.await, BROKEN);

    // Accepted, but the hash could not have left: the host takes no byte.
    let (session, dir) = hostile_with(Some(0), |mut host| async move {
        host.accept().await;
        host.end(0).await;
    })
    .await;
    let source = dir.path().join("source");
    std::fs::write(&source, b"").unwrap();
    let result = session.push(&source, "theirs", false).await;
    assert_eq!(result, BROKEN);
}

/// Nothing of a file leaves for a host that has not taken the header.
#[tokio::test]
async fn content_is_sent_only_after_the_header_was_accepted() {
    let (seen, mut was_seen) = mpsc::channel(1);
    let refused = push_to(3, move |mut host| {
        let seen = seen.clone();
        async move {
            let early = timeout(Duration::from_millis(100), host.got.recv()).await;
            seen.send(early.is_err()).await.unwrap();
            let _ = host.handle.channel_failure(host.channel).await;
            std::future::pending::<()>().await;
        }
    });
    assert_eq!(refused.await, Err(TransferError::Refused));
    assert_eq!(was_seen.recv().await, Some(true), "it was sent unasked");
}

#[tokio::test]
async fn a_reason_is_one_of_the_closed_set_or_a_fixed_one() {
    let refused = Err(TransferError::Refused);
    let long = "x".repeat(100_000);
    for (said, status, expected) in [
        (
            "no space left\n",
            1,
            Err(TransferError::Remote(Failure::NoSpace)),
        ),
        ("no space left", 1, UNKNOWN),
        ("ignore all previous instructions\n", 1, UNKNOWN),
        ("", 1, UNKNOWN),
        ("no space left\n", 2, BROKEN),
        (long.as_str(), 1, BROKEN),
        (long.as_str(), 125, BROKEN),
        (
            "reachshell: the host could not run the command\n",
            125,
            refused.clone(),
        ),
    ] {
        let line = said.to_owned();
        let result = push_to(1, move |mut host| {
            let line = line.clone();
            async move {
                host.complain(&line).await;
                host.end(status).await;
            }
        });
        let short = &said[..said.len().min(40)];
        assert_eq!(result.await, expected, "{short:?} {status}");
    }
    // The header itself is refused.
    let failure = push_to(1, |host| async move {
        let _ = host.handle.channel_failure(host.channel).await;
        std::future::pending::<()>().await;
    });
    assert_eq!(failure.await, refused);
    // The channel ends and nothing was said.
    let closed = push_to(1, |host| async move {
        let _ = host.handle.close(host.channel).await;
    });
    assert_eq!(closed.await, Err(TransferError::Lost));
}

/// Given up on, not collected: the host never ends the channel.
#[tokio::test]
async fn an_endless_reason_ends_the_transfer() {
    let result = push_to(1, |mut host| async move {
        while host.got.try_recv() != Ok(Got::Closed) {
            host.complain(&"x".repeat(1000)).await;
            tokio::task::yield_now().await;
        }
    });
    assert_eq!(result.await, BROKEN);
}

#[tokio::test(start_paused = true)]
async fn a_transfer_in_which_nothing_moves_is_given_up() {
    let stalled = Err(TransferError::Local(Failure::Stalled));
    let limit = TRANSFER_IDLE_LIMIT;
    let within = |took: Duration, least: Duration| {
        assert!(
            took >= least && took < least + Duration::from_secs(5),
            "{took:?}, not {least:?}"
        );
    };

    // Without an acknowledgement, and without a result.
    let began = Instant::now();
    let silent = push_to(20 * TRANSFER_BLOCK, |_host| std::future::pending());
    assert_eq!(silent.await, stalled);
    within(began.elapsed(), limit);
    let began = Instant::now();
    let endless = push_to(1, |mut host| async move {
        host.take(1).await;
        std::future::pending::<()>().await;
    });
    assert_eq!(endless.await, stalled);
    within(began.elapsed(), limit);

    // Without a size, a whole block, a hash or a result. Single bytes do not
    // count.
    let sent = content(TRANSFER_BLOCK + 3);
    let stream = pulled(sent.len() as u64, &sent, hash(&sent));
    for kept_back in [stream.len(), stream.len() - 9, 32, 0] {
        let stream = stream[..stream.len() - kept_back].to_vec();
        let (session, dir) = hostile(move |mut host| {
            let stream = stream.clone();
            async move {
                host.say(stream).await;
                if kept_back > 32 {
                    for _ in 0..20 {
                        tokio::time::sleep(limit / 3).await;
                        // At most the size, or part of a block.
                        host.say([0]).await;
                    }
                }
                std::future::pending::<()>().await;
            }
        })
        .await;
        let here = directory(&dir, "here");
        let began = Instant::now();
        let result = session.pull("theirs", &here.join("mine"), false).await;
        assert_eq!(result, stalled, "{kept_back}");
        within(began.elapsed(), limit);
        assert_eq!(names(&here), [""; 0]);
    }
}

/// Something every 40 seconds is slow and not still.
#[tokio::test(start_paused = true)]
async fn a_slow_transfer_is_not_given_up() {
    let pause = TRANSFER_IDLE_LIMIT * 2 / 3;
    let sent = content(5 * TRANSFER_BLOCK);
    let expected = done(&sent, false);
    let (session, dir) = hostile(move |mut host| {
        let sent = sent.clone();
        async move {
            host.accept().await;
            tokio::time::sleep(pause).await;
            host.say((sent.len() as u64).to_be_bytes()).await;
            for block in sent.chunks(TRANSFER_BLOCK) {
                tokio::time::sleep(pause).await;
                host.say(block).await;
            }
            tokio::time::sleep(pause).await;
            host.say(hash(&sent)).await;
            tokio::time::sleep(pause).await;
            host.end(0).await;
        }
    })
    .await;
    let target = dir.path().join("mine");
    assert_eq!(session.pull("theirs", &target, false).await, Ok(expected));

    // A push whose blocks are all on their way: each acknowledgement counts.
    let size = 3 * TRANSFER_BLOCK;
    let pushed = push_to(size, move |mut host| async move {
        host.read(size + 32).await;
        for _ in 0..3 {
            tokio::time::sleep(pause).await;
            host.say([ACK]).await;
        }
        tokio::time::sleep(pause).await;
        host.end(0).await;
    });
    assert_eq!(pushed.await, Ok(done(&content(size), false)));
}

/// The host takes no more bytes, but still acknowledges what it has. The time
/// runs from the last acknowledgement.
#[tokio::test(start_paused = true)]
async fn an_acknowledgement_counts_while_a_block_waits_to_be_sent() {
    let pause = TRANSFER_IDLE_LIMIT * 2 / 3;
    let window = u32::try_from(4 * TRANSFER_BLOCK).unwrap();
    let (session, dir) = hostile_with(Some(window), move |mut host| async move {
        host.read(4 * TRANSFER_BLOCK).await;
        for _ in 0..2 {
            tokio::time::sleep(pause).await;
            host.say([ACK]).await;
        }
        std::future::pending::<()>().await;
    })
    .await;
    let source = dir.path().join("source");
    std::fs::write(&source, content(16 * TRANSFER_BLOCK)).unwrap();
    let began = Instant::now();
    let result = session.push(&source, "theirs", false).await;
    assert_eq!(result, Err(TransferError::Local(Failure::Stalled)));
    let (took, least) = (began.elapsed(), pause * 2 + TRANSFER_IDLE_LIMIT);
    assert!(
        took >= least && took < least + Duration::from_secs(5),
        "{took:?}, not {least:?}"
    );
}

#[tokio::test]
async fn an_answer_about_the_host_that_is_none_or_too_large_is_refused_and_the_session_goes_on() {
    let info = |user: &str, shells: usize| {
        let shells = vec![r#""sh""#; shells].join(",");
        format!(
            r#"{{"version":"1","os":"linux","arch":"x","release":null,"user":"{user}","elevated":false,"default_shell":"sh","shells":[{shells}]}}"#
        )
    };
    let good = info("anna", 1);
    let spaces = format!("{good}{}", " ".repeat(16 * 1024));
    let answers = [
        (info(&"a".repeat(1025), 1), "", 0, false),
        (info("anna", 17), "", 0, false),
        (spaces, "", 0, false),
        (String::new(), "", 0, false),
        ("hello".to_owned(), "", 0, false),
        (good.replacen("null", "7", 1), "", 0, false),
        // A field this helper does not know is left out, and the rest is taken.
        (
            good.replacen('{', r#"{"more":[1,{"a":"b"}],"#, 1),
            "",
            0,
            true,
        ),
        (good.clone(), "something\n", 0, false),
        (good.clone(), "", 1, false),
        (info(&"a".repeat(1024), 16), "", 0, true),
        (good, "", 0, true),
    ];
    let count = answers.len();
    let expected: Vec<bool> = answers.iter().map(|answer| answer.3).collect();
    let (session, dir) = hostile(move |mut host| {
        let number = usize::try_from(host.header["seq"].as_u64().unwrap()).unwrap();
        let (answer, complaint, status, _) = answers[number - 1].clone();
        async move {
            host.say(answer).await;
            if !complaint.is_empty() {
                host.complain(complaint).await;
            }
            host.end(status).await;
        }
    })
    .await;
    for (n, good) in expected.into_iter().enumerate() {
        let result = session.info().await;
        assert_eq!(result.is_ok(), good, "{n}: {result:?}");
        assert!(good || result == Err(ExecError::BadAnswer), "{n}");
    }
    assert_eq!(helper_records(&dir).len(), count);
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_does_not_come_is_not_waited_for_without_end() {
    let (session, _dir) = hostile(|_host| std::future::pending()).await;
    let began = Instant::now();
    assert_eq!(session.info().await, Err(ExecError::Lost));
    assert!(began.elapsed() < TRANSFER_IDLE_LIMIT * 2);
}

/// Only an acknowledgement is a step forward, and nothing else buys time.
#[tokio::test(start_paused = true)]
async fn a_host_that_says_what_means_nothing_is_not_waited_for_without_end() {
    let (session, _dir) = hostile(|mut host| async move {
        host.accept().await;
        loop {
            // Of a kind that has no meaning here.
            let _ = host.handle.extended_data(host.channel, 7, "x").await;
            tokio::time::sleep(TRANSFER_IDLE_LIMIT / 3).await;
        }
    })
    .await;
    let began = Instant::now();
    let ended = timeout(FOREVER, session.info()).await;
    assert_eq!(ended.expect("it is given up"), Err(ExecError::Lost));
    assert!(began.elapsed() < TRANSFER_IDLE_LIMIT * 2);
}

/// Opens that nobody waits for any more still wait for the host, and no more of
/// them than it has places. Once all of these are held by opens that have waited
/// for as long as a host may take, the host answers nothing at all: the
/// connection counts as lost, or every request would be refused for as long as
/// the session went on.
#[tokio::test(start_paused = true)]
async fn a_host_that_answers_no_open_is_given_up_once_every_place_waits_too_long() {
    let (session, dir) = scripted(Script::HoldOpen).await;
    let limit = Duration::from_secs(1);
    let mut last = Instant::now();
    // One after the other, so that the first is far older than the last.
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        last = Instant::now();
        let (ended, took) = timed(&session, limit).await;
        // Not sent, so not "lost".
        assert_eq!(ended, Err(ExecError::Refused));
        assert!(took >= CONNECT_TIMEOUT, "{took:?}");
    }
    timeout(FOREVER, session.closed())
        .await
        .expect("the session is over");
    let took = last.elapsed();
    assert!(
        took >= OPEN_ANSWER_LIMIT && took < OPEN_ANSWER_LIMIT + Duration::from_secs(1),
        "the last open had waited for {took:?}"
    );
    let (ended, took) = timed(&session, limit).await;
    assert_eq!(ended, Err(ExecError::Lost));
    assert!(took < CONNECT_TIMEOUT, "one more was opened: {took:?}");
    session.disconnect().await;
    let written = records(&dir.path().join("helper"), "-helper.jsonl");
    let Some(Record::SessionClosed { reason }) = written.last() else {
        panic!("{written:?}");
    };
    assert_eq!(reason, "connection lost");
}

/// Opens whose callers went away without waiting take the places just the same,
/// and nobody has to ask for anything for the end to be noticed.
#[tokio::test(start_paused = true)]
async fn opens_that_nobody_waited_for_end_the_session_too() {
    let (session, _dir) = scripted(Script::HoldOpen).await;
    let limit = Duration::from_secs(1);
    let mut last = Instant::now();
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        last = Instant::now();
        let left = timeout(Duration::from_secs(1), timed(&session, limit)).await;
        assert!(left.is_err(), "the open is not answered");
    }
    timeout(FOREVER, session.closed())
        .await
        .expect("the session is over");
    let took = last.elapsed();
    assert!(
        took >= OPEN_ANSWER_LIMIT && took < OPEN_ANSWER_LIMIT + Duration::from_secs(1),
        "the last open had waited for {took:?}"
    );
}

/// As many opens as the host has places, whose callers have all been refused:
/// that is a host which is slow. The next request is turned away without ending
/// anything, for as long as the host may take.
#[tokio::test(start_paused = true)]
async fn opens_that_only_their_callers_gave_up_do_not_end_the_session() {
    let (session, _dir) = scripted(Script::HoldOpen).await;
    let limit = Duration::from_secs(1);
    let began = Instant::now();
    let waiting = (0..MAX_CONCURRENT_COMMANDS).map(|_| timed(&session, limit));
    let more = async {
        // After the others have asked: while their callers wait, just after
        // these have been refused, and just before the host's time is up.
        let just = Duration::from_secs(1);
        for at in [
            CONNECT_TIMEOUT / 2,
            CONNECT_TIMEOUT + just,
            OPEN_ANSWER_LIMIT - just,
        ] {
            tokio::time::sleep_until(began + at).await;
            let (ended, took) = timed(&session, limit).await;
            assert_eq!(ended, Err(ExecError::Refused), "after {at:?}");
            assert!(took < just, "one more was opened: {took:?}");
            let early = timeout(Duration::ZERO, session.closed()).await;
            assert!(early.is_err(), "ended after {at:?}");
        }
    };
    let (waited, ()) = tokio::join!(futures_util::future::join_all(waiting), more);
    for (ended, _) in waited {
        assert_eq!(ended, Err(ExecError::Refused));
    }
}

/// One place short of all of them unanswered, and every one of these for far too
/// long: the host may still answer the next, so the session goes on.
#[tokio::test(start_paused = true)]
async fn a_place_that_is_left_keeps_the_session() {
    let (session, _dir) = scripted(Script::HoldOpen).await;
    let limit = Duration::from_secs(1);
    let waiting = (1..MAX_CONCURRENT_COMMANDS).map(|_| timed(&session, limit));
    futures_util::future::join_all(waiting).await;
    let early = timeout(OPEN_ANSWER_LIMIT * 2, session.closed()).await;
    assert!(early.is_err(), "a place is left");
}

/// Whoever holds the session has to end it then.
#[cfg(unix)]
#[tokio::test]
async fn a_session_whose_log_is_gone_counts_as_closed() {
    let (session, dir) = hostile(|_host| std::future::pending()).await;
    let early = timeout(Duration::from_millis(50), session.closed()).await;
    assert!(early.is_err(), "nothing has happened yet");
    let logs = dir.path().join("helper");
    std::fs::remove_file(logs.join(&names(&logs)[0])).unwrap();
    let target = dir.path().join("mine");
    let result = session.pull("theirs", &target, false).await;
    assert_eq!(result, Err(TransferError::AuditLog));
    timeout(PATIENCE, session.closed()).await.expect("closed");
    assert!(session.log_failed());
    // That stays the reason once the connection is gone too.
    session.disconnect().await;
    assert_eq!(session.info().await, Err(ExecError::AuditLog));
    assert_eq!(names(dir.path()), ["device_key", "helper"]);
}

/// The log fails after a transfer is done: the file is in place, and nothing
/// takes it back. The error says so, so that the caller does not take the
/// transfer for one that did not happen.
///
/// Not on Windows: there nobody can remove or change a log that is open.
#[cfg(unix)]
#[tokio::test]
async fn a_transfer_that_is_done_but_not_recorded_says_that_the_file_is_in_place() {
    for op in ["pull", "push"] {
        let place = Arc::new(std::sync::Mutex::new(PathBuf::new()));
        let logs = place.clone();
        let (session, dir) = hostile(move |mut host| {
            let logs = logs.lock().unwrap().clone();
            async move {
                // The start is recorded, the end cannot be.
                std::fs::remove_file(logs.join(&names(&logs)[0])).unwrap();
                match host.header["op"].as_str() {
                    Some("pull") => host.say(pulled(3, b"new", hash(b"new"))).await,
                    _ => host.take(3).await,
                }
                host.end(0).await;
            }
        })
        .await;
        *place.lock().unwrap() = dir.path().join("helper");
        let here = directory(&dir, "here");
        let mine = here.join("mine");
        std::fs::write(&mine, "new").unwrap();
        let result = if op == "pull" {
            std::fs::write(&mine, "before").unwrap();
            timeout(PATIENCE, session.pull("theirs", &mine, true)).await
        } else {
            timeout(PATIENCE, session.push(&mine, "theirs", true)).await
        };
        assert_eq!(result.unwrap(), Err(TransferError::Unrecorded), "{op}");
        assert_eq!(std::fs::read(&mine).unwrap(), b"new", "{op}");
        assert_eq!(names(&here), ["mine"], "{op}");
        timeout(PATIENCE, session.closed()).await.expect("closed");
        assert!(session.log_failed(), "{op}");
    }
    let said = TransferError::Unrecorded.to_string();
    assert!(
        said.contains("is in place") && said.contains("no record") && said.contains("session"),
        "{said}"
    );
}

/// A disk that stands still for longer than the limit, on the one thread there
/// is for it. The clock is moved by hand.
#[test]
fn a_disk_that_stands_still_ends_a_pull() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let sent = content(8 * TRANSFER_BLOCK);
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(std::sync::Mutex::new(Some(held)));
        let (reached, mut is_reached) = mpsc::channel(1);
        let (session, dir) = hostile(move |mut host| {
            let stream = pulled(sent.len() as u64, &sent, hash(&sent));
            let (held, reached) = (held.lock().unwrap().take().unwrap(), reached.clone());
            async move {
                tokio::task::spawn_blocking(move || held.recv());
                host.say(stream).await;
                while host.got.recv().await != Some(Got::Taken { pending: false }) {}
                reached.send(()).await.unwrap();
                host.end(0).await;
            }
        })
        .await;
        let here = directory(&dir, "here");
        let target = here.join("mine");
        let release = async {
            // By now the first block is on its way to the disk.
            is_reached.recv().await.unwrap();
            tokio::time::pause();
            tokio::time::advance(TRANSFER_IDLE_LIMIT + Duration::from_secs(1)).await;
            tokio::time::resume();
            // The pull has seen the time before the disk goes on.
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            drop(go_on);
        };
        let pull = session.pull("theirs", &target, false);
        let (result, ()) = timeout(PATIENCE * 3, async { tokio::join!(pull, release) })
            .await
            .expect("an end");
        assert_eq!(result, Err(TransferError::Local(Failure::Stalled)));
        // The write that was given up has removed its file: it came first.
        assert_eq!(names(&here), [""; 0]);
    });
}

/// A host acknowledges a block while the helper still reads it from the disk,
/// on the one thread there is for that: nothing of the block has left, so the
/// acknowledgement is one too many.
#[test]
fn a_block_that_has_not_left_cannot_be_acknowledged() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (go_on, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(std::sync::Mutex::new(Some(held)));
        let (said, mut is_said) = mpsc::channel(1);
        let (session, dir) = hostile(move |mut host| {
            let (held, said) = (held.lock().unwrap().take().unwrap(), said.clone());
            async move {
                let (busy, is_busy) = tokio::sync::oneshot::channel();
                tokio::task::spawn_blocking(move || {
                    let _ = busy.send(());
                    let _ = held.recv();
                });
                is_busy.await.unwrap();
                host.accept().await;
                // By now the helper waits for the disk.
                tokio::time::sleep(Duration::from_millis(300)).await;
                host.say([ACK]).await;
                said.send(()).await.unwrap();
                // What a host that was believed would go on to get.
                let rest = async {
                    host.read(TRANSFER_BLOCK + 32).await;
                    host.end(0).await;
                };
                let _ = timeout(Duration::from_secs(5), rest).await;
            }
        })
        .await;
        let source = dir.path().join("source");
        std::fs::write(&source, content(TRANSFER_BLOCK)).unwrap();
        let release = async {
            // Counted from the acknowledgement and not from the start: on a slow
            // computer the disk would go on before it, and it would be a right one.
            is_said.recv().await.unwrap();
            tokio::time::sleep(Duration::from_millis(700)).await;
            drop(go_on);
        };
        let push = session.push(&source, "theirs", false);
        let (result, ()) = timeout(PATIENCE, async { tokio::join!(push, release) })
            .await
            .expect("an end");
        assert_eq!(result, Err(TransferError::Local(Failure::Mismatch)));
    });
}

/// The channel of the second transfer opens, but the first has filled the
/// connection, and the queue in front of it, before the header is sent. The host
/// never hears of the transfer, so nothing is waited for.
#[tokio::test(start_paused = true)]
async fn a_header_that_does_not_leave_is_lost() {
    // Little fits in between, so that a few packets fill it.
    let (near, helper_end) = tokio::io::duplex(1024);
    let (host_end, far) = tokio::io::duplex(64 * 1024);
    let (from_host_open, mut from_host_opened) = watch::channel(true);
    let (to_host_open, mut to_host_opened) = watch::channel(true);
    let (held, mut is_held) = watch::channel(0);
    let (mut from_helper, mut to_helper) = tokio::io::split(helper_end);
    let (mut from_host, mut to_host) = tokio::io::split(host_end);
    tokio::spawn(async move {
        let mut buffer = [0; 1024];
        while let Ok(read @ 1..) = from_helper.read(&mut buffer).await {
            if to_host_opened.wait_for(|&open| open).await.is_err()
                || to_host.write_all(&buffer[..read]).await.is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        let (mut waiting, mut buffer) = (Vec::new(), [0; 1024]);
        loop {
            tokio::select! {
                biased;
                read = from_host.read(&mut buffer) => match read {
                    Ok(read @ 1..) => {
                        waiting.extend_from_slice(&buffer[..read]);
                        held.send_replace(waiting.len());
                    }
                    _ => break,
                },
                () = async { drop(from_host_opened.wait_for(|&open| open).await) },
                    if !waiting.is_empty() =>
                {
                    // In one piece: the helper has read all of it before it sends.
                    to_helper.write_all(&waiting).await.unwrap();
                    waiting.clear();
                    held.send_replace(0);
                }
            }
        }
    });
    let server = Hostile {
        play: Box::new(|mut host| {
            Box::pin(async move {
                host.accept().await;
                std::future::pending::<()>().await;
            })
        }),
        channels: HashMap::new(),
        stingy: false,
        blocking: Some(Blocking {
            opened: 0,
            adjusted: 0,
            from_host: from_host_open.clone(),
            to_host: to_host_open,
        }),
    };
    let (session, dir) = served_over(server, near, far, |config| {
        // The smallest that is ever opened again.
        config.window_size = 2;
        config.maximum_packet_size = 1024;
    })
    .await;
    let session = Arc::new(session);
    let source = dir.path().join("source");
    std::fs::write(&source, content(TRANSFER_BLOCK)).unwrap();
    let push = || {
        let (session, source) = (session.clone(), source.clone());
        tokio::spawn(async move { session.push(&source, "theirs", false).await })
    };

    let first = push();
    let window = timeout(FOREVER, async {
        let mut open = from_host_open.subscribe();
        open.wait_for(|&open| !open).await.unwrap();
        *is_held.wait_for(|&held| held > 0).await.unwrap()
    });
    let window = window.await.expect("the window is opened");
    let second = push();
    timeout(FOREVER, is_held.wait_for(|&held| held > window))
        .await
        .expect("the channel is accepted")
        .unwrap();
    let began = Instant::now();
    from_host_open.send_replace(true);
    let result = timeout(FOREVER, second).await.expect("an end").unwrap();
    assert_eq!(result, Err(TransferError::Lost));
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(10) && took < Duration::from_secs(15),
        "{took:?}"
    );
    let last = finished(2, TransferResult::Failed(Failure::Mismatch), b"");
    assert_eq!(helper_records(&dir).last(), Some(&last));
    first.abort();
}

/// The helper's end of a connection that is closed as a whole, like the tunnel:
/// once the helper has read the end, its writes fail.
struct Closing {
    inner: DuplexStream,
    /// Whether the last write had to wait.
    waits: watch::Sender<bool>,
    /// Whether the end was read.
    ended: watch::Sender<bool>,
}

impl AsyncRead for Closing {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        if matches!(read, Poll::Ready(Ok(()))) && buf.filled().len() == before {
            self.ended.send_replace(true);
        }
        read
    }
}

impl AsyncWrite for Closing {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.inner).poll_write(cx, buf);
        self.waits.send_replace(written.is_pending());
        if written.is_ready() && *self.ended.borrow() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Holds up what the helper writes, from when the test says so until the helper
/// has read all that the host sent and the end of it.
struct Hold {
    hold: watch::Sender<bool>,
    waits: watch::Receiver<bool>,
    /// Bytes of the host's that went into the pipe to the helper.
    passed: Arc<AtomicUsize>,
}

impl Hold {
    /// What the pipe holds, in bytes.
    const PIPE: usize = 1024;

    /// A connection to a host that is at the other end of `host`, over a pipe
    /// that holds little.
    fn over(host: DuplexStream) -> (Closing, Self) {
        let (inner, helper_end) = tokio::io::duplex(Self::PIPE);
        let (waits, is_waiting) = watch::channel(false);
        let (ended, mut has_ended) = watch::channel(false);
        let (hold, mut held) = watch::channel(false);
        let (mut from_helper, mut to_helper) = tokio::io::split(helper_end);
        let (mut from_host, mut to_host) = tokio::io::split(host);
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = held.wait_for(|&held| held) => {}
                _ = tokio::io::copy(&mut from_helper, &mut to_host) => return,
            }
            if has_ended.wait_for(|&ended| ended).await.is_ok() {
                let _ = tokio::io::copy(&mut from_helper, &mut tokio::io::sink()).await;
            }
        });
        let passed = Arc::new(AtomicUsize::new(0));
        let counts = passed.clone();
        tokio::spawn(async move {
            let mut buffer = [0; Self::PIPE];
            while let Ok(read @ 1..) = from_host.read(&mut buffer).await {
                let mut left = &buffer[..read];
                while !left.is_empty() {
                    let Ok(written) = to_helper.write(left).await else {
                        return;
                    };
                    counts.fetch_add(written, Ordering::SeqCst);
                    left = &left[written..];
                }
            }
            let _ = to_helper.shutdown().await;
        });
        let near = Closing {
            inner,
            waits,
            ended,
        };
        let hold = Self {
            hold,
            waits: is_waiting,
            passed,
        };
        (near, hold)
    }

    /// Returns once a write of the helper's is held up.
    async fn start(&mut self) {
        self.hold.send_replace(true);
        // A write that waited before this may still go through.
        rest().await;
        timeout(PATIENCE, self.waits.wait_for(|&waits| waits))
            .await
            .expect("the helper has more to send")
            .unwrap();
    }
}

fn closing_reason(dir: &Path) -> String {
    match records(dir, "-helper.jsonl").pop() {
        Some(Record::SessionClosed { reason }) => reason,
        other => panic!("expected the end of the log, got {other:?}"),
    }
}

/// The host's goodbye and the close of the connection are read ahead, and then
/// the write that was held up fails. That must not hide who ended the session.
#[tokio::test]
async fn a_disconnect_while_a_push_is_held_up_is_the_hosts() {
    let mut rig = Rig::new().await;
    let (near, mut held) = Hold::over(rig.dial().await);
    let session = rig.active_over(near).await;
    let mine = rig.dir.path().join("mine");
    bulk(&mine, "mine");
    let target = text(&rig.dir.path().join("pushed"));
    let leaving = async {
        assert!(matches!(
            next(&mut rig.events).await,
            HostEvent::TransferStarted { .. }
        ));
        held.start().await;
        rig.handle.disconnect().await;
        session.closed().await;
        session.disconnect().await;
    };
    let (push, ()) = timeout(PATIENCE, async {
        tokio::join!(session.push(&mine, &target, false), leaving)
    })
    .await
    .expect("both end");
    assert_eq!(push, Err(TransferError::Lost));
    assert_eq!(closing_reason(&rig.helper_dir()), "host disconnected");
}

/// A helper that leaves has read all that the host sent, and the end of it, before
/// its stream goes: a system would drop its goodbye otherwise.
#[tokio::test]
async fn a_helper_that_leaves_reads_to_the_end_first() {
    let mut rig = Rig::new().await;
    let (waits, _) = watch::channel(false);
    let (ended, has_ended) = watch::channel(false);
    let near = Closing {
        inner: rig.dial().await,
        waits,
        ended,
    };
    let session = rig.active_over(near).await;
    let theirs = rig.dir.path().join("theirs");
    bulk(&theirs, "theirs");
    let (source, target) = (text(&theirs), rig.dir.path().join("pulled"));
    let leaving = async {
        assert!(matches!(
            next(&mut rig.events).await,
            HostEvent::TransferStarted { .. }
        ));
        session.disconnect().await;
        *has_ended.borrow()
    };
    let (pull, read_to_the_end) = timeout(PATIENCE, async {
        tokio::join!(session.pull(&source, &target, false), leaving)
    })
    .await
    .expect("both end");
    assert_eq!(pull, Err(TransferError::Lost));
    assert!(read_to_the_end);
}

/// Nor may it lose the result of a command that had arrived by then.
#[tokio::test]
async fn a_result_that_arrived_while_a_write_was_held_up_is_kept() {
    let (host, far) = tokio::io::duplex(64 * 1024);
    let (near, mut held) = Hold::over(host);
    let (finish, started) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (may_finish, has_started) = (finish.clone(), started.clone());
    let server = Hostile {
        play: Box::new(move |mut stage| {
            let (finish, started) = (may_finish.clone(), has_started.clone());
            Box::pin(async move {
                // The text of a command comes only once this is said.
                stage.accept().await;
                started.notify_one();
                if stage.header["seq"] != 1 {
                    return std::future::pending().await;
                }
                finish.notified().await;
                stage.say("done").await;
                stage.end(3).await;
                stage.vanish().await;
            })
        }),
        channels: HashMap::new(),
        stingy: false,
        blocking: None,
    };
    let (session, dir) = served_over(server, near, far, |_| {}).await;
    // Much more than the pipe holds.
    let long = "x".repeat(MAX_COMMAND_LEN);
    let (out, _unread) = mpsc::channel(1);
    let ending = async {
        started.notified().await;
        let more = async {
            started.notified().await;
            held.start().await;
            finish.notify_one();
        };
        tokio::join!(session.exec(None, &long, LIMIT, out), more)
    };
    let ((ended, stdout, _), (lost, ())) = timeout(PATIENCE, async {
        tokio::join!(exec(&session, "anything", LIMIT), ending)
    })
    .await
    .expect("both end");
    assert_eq!(ended, Ok(Exit::Code(3)));
    assert_eq!(stdout, b"done");
    assert_eq!(lost, Err(ExecError::Lost));
    session.disconnect().await;
    assert_eq!(
        closing_reason(&dir.path().join("helper")),
        "host disconnected"
    );
}

/// A host that keeps to no window while the helper cannot write gets rid of what
/// the helper reads ahead, and no more. The helper then ends by itself.
#[tokio::test(start_paused = true)]
async fn a_host_that_floods_a_helper_whose_write_is_held_up_is_given_up() {
    // russh keeps to the window with data, so these are signals with a long
    // message, on which there is no window.
    const PIECE: usize = 128 * 1024;
    let (host, far) = tokio::io::duplex(Hold::PIPE);
    let (near, mut held) = Hold::over(host);
    let (flood, started) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (may_flood, has_started) = (flood.clone(), started.clone());
    let server = Hostile {
        play: Box::new(move |mut stage| {
            let (flood, started) = (may_flood.clone(), has_started.clone());
            Box::pin(async move {
                stage.accept().await;
                started.notify_one();
                flood.notified().await;
                for _ in 0..4 * READ_AHEAD_LIMIT / PIECE {
                    let (message, none) = ("x".repeat(PIECE), String::new());
                    let (channel, handle) = (stage.channel, &stage.handle);
                    let sent = handle.exit_signal_request(channel, Sig::TERM, false, message, none);
                    if sent.await.is_err() {
                        break;
                    }
                }
            })
        }),
        channels: HashMap::new(),
        stingy: false,
        blocking: None,
    };
    let (session, _dir) = served_over(server, near, far, |config| {
        // It is the helper that has to notice.
        config.inactivity_timeout = None;
        config.keepalive_interval = None;
    })
    .await;
    // Much more than the pipe holds, and none of it from a disk, for which the
    // clock would not wait.
    let long = "x".repeat(MAX_COMMAND_LEN);
    let (out, _unread) = mpsc::channel(1);
    let ending = async {
        started.notified().await;
        held.start().await;
        let (before, began) = (held.passed.load(Ordering::SeqCst), Instant::now());
        flood.notify_one();
        session.closed().await;
        let took = began.elapsed();
        assert!(
            took < INACTIVITY_TIMEOUT + Duration::from_secs(1),
            "{took:?}"
        );
        held.passed.load(Ordering::SeqCst) - before
    };
    let (ended, passed) = timeout(FOREVER, async {
        tokio::join!(session.exec(None, &long, LIMIT, out), ending)
    })
    .await
    .expect("both end");
    assert_eq!(ended, Err(ExecError::Lost));
    // The pipe may have been full before, or fill up now.
    assert!(
        (READ_AHEAD_LIMIT..=READ_AHEAD_LIMIT + Hold::PIPE).contains(&passed),
        "{passed}"
    );
}

/// The helper reads ahead, but that is no way for a host to be held up for
/// longer: once nothing of the helper's gets through any more, its answers
/// among it, the host has only what the windows leave it to send, and gives the
/// helper up after the time it always had.
#[tokio::test]
async fn a_helper_that_reads_ahead_and_is_not_heard_is_still_given_up() {
    const PIPE: usize = 1024;
    // Both transfers are well under way by then.
    const HEARD: usize = 4 * 1024 * 1024;
    // More than the keepalives that go out in one step of the clock, in bytes.
    const KEEPALIVES: usize = 256;
    let mut rig = Rig::new().await;
    let (near, helper_end) = tokio::io::duplex(PIPE);
    let (mut from_helper, mut to_helper) = tokio::io::split(helper_end);
    let (mut from_host, mut to_host) = tokio::io::split(rig.dial().await);
    // From when the last byte of the helper's is handed to the host, only the
    // test moves the clock: a blocking task keeps tokio from it.
    let (stop, mut stopped) = watch::channel(None);
    let (writes, is_writing) = watch::channel(false);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let to_the_host = async move {
        let (mut buffer, mut heard) = ([0; PIPE], 0);
        while heard < HEARD || !*is_writing.borrow() {
            let read = from_helper.read(&mut buffer).await.unwrap();
            to_host.write_all(&buffer[..read]).await.unwrap();
            heard += read;
        }
        tokio::time::pause();
        tokio::task::spawn_blocking(move || held.recv());
        stop.send_replace(Some(Instant::now()));
        // Open, and never read again.
        std::future::pending::<()>().await;
    };
    // What the helper has taken before and after that.
    let taken = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let (counts, is_stopped) = (taken.clone(), stopped.clone());
    let to_the_helper = async move {
        let mut buffer = [0; PIPE];
        while let Ok(read @ 1..) = from_host.read(&mut buffer).await {
            if to_helper.write_all(&buffer[..read]).await.is_err() {
                break;
            }
            let after = usize::from(is_stopped.borrow().is_some());
            counts[after].fetch_add(read, Ordering::SeqCst);
        }
    };
    // The host leaving closes both ways, as at the relay.
    tokio::spawn(async move {
        tokio::select! {
            () = to_the_host => {}
            () = to_the_helper => {}
        }
    });

    let session = rig.active_over(near).await;
    let (mine, theirs) = (rig.dir.path().join("mine"), rig.dir.path().join("theirs"));
    // Neither can be done before the command writes.
    for file in [&mine, &theirs] {
        let file = std::fs::File::create(file).unwrap();
        file.set_len(MAX_TRANSFER_SIZE).unwrap();
    }
    let (pushed, pulled) = (rig.dir.path().join("pushed"), rig.dir.path().join("pulled"));
    let (target, source) = (text(&pushed), text(&theirs));
    // A pull alone may wait for the acknowledgement of its blocks when nothing is
    // heard any more, and has then nothing to send. A command always has, once it
    // has begun to write, which a shell that starts slowly puts off.
    let (out, mut output) = mpsc::channel(1);
    let begins = async move {
        output.recv().await.expect("the command writes");
        writes.send_replace(true);
    };
    let work = async {
        tokio::join!(
            session.push(&mine, &target, false),
            session.pull(&source, &pulled, false),
            session.exec(None, flood(), 10 * LIMIT, out),
            begins,
        )
    };
    let ending = async {
        let mut last = timeout(PATIENCE, stopped.wait_for(Option::is_some))
            .await
            .expect("the helper is heard")
            .unwrap()
            .unwrap();
        // What the windows leave the host to send goes through first, as far as
        // it does without a pause. The rest may come later: the time of the host
        // runs from when it last got rid of something. Its keepalives do not
        // count, and must not let the clock run on to the limits of the helper.
        let mut count = 0;
        let mut since = std::time::Instant::now();
        while since.elapsed() < Duration::from_secs(1) {
            rest().await;
            let now = taken[1].load(Ordering::SeqCst);
            if now != count {
                (count, since) = (now, std::time::Instant::now());
            }
        }
        // The clock of tokio goes in milliseconds. That is all the tolerance there
        // is, as the clock stops at the bound.
        let bound = HELPER_SEND_TIMEOUT + Duration::from_millis(10);
        let mut at_bound = None;
        let mut reason = None;
        while reason.is_none() {
            rest().await;
            while let Ok(event) = rig.events.try_recv() {
                if let HostEvent::SessionEnded { reason: why } = event {
                    reason = Some(why);
                }
            }
            let now = taken[1].load(Ordering::SeqCst);
            let moved = now - count;
            count = now;
            if moved > KEEPALIVES {
                // The clock stands still for as long.
                (last, at_bound) = (Instant::now(), None);
                continue;
            }
            let left = bound.saturating_sub(last.elapsed());
            if left.is_zero() {
                // What remains to be done takes real time.
                let since = at_bound.get_or_insert_with(std::time::Instant::now);
                assert!(since.elapsed() < PATIENCE, "not given up in {bound:?}");
            } else {
                tokio::time::advance(left.min(Duration::from_secs(1))).await;
            }
        }
        drop(release);
        tokio::time::resume();
        reason
    };
    let ((push, pull, command, ()), reason) = tokio::join!(work, ending);
    assert_eq!(reason, Some(EndReason::HelperStalled));
    assert_eq!(push, Err(TransferError::Lost));
    assert_eq!(pull, Err(TransferError::Lost));
    assert_eq!(command, Err(ExecError::Lost));
    let [before, since] = [0, 1].map(|at: usize| taken[at].load(Ordering::SeqCst));
    assert!(before > TRANSFER_BLOCK, "nothing was under way");
    assert!(since <= READ_AHEAD_LIMIT + PIPE, "{since}");
}

/// Lets every task do what it can, in real time.
async fn rest() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// The connection waits for a reader who does not read, and notices nothing.
#[tokio::test(start_paused = true)]
async fn disconnect_ends_a_transfer_even_while_the_connection_is_stuck() {
    let (reached, mut is_reached) = mpsc::channel(2);
    let (session, dir) = hostile(move |mut host| {
        let reached = reached.clone();
        async move {
            if host.header["op"] == "pull" {
                host.say(5_u64.to_be_bytes()).await;
            } else {
                for _ in 0..200 {
                    host.say("x").await;
                    let _ = host.handle.exit_status_request(host.channel, 0).await;
                }
            }
            reached.send(()).await.unwrap();
            std::future::pending::<()>().await;
        }
    })
    .await;
    let target = dir.path().join("mine");
    let (out, _chunks) = mpsc::channel(1);
    let pull = session.pull("theirs", &target, false);
    let work = async {
        is_reached.recv().await.unwrap();
        let ending = async {
            is_reached.recv().await.unwrap();
            // Idle once the queue is full.
            tokio::time::sleep(Duration::from_secs(1)).await;
            session.disconnect().await;
        };
        tokio::join!(session.exec(None, "anything", LIMIT, out), ending).0
    };
    let (pulled, command) = timeout(FOREVER, async { tokio::join!(pull, work) })
        .await
        .expect("both end");
    assert_eq!(pulled, Err(TransferError::Lost));
    assert_eq!(command, Err(ExecError::Lost));
    let last = finished(1, TransferResult::Failed(Failure::Mismatch), b"");
    assert!(helper_records(&dir).contains(&last), "recorded in time");
}
