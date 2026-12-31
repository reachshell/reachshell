//! A disk that stands still under the note of an ended session.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::disallowed_methods)] // A panic in such a task is what fails a test.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::limits::SESSION_STOP_LIMIT;
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use russh::server::{Auth, ChannelOpenHandle, Handler, Msg, Session};
use russh::{Channel, ChannelId, Disconnect, MethodKind, MethodSet};
use tokio::io::DuplexStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::LocalSockets;
use crate::{DaemonArgs, DaemonError, DeviceKey, TunnelError};

const PATIENCE: Duration = Duration::from_secs(60);

/// A host that approves the helper and then says goodbye.
struct Leaving;

impl Handler for Leaving {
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

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    /// The helper closes the channel of the approval once it is approved.
    async fn channel_close(
        &mut self,
        _channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.disconnect(Disconnect::ByApplication, "", "")
    }
}

fn host_key() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()
}

/// What a session process called `one` is started with for the host with this
/// key.
fn asked_for(host: &PrivateKey, dir: &Path) -> (DaemonArgs, Invite, DeviceKey) {
    let digest = host.public_key().fingerprint(HashAlg::Sha256).sha256();
    let args = DaemonArgs {
        name: "one".to_owned(),
        label: "anna@laptop".to_owned(),
        audit_dir: dir.join("helper"),
    };
    let invite = Invite {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        session_id: "000102030405060708090a0b0c0d0eff".parse().unwrap(),
        host_key: HostKeyFingerprint(digest.unwrap()),
        secret: OneTimeSecret::from_bytes([7; 32]),
    };
    let key = DeviceKey::load_or_create(&dir.join("device_key")).unwrap();
    (args, invite, key)
}

/// A session process that has shown its code, with [`Leaving`] as its host.
async fn served_on(sockets: &LocalSockets, dir: &Path) -> JoinHandle<ExitCode> {
    let host = host_key();
    let (args, invite, key) = asked_for(&host, dir);
    let (near, far) = tokio::io::duplex(64 * 1024);
    let config = reach_host::server_config(host);
    tokio::spawn(async move {
        if let Ok(session) = russh::server::run_stream(config, far, Leaving).await {
            let _ = session.await;
        }
    });
    let sockets = sockets.clone();
    let (told, ready) = oneshot::channel();
    let daemon = tokio::spawn(async move {
        let dial = async { Ok::<_, TunnelError>(near) };
        sockets
            .serve(args, invite, key, dial, |result| {
                let _ = told.send(result);
            })
            .await
    });
    timeout(PATIENCE, ready).await.unwrap().unwrap().unwrap();
    daemon
}

/// A disk that stands still under the notes: what looks for one (`false`) or
/// writes one (`true`) says that it has begun and then waits until it is let
/// go, or for 20 seconds, so that a thread that waits there shows as a failure
/// and not as a test that never ends.
struct StuckNotes {
    writing: bool,
    began: std::sync::mpsc::Sender<()>,
    let_go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    over: Arc<std::sync::atomic::AtomicBool>,
}

impl StuckNotes {
    /// The sockets of `run` with such a disk, what says that the work has begun,
    /// what lets it go, and whether it has returned.
    #[allow(clippy::type_complexity)]
    fn under(
        run: &Path,
        writing: bool,
    ) -> (
        LocalSockets,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
        Arc<std::sync::atomic::AtomicBool>,
    ) {
        let (began, has_begun) = std::sync::mpsc::channel();
        let (release, let_go) = std::sync::mpsc::channel();
        let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stuck = Self {
            writing,
            began,
            let_go: std::sync::Mutex::new(let_go),
            over: over.clone(),
        };
        let sockets = LocalSockets::at(run).before_a_note(move |writing| stuck.wait(writing));
        (sockets, has_begun, release, over)
    }

    fn wait(&self, writing: bool) {
        if writing != self.writing {
            return;
        }
        let _ = self.began.send(());
        let _ = self
            .let_go
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(20));
        self.over.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The note is written on a thread of its own: the session process has one
/// thread, and a disk that stands still under the note would keep it from
/// saying goodbye, from closing its log and from ever seeing its time limit.
#[tokio::test]
async fn a_note_that_cannot_be_written_does_not_keep_the_session_process() {
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let (sockets, has_begun, release, over) = StuckNotes::under(&dir.path().join("run"), true);
    let daemon = served_on(&sockets, dir.path()).await;
    tokio::task::spawn_blocking(move || has_begun.recv_timeout(PATIENCE))
        .await
        .unwrap()
        .expect("a note is written");
    // The log is closed meanwhile.
    let logs = dir.path().join("helper");
    let closed = timeout(Duration::from_secs(10), async {
        loop {
            let log = std::fs::read_dir(&logs).unwrap().next().unwrap().unwrap();
            let text = std::fs::read_to_string(log.path()).unwrap();
            if text.contains("session_closed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(!over.load(Ordering::SeqCst), "the note was waited for");
    assert!(closed.is_ok(), "the log was not closed");
    // And the process goes when its time is up.
    assert!(!daemon.is_finished(), "the note is still being written");
    tokio::time::pause();
    tokio::time::advance(SESSION_STOP_LIMIT + Duration::from_secs(1)).await;
    let _ = timeout(PATIENCE, daemon).await.unwrap().unwrap();
    assert!(!over.load(Ordering::SeqCst), "the note was waited for");
    let _ = release.send(());
}

/// Before anything is dialled a session process looks for the note of the last
/// session of its name. That is on a thread of its own too: being told to stop
/// gets through.
#[tokio::test]
async fn a_note_that_cannot_be_looked_for_does_not_keep_a_session_process_from_stopping() {
    use std::sync::atomic::Ordering;

    let dir = tempfile::tempdir().unwrap();
    let (sockets, has_begun, release, over) = StuckNotes::under(&dir.path().join("run"), false);
    let (args, invite, key) = asked_for(&host_key(), dir.path());
    let (stop, stopped) = oneshot::channel::<()>();
    let (told, ready) = oneshot::channel();
    let daemon = tokio::spawn(async move {
        let dial = std::future::pending::<Result<DuplexStream, TunnelError>>();
        let shutdown = async {
            let _ = stopped.await;
        };
        sockets
            .serve_until(args, invite, key, dial, shutdown, |result| {
                let _ = told.send(result);
            })
            .await
    });
    tokio::task::spawn_blocking(move || has_begun.recv_timeout(PATIENCE))
        .await
        .unwrap()
        .expect("the old note is looked for");
    stop.send(()).unwrap();
    let result = timeout(PATIENCE, ready).await.unwrap().unwrap();
    assert!(matches!(result, Err(DaemonError::Stopped)), "{result:?}");
    let _ = timeout(PATIENCE, daemon).await.unwrap().unwrap();
    assert!(!over.load(Ordering::SeqCst), "the look was waited for");
    let _ = release.send(());
}
