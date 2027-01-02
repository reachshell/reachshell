//! The honest set-up: relay, host core, host person and helpers.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use reach_audit::Verified;
use reach_client::ipc::LocalSockets;
use reach_client::ipc::frame::{Reply, Request};
use reach_client::{
    ActiveSession, Chunk, DaemonArgs, DeviceKey, ExecError, Exit, PendingSession, open,
};
use reach_host::{
    Decision, EndReason, Host, HostConfig, HostEvent, HostEvents, HostHandle, SpendReason,
};
use reach_proto::code::VerificationCode;
use reach_proto::exec::AuthPassword;
use reach_proto::ids::{AccessToken, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::relay::Role;
use reach_relay::{Admission, OpenAdmission, Relay, RelayLimits, TokenAdmission};
use reach_tunnel::{TunnelError, TunnelStream};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::timeout;

use crate::process;
use crate::raw_ssh::{AuthReply, RawSession, RawSsh};

/// Longest a test waits for anything before it counts as hung.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// How long the rig's relay holds a helper that finds no free host.
const PAIRING_GRACE: Duration = Duration::from_millis(500);

/// What the rig's helpers call themselves.
pub const LABEL: &str = "anna@laptop";

/// The text for the native shell of this system.
pub fn native<T>(unix: T, powershell: T) -> T {
    if cfg!(windows) { powershell } else { unix }
}

/// Says that this system cannot do a part of a test, past the capture of the
/// test runner, which shows nothing of a test that passes.
pub fn skipped_in_part(why: &str) {
    let line = format!("SKIPPED in part: {why}\n");
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
}

/// The result of a future that must not take longer than [`PATIENCE`].
pub async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    timeout(PATIENCE, future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// A relay in this process on a port of the system's choice. Returns its URL.
pub async fn start_relay(token: Option<&str>) -> String {
    start_relay_to_kill(token).await.0
}

/// [`start_relay`], and what kills that relay: it then drops every connection
/// without a word to either side, as a relay does whose process is killed.
pub async fn start_relay_to_kill(token: Option<&str>) -> (String, AbortHandle) {
    start_relay_at("127.0.0.1:0", token).await
}

/// [`start_relay_to_kill`] at an address, for one that comes back.
pub async fn start_relay_at(address: &str, token: Option<&str>) -> (String, AbortHandle) {
    let admission: Arc<dyn Admission> = match token {
        Some(token) => Arc::new(TokenAdmission(AccessToken::parse(token).unwrap())),
        None => Arc::new(OpenAdmission),
    };
    start_relay_with(address, admission).await
}

/// [`start_relay_at`] with whoever decides there who may use it.
pub async fn start_relay_with(
    address: &str,
    admission: Arc<dyn Admission>,
) -> (String, AbortHandle) {
    let limits = RelayLimits {
        pairing_grace: PAIRING_GRACE,
        ..RelayLimits::default()
    };
    let relay = Relay::bind(address.parse().unwrap(), admission, limits)
        .await
        .unwrap();
    let url = format!("ws://{}", relay.local_addr());
    let running = tokio::spawn(relay.run(std::future::pending()));
    (url, running.abort_handle())
}

async fn tunnel_once(invite: &Invite) -> Result<TunnelStream, TunnelError> {
    within(
        "the relay",
        reach_tunnel::connect(
            &invite.relay,
            invite.access_token.as_ref(),
            &invite.session_id,
            Role::Helper,
        ),
    )
    .await
}

/// A byte stream to the host of this invite; see [`Rig::tunnel`].
pub async fn tunnel(invite: &Invite) -> TunnelStream {
    within("a host at the relay", async {
        loop {
            match tunnel_once(invite).await {
                Ok(stream) => return stream,
                // The relay has already held the attempt for its grace.
                Err(TunnelError::NoHost) => {}
                Err(error) => panic!("no stream to the host: {error}"),
            }
        }
    })
    .await
}

/// The authentication password of an invite with `code`.
pub(crate) fn password(invite: &Invite, code: VerificationCode) -> String {
    AuthPassword {
        secret: OneTimeSecret::from_bytes(*invite.secret.expose()),
        code,
    }
    .encode()
    .to_string()
}

/// A host core at a relay, the person in front of it, and what its helpers
/// need.
pub struct Rig {
    pub handle: HostHandle,
    pub events: HostEvents,
    /// The invite as the host person would hand it over.
    pub invite_text: String,
    pub invite: Invite,
    /// Device keys and audit logs of this test.
    pub dir: TempDir,
    /// `Debug` of every event taken through the rig.
    pub seen: Vec<String>,
}

impl Rig {
    /// A relay and a host that has its invite out.
    pub async fn start() -> Self {
        let relay = start_relay(None).await;
        Self::at(&relay, None).await
    }

    /// A host at the relay under `url`, which may be a hostile one.
    pub async fn at(url: &str, token: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = HostConfig {
            relay: RelayUrl::parse(url).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
            audit_dir: dir.path().join("host"),
            command_files: Some(dir.path().join("command_files")),
        };
        let (handle, mut events) = Host::start(config).await.unwrap();
        let first = within("the relay's name", events.recv()).await;
        assert!(
            matches!(first, Some(HostEvent::RelayConnecting { .. })),
            "{first:?}"
        );
        let invite_text = match within("the invite", events.recv()).await {
            Some(HostEvent::InviteReady { invite, .. }) => invite.to_string(),
            other => panic!("expected the invite, got {other:?}"),
        };
        let invite = Invite::decode(&invite_text).unwrap();
        Self {
            handle,
            events,
            invite_text,
            invite,
            dir,
            seen: Vec::new(),
        }
    }

    pub fn host_logs(&self) -> PathBuf {
        self.dir.path().join("host")
    }

    pub fn helper_logs(&self) -> PathBuf {
        self.dir.path().join("helper")
    }

    pub fn secret(&self) -> [u8; 32] {
        *self.invite.secret.expose()
    }

    /// The device key of the helper `name`, made on first use.
    pub fn key(&self, name: &str) -> DeviceKey {
        DeviceKey::load_or_create(&self.dir.path().join(name)).unwrap()
    }

    /// One attempt to get a byte stream to the host from the relay.
    pub async fn tunnel_once(&self) -> Result<TunnelStream, TunnelError> {
        tunnel_once(&self.invite).await
    }

    /// A byte stream to a host that is, or will shortly be, waiting. After a
    /// dropped connection the host needs a moment to register again.
    pub async fn tunnel(&self) -> TunnelStream {
        tunnel(&self.invite).await
    }

    /// A raw SSH client after the key exchange.
    pub async fn raw(&self) -> RawSsh<TunnelStream> {
        let stream = self.tunnel().await;
        within("the key exchange", RawSsh::handshake(stream))
            .await
            .expect("a key exchange")
    }

    /// An approved session of a raw SSH client.
    pub async fn raw_session(&mut self) -> RawSession<TunnelStream> {
        let code: VerificationCode = "483921".parse().unwrap();
        let mut raw = self.raw().await;
        within("the key", raw.prove_key(LABEL)).await.unwrap();
        let password = self.password(code);
        let admitted = within("the secret", raw.password(LABEL, &password)).await;
        assert_eq!(admitted.unwrap(), AuthReply::Success);
        self.approve(code).await;
        RawSession::new(raw)
    }

    /// A session process under `name`, whose session waits for approval, and its
    /// verification code. It runs inside the test; a real one is the matter of
    /// [`HelperComputer`](crate::HelperComputer).
    pub async fn session_process(&self, name: &str) -> (SessionProcess, VerificationCode) {
        let dir = self.dir.path();
        let place = dir.join("run");
        let args = DaemonArgs {
            name: name.to_owned(),
            label: LABEL.to_owned(),
            audit_dir: dir.join("helper"),
        };
        let invite = Invite::decode(&self.invite_text).unwrap();
        let key = DeviceKey::load_or_create(&dir.join("device_key")).unwrap();
        let stream = self.tunnel().await;
        let (told, hears) = oneshot::channel();
        let serving = LocalSockets::at(&place);
        let task = tokio::spawn(async move {
            let _ = serving
                .serve(args, invite, key, async { Ok(stream) }, |ready| {
                    let _ = told.send(ready.map_err(|error| error.to_string()));
                })
                .await;
        });
        let code = within("the code", hears).await.unwrap().unwrap();
        let process = SessionProcess {
            name: name.to_owned(),
            sockets: LocalSockets::at(&place),
            task,
        };
        (process, code)
    }

    /// The authentication password of this invite with `code`.
    pub fn password(&self, code: VerificationCode) -> String {
        password(&self.invite, code)
    }

    /// Why a further helper gets no stream any more. The host leaves the relay
    /// shortly after it has said that the invite is spent.
    pub async fn no_stream(&self) -> TunnelError {
        within("the host to leave", self.handle.closed()).await;
        match self.tunnel_once().await {
            Ok(_) => panic!("a helper still reaches the host"),
            Err(error) => error,
        }
    }

    /// A helper that has signed in and waits for approval.
    pub async fn helper(&self) -> PendingSession {
        let stream = self.tunnel().await;
        within(
            "the sign-in",
            open(stream, &self.invite, &self.key("device_key"), LABEL),
        )
        .await
        .expect("a pending session")
    }

    /// The next event of the host.
    pub async fn event(&mut self) -> HostEvent {
        let event = within("an event", self.events.recv())
            .await
            .expect("the host has stopped");
        self.seen.push(format!("{event:?}"));
        event
    }

    /// Takes the approval request, which must be the next event.
    pub async fn approval_request(&mut self) {
        match self.event().await {
            HostEvent::ApprovalRequested { .. } => {}
            other => panic!("expected an approval request, got {other:?}"),
        }
    }

    /// The host person types `code`, and the session becomes active.
    pub async fn approve(&mut self, code: VerificationCode) {
        self.approval_request().await;
        self.handle.decide(Decision::Code(code)).await;
        match self.event().await {
            HostEvent::SessionActive { .. } => {}
            other => panic!("expected an active session, got {other:?}"),
        }
    }

    /// An approved session.
    pub async fn session(&mut self) -> ActiveSession {
        let pending = self.helper().await;
        self.approve(pending.code()).await;
        within("approval", pending.approved(&self.helper_logs()))
            .await
            .expect("an approved session")
    }

    /// Reads up to the spent invite. Gives the events before, why the session
    /// ended if there was one, and why the invite is spent. The host core has
    /// then stopped.
    pub async fn spent(&mut self) -> (Vec<HostEvent>, Option<EndReason>, SpendReason) {
        let (mut before, mut ended) = (Vec::new(), None);
        loop {
            match self.event().await {
                HostEvent::SessionEnded { reason } => ended = Some(reason),
                HostEvent::InviteSpent { reason } => {
                    within("the host to close", self.handle.closed()).await;
                    return (before, ended, reason);
                }
                event => before.push(event),
            }
        }
    }
}

/// All replies of the session process `name` to one request.
pub(crate) async fn all_replies(
    sockets: &LocalSockets,
    name: &str,
    request: Request,
) -> Vec<Reply> {
    let asked = sockets.request(name, request);
    let mut replies = within("the session process", asked).await.unwrap();
    within("the replies", async {
        let mut all = Vec::new();
        while let Some(reply) = replies.next().await {
            all.push(reply.unwrap());
        }
        all
    })
    .await
}

/// A session process in this process, and the local clients that ask it.
pub struct SessionProcess {
    pub name: String,
    pub sockets: LocalSockets,
    task: JoinHandle<()>,
}

impl SessionProcess {
    /// All replies to one request.
    pub async fn ask(&self, request: Request) -> Vec<Reply> {
        all_replies(&self.sockets, &self.name, request).await
    }

    /// Waits until it has ended by itself.
    pub async fn over(self) {
        within("the session process to end", self.task)
            .await
            .unwrap();
    }
}

/// The one log in `dir`, its chain checked.
pub fn only_log(dir: &Path) -> Verified {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    reach_audit::verify(&files.pop().unwrap()).expect("the chain holds")
}

/// What has a name in a directory.
#[derive(Clone, PartialEq, Eq)]
pub enum Found {
    Directory,
    /// Where it leads.
    Link(PathBuf),
    File(Vec<u8>),
}

impl std::fmt::Debug for Found {
    /// Short, whatever the content is.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Directory => write!(f, "a directory"),
            Self::Link(to) => write!(f, "a link to {}", to.display()),
            Self::File(content) => {
                let start = content.get(..40).unwrap_or(content).escape_ascii();
                write!(f, "a file of {} bytes: {start}", content.len())
            }
        }
    }
}

/// Everything below `dir`, no link followed. Two that are equal say that nothing
/// was made, changed or removed in between.
pub fn everything_in(dir: &Path) -> BTreeMap<PathBuf, Found> {
    let mut all = BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
        let found = if kind.is_symlink() {
            Found::Link(std::fs::read_link(&path).unwrap())
        } else if kind.is_dir() {
            all.append(&mut everything_in(&path));
            Found::Directory
        } else {
            Found::File(std::fs::read(&path).unwrap())
        };
        all.insert(path, found);
    }
    all
}

/// The files beside a target that `dir` holds, which are there only while a
/// transfer runs.
pub fn beside_files(dir: &Path) -> Vec<PathBuf> {
    let is_one = |path: &PathBuf| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.starts_with(".reachshell-") && name.ends_with(".part")
    };
    let entries = std::fs::read_dir(dir).unwrap();
    entries
        .map(|entry| entry.unwrap().path())
        .filter(is_one)
        .collect()
}

/// How a command ended and what it wrote, as the helper got it.
#[derive(Debug)]
pub struct Output {
    pub ended: Result<Exit, ExecError>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs one command to its end and gathers its output.
pub async fn exec(session: &ActiveSession, text: &str, limit: Duration) -> Output {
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
    let (ended, (stdout, stderr)) = within("the command", async {
        tokio::join!(session.exec(None, text, limit, out), gather)
    })
    .await;
    Output {
        ended,
        stdout,
        stderr,
    }
}

/// A command that runs [`process::family`], once all of them have said who they
/// are.
pub struct Family {
    pub pids: Vec<u32>,
    /// The helper's side of the command.
    pub command: JoinHandle<Result<Exit, ExecError>>,
}

impl Family {
    pub async fn start(session: &Arc<ActiveSession>, limit: Duration) -> Self {
        let (out, mut chunks) = mpsc::channel(16);
        let session = Arc::clone(session);
        let command =
            tokio::spawn(async move { session.exec(None, process::family(), limit, out).await });
        let pids = process::family_named(async || {
            Some(match chunks.recv().await? {
                Chunk::Stdout(bytes) => bytes.to_vec(),
                Chunk::Stderr(_) => Vec::new(),
            })
        })
        .await;
        // So that "gone" later means something.
        for pid in &pids {
            assert!(process::alive(*pid), "process {pid} should be running");
        }
        // Whatever else it prints is taken, so that nothing holds it back.
        tokio::spawn(async move { while chunks.recv().await.is_some() {} });
        Self { pids, command }
    }
}
