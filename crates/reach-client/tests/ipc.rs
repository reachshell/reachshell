//! The session process and its local socket against the real host core over
//! in-memory streams, with the real shells of the system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::process::ExitCode;
use std::time::Duration;

use data_encoding::BASE64;
use futures_util::StreamExt;
use proptest::collection::vec;
use proptest::prelude::*;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State, decode, encode};
use reach_client::ipc::{IpcError, LocalSockets, Replies, validate_name};
use reach_client::{ConnectError, DaemonArgs, DaemonError, DeviceKey, Exit, TunnelError};
use reach_host::{
    Connector, ConnectorError, Decision, Host, HostConfig, HostEvent, HostEvents, HostHandle,
};
use reach_proto::code::VerificationCode;
use reach_proto::ids::RelayUrl;
use reach_proto::invite::Invite;
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_IPC_CONNECTIONS, MAX_IPC_MESSAGE};
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot};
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
        let code = code.expect("a code");
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::ApprovalRequested { .. }
        ));
        self.handle.decide(Decision::Pick(code)).await;
        assert_eq!(
            all(sockets, name, Request::Wait).await,
            vec![Reply::Approved]
        );
        assert!(matches!(
            next(&mut self.events).await,
            HostEvent::SessionActive
        ));
        daemon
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
        Request::Disconnect,
    ] {
        assert_eq!(decode(&encode(&request).unwrap()).unwrap(), request);
    }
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
}

#[test]
fn unknown_request_fields_are_refused() {
    for json in [
        r#"{"op":"status","extra":1}"#,
        r#"{"op":"wait","extra":1}"#,
        r#"{"op":"disconnect","extra":1}"#,
        r#"{"op":"exec","shell":null,"text":"x","timeout_secs":1,"extra":1}"#,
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
    rig.handle.decide(Decision::Pick(code)).await;
    assert_eq!(waiting.await.unwrap(), vec![Reply::Approved]);
    assert!(matches!(
        next(&mut rig.events).await,
        HostEvent::SessionActive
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
    rig.handle.decide(Decision::Pick(code)).await;
    assert_eq!(
        all(&sockets, "one", Request::Wait).await,
        vec![Reply::Approved]
    );
    stop.send(()).unwrap();
    while !matches!(next(&mut rig.events).await, HostEvent::SessionEnded { .. }) {}
    ended(daemon).await;
    none_listed(&sockets).await;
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
