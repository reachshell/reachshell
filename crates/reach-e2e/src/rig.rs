//! The honest set-up: relay, host core, host person and helpers.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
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
use reach_proto::ids::{AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::relay::Role;
use reach_relay::{Admission, OpenAdmission, Relay, RelayLimits, TokenAdmission};
use reach_tunnel::{TunnelError, TunnelStream};
use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, HashAlg, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet};
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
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

/// The result of a future that must not take longer than [`PATIENCE`].
pub async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    timeout(PATIENCE, future)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// A relay in this process on a port of the system's choice. Returns its URL.
pub async fn start_relay(token: Option<&str>) -> String {
    let admission: Arc<dyn Admission> = match token {
        Some(token) => Arc::new(TokenAdmission(AccessToken::parse(token).unwrap())),
        None => Arc::new(OpenAdmission),
    };
    let limits = RelayLimits {
        pairing_grace: PAIRING_GRACE,
        ..RelayLimits::default()
    };
    let relay = Relay::bind("127.0.0.1:0".parse().unwrap(), admission, limits)
        .await
        .unwrap();
    let url = format!("ws://{}", relay.local_addr());
    tokio::spawn(relay.run(std::future::pending()));
    url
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
        within(
            "the relay",
            reach_tunnel::connect(
                &self.invite.relay,
                self.invite.access_token.as_ref(),
                &self.invite.session_id,
                Role::Helper,
            ),
        )
        .await
    }

    /// A byte stream to a host that is, or will shortly be, waiting. After a
    /// dropped connection the host needs a moment to register again.
    pub async fn tunnel(&self) -> TunnelStream {
        within("a host at the relay", async {
            loop {
                match self.tunnel_once().await {
                    Ok(stream) => return stream,
                    // The relay has already held the attempt for its grace.
                    Err(TunnelError::NoHost) => {}
                    Err(error) => panic!("no stream to the host: {error}"),
                }
            }
        })
        .await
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
    /// verification code.
    pub async fn session_process(&self, name: &str) -> (SessionProcess, VerificationCode) {
        let place = self.dir.path().join("run");
        let args = DaemonArgs {
            name: name.to_owned(),
            label: LABEL.to_owned(),
            audit_dir: self.helper_logs(),
        };
        let invite = Invite::decode(&self.invite_text).unwrap();
        let key = self.key("device_key");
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
        AuthPassword {
            secret: OneTimeSecret::from_bytes(self.secret()),
            code,
        }
        .encode()
        .to_string()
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

    /// The candidates of the approval request, which must be the next event.
    pub async fn approval_request(&mut self) -> [VerificationCode; 3] {
        match self.event().await {
            HostEvent::ApprovalRequested { candidates, .. } => candidates,
            other => panic!("expected an approval request, got {other:?}"),
        }
    }

    /// The host person picks `code`, and the session becomes active.
    pub async fn approve(&mut self, code: VerificationCode) {
        self.approval_request().await;
        self.handle.decide(Decision::Pick(code)).await;
        match self.event().await {
            HostEvent::SessionActive => {}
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

/// A session process in this process, and the local clients that ask it.
pub struct SessionProcess {
    pub name: String,
    pub sockets: LocalSockets,
    task: JoinHandle<()>,
}

impl SessionProcess {
    /// All replies to one request.
    pub async fn ask(&self, request: Request) -> Vec<Reply> {
        let asked = self.sockets.request(&self.name, request);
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

/// A request as a host of the attacker's own gets it. What is answered is up to
/// the test.
pub struct Asked {
    handle: server::Handle,
    channel: ChannelId,
    /// The header of the request.
    pub header: serde_json::Value,
    data: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Asked {
    pub async fn say(&self, bytes: impl Into<Vec<u8>>) {
        let _ = self.handle.data(self.channel, bytes.into()).await;
    }

    /// Says something on standard error.
    pub async fn complain(&self, line: &str) {
        let line = line.to_owned();
        let _ = self.handle.extended_data(self.channel, 1, line).await;
    }

    /// Reads this many bytes of the helper's.
    pub async fn read(&mut self, count: usize) -> Vec<u8> {
        let mut read = Vec::new();
        while read.len() < count {
            read.extend(self.data.recv().await.expect("the helper is there"));
        }
        read
    }

    /// Ends the channel with this exit status.
    pub async fn end(&self, status: u32) {
        let _ = self.handle.exit_status_request(self.channel, status).await;
        let _ = self.handle.eof(self.channel).await;
        let _ = self.handle.close(self.channel).await;
    }

    /// Ends the session, as a host does whose person disconnects.
    pub async fn disconnect(&self) {
        let (bye, none) = (Disconnect::ByApplication, String::new());
        let _ = self.handle.disconnect(bye, none.clone(), none).await;
    }
}

type Play = Box<dyn Fn(Asked) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// An SSH server that lets the helper in and has each request played.
struct Hostile {
    play: Play,
    channels: HashMap<ChannelId, mpsc::UnboundedSender<Vec<u8>>>,
}

impl server::Handler for Hostile {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _: &str,
        _: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::Reject {
            proceed_with_methods: Some(MethodSet::from([MethodKind::Password].as_slice())),
            partial_success: true,
        })
    }

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        header: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let (tell, data) = mpsc::unbounded_channel();
        self.channels.insert(channel, tell);
        tokio::spawn((self.play)(Asked {
            handle: session.handle(),
            channel,
            header: serde_json::from_slice(header).unwrap(),
            data,
        }));
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        if let Some(asked) = self.channels.get(&channel) {
            let _ = asked.send(data.to_vec());
        }
        Ok(())
    }
}

/// An honest helper's session, through the relay, with a host that is hostile: it
/// has the key its invite names, approves at once and answers every request as
/// `play` does. With it the directory of the helper's key and logs.
pub async fn with_hostile_host<F>(
    play: impl Fn(Asked) -> F + Send + 'static,
) -> (ActiveSession, TempDir)
where
    F: Future<Output = ()> + Send + 'static,
{
    let dir = tempfile::tempdir().unwrap();
    let key = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = PublicKey::from(&key).fingerprint(HashAlg::Sha256);
    let invite = Invite {
        relay: RelayUrl::parse(&start_relay(None).await).unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: HostKeyFingerprint(fingerprint.sha256().unwrap()),
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let at_relay = |role| reach_tunnel::connect(&invite.relay, None, &invite.session_id, role);
    let (host, helper) = within("pairing", async {
        tokio::join!(at_relay(Role::Host), at_relay(Role::Helper))
    })
    .await;
    let host = host.unwrap();
    tokio::spawn(async move {
        let handler = Hostile {
            play: Box::new(move |asked| Box::pin(play(asked))),
            channels: HashMap::new(),
        };
        let config = reach_host::server_config(key);
        if let Ok(session) = server::run_stream(config, host, handler).await {
            let _ = session.await;
        }
    });
    let device = DeviceKey::load_or_create(&dir.path().join("device_key")).unwrap();
    let signing_in = open(helper.unwrap(), &invite, &device, LABEL);
    let pending = within("the sign-in", signing_in).await.unwrap();
    let logs = dir.path().join("helper");
    let session = within("approval", pending.approved(&logs)).await.unwrap();
    (session, dir)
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
