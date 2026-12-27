//! The honest set-up: relay, host core, host person and helpers.

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use reach_client::{ActiveSession, Chunk, DeviceKey, ExecError, Exit, PendingSession, open};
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
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::process::{self, FAMILY};
use crate::raw_ssh::RawSsh;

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
        let mut said = Vec::new();
        let pids = within("the processes to start", async {
            loop {
                match chunks.recv().await {
                    Some(Chunk::Stdout(bytes)) => said.extend_from_slice(&bytes),
                    Some(Chunk::Stderr(_)) => {}
                    None => panic!(
                        "the command ended early: {:?}",
                        String::from_utf8_lossy(&said)
                    ),
                }
                let pids = process::named(&said);
                if pids.len() >= FAMILY {
                    return pids;
                }
            }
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
