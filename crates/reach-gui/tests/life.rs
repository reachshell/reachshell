//! How the app ends, and that nothing of a session outlives it: in helper programs
//! that have the app's driver, its host core and its ways to end, and no window.
//! On Windows the jobs of the commands close with the program (threat 12), which
//! is tested in `reach-host`.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::example;
use reach_app::CLOSE_TIMEOUT;
use reach_client::{ActiveSession, DeviceKey, open};
use reach_e2e::{Family, LABEL, only_log, process, start_relay, tunnel, within};
use reach_proto::invite::Invite;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::net::unix::pipe;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// How long what was killed has to be gone.
const GONE_WITHIN: Duration = Duration::from_secs(2);

/// Longer than any test takes.
const LIMIT: Duration = Duration::from_secs(300);

/// A helper program with a host, and the helper of its session.
struct App {
    child: Child,
    said: Lines<BufReader<ChildStdout>>,
    told: ChildStdin,
    /// The home of the program, and the files of the helper.
    place: TempDir,
}

/// The helper's side of a session, with processes that a command started. What is
/// left of them goes with this.
struct Session {
    _session: Arc<ActiveSession>,
    family: Family,
}

impl Drop for Session {
    fn drop(&mut self) {
        for pid in &self.family.pids {
            if process::alive(*pid) {
                let mut kill = std::process::Command::new("/bin/kill");
                let _ = kill.args(["-KILL", &pid.to_string()]).status();
            }
        }
    }
}

impl App {
    /// Its host has been asked for when this returns.
    async fn start(name: &str, relay: &str, what: &str) -> Self {
        Self::start_with(name, relay, what, Stdio::piped()).await
    }

    /// The same, with this standard error.
    async fn start_with(name: &str, relay: &str, what: &str, errors: Stdio) -> Self {
        let place = tempfile::tempdir().unwrap();
        let mut command = Command::new(example(name));
        command
            .arg(relay)
            .arg(place.path().join("audit"))
            .arg(what)
            .env("HOME", place.path())
            .env("XDG_RUNTIME_DIR", place.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(errors)
            .kill_on_drop(true);
        for variable in ["XDG_STATE_HOME", "XDG_CONFIG_HOME"] {
            command.env_remove(variable);
        }
        let mut child = command.spawn().unwrap();
        let said = BufReader::new(child.stdout.take().unwrap()).lines();
        let told = child.stdin.take().unwrap();
        let mut app = Self {
            child,
            said,
            told,
            place,
        };
        assert_eq!(app.line().await, "started");
        app
    }

    async fn line(&mut self) -> String {
        let line = within("a line of the program", self.said.next_line()).await;
        line.unwrap().expect("the program has ended")
    }

    async fn tell(&mut self, line: &str) {
        self.told.write_all(line.as_bytes()).await.unwrap();
        self.told.write_all(b"\n").await.unwrap();
    }

    /// A session with a command that has started a child and a grandchild.
    async fn session(&mut self) -> Session {
        // Not through an assertion: it would print the invite.
        let invite = Invite::decode(&self.line().await).expect("an invite");
        let stream = tunnel(&invite).await;
        let key = DeviceKey::load_or_create(&self.place.path().join("device_key")).unwrap();
        let pending = within("the sign-in", open(stream, &invite, &key, LABEL));
        let pending = pending.await.expect("a pending session");
        self.tell(&pending.code().to_string()).await;
        let logs = self.place.path().join("helper");
        let session = within("approval", pending.approved(&logs)).await.unwrap();
        let session = Arc::new(session);
        let family = Family::start(&session, LIMIT).await;
        Session {
            _session: session,
            family,
        }
    }

    /// Sends the program a signal.
    async fn signal(&self, signal: &str) {
        let pid = self.child.id().unwrap().to_string();
        let mut kill = Command::new("/bin/kill");
        let sent = kill.args(["-s", signal, &pid]).status().await.unwrap();
        assert!(sent.success());
    }

    /// Waits for the end of the program, and gives what it wrote to standard error.
    async fn ended(&mut self) -> (ExitStatus, String) {
        let status = within("the program to end", self.child.wait()).await;
        let mut said = String::new();
        if let Some(mut errors) = self.child.stderr.take() {
            // Nobody else has it open by now.
            within("its last words", errors.read_to_string(&mut said))
                .await
                .unwrap();
        }
        (status.unwrap(), said)
    }

    fn logs(&self) -> PathBuf {
        self.place.path().join("audit")
    }
}

fn assert_gone(session: &Session) {
    let end = Instant::now() + GONE_WITHIN;
    loop {
        let pids = session.family.pids.iter();
        let left: Vec<_> = pids.filter(|pid| process::alive(**pid)).collect();
        if left.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "outlived the program: {left:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn invariant_6_an_exit_or_a_panic_ends_every_process() {
    let relay = start_relay(None).await;
    for (name, what, code) in [
        ("ends_by_exit", "session", 0),
        ("ends_by_panic", "thread", 101),
    ] {
        let mut app = App::start(name, &relay, what).await;
        let session = app.session().await;
        app.tell("end").await;
        let (status, _) = app.ended().await;
        assert_gone(&session);
        assert_eq!(status.code(), Some(code), "{name}");
    }
}

/// Of a panic in a task the runtime takes note, and goes on. The app does not: a
/// part of it is missing, and nobody knows which.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_on_any_thread_ends_the_program() {
    let relay = start_relay(None).await;
    for what in ["task", "thread"] {
        let mut app = App::start("ends_by_panic", &relay, what).await;
        let session = app.session().await;
        app.tell("panic").await;
        let (status, said) = app.ended().await;
        assert_eq!(status.code(), Some(101), "{what}");
        assert_gone(&session);
        // Where it was, and nothing of what it said: that can quote anything.
        assert!(said.contains("panicked at"), "{said}");
        assert!(said.contains("ends_by_panic.rs"), "{said}");
        assert!(!said.contains("foreign-text-or-a-secret"), "{said}");
    }
}

/// Whoever started the app can have left its standard error to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_ends_the_program_also_if_nobody_takes_its_words() {
    let (errors, _nobody_reads) = pipe::pipe().unwrap();
    for size in [4096, 1] {
        while errors.try_write(&vec![b'x'; size]).is_ok() {}
    }
    let errors = Stdio::from(errors.into_blocking_fd().unwrap());
    let relay = start_relay(None).await;
    let mut app = App::start_with("ends_by_panic", &relay, "thread", errors).await;
    let session = app.session().await;
    app.tell("panic").await;
    let (status, _) = app.ended().await;
    assert_eq!(status.code(), Some(101));
    assert_gone(&session);
}

/// A host that does not close would hold the program for half a minute.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_signal_ends_the_program_at_once() {
    let mut app = App::start("ends_by_exit", "ws://127.0.0.1:1", "stuck").await;
    app.signal("TERM").await;
    assert_eq!(app.line().await, "closing");
    app.signal("INT").await;
    let ended = tokio::time::timeout(CLOSE_TIMEOUT / 2, app.ended()).await;
    let (status, _) = ended.expect("it waits for its host all the same");
    assert_eq!(status.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_ends_the_session_in_order() {
    let relay = start_relay(None).await;
    let ends = async |signal: &str| {
        let mut app = App::start("ends_by_exit", &relay, "session").await;
        let session = app.session().await;
        app.signal(signal).await;
        let (status, _) = app.ended().await;
        assert_eq!(status.code(), Some(0), "{signal}");
        assert_gone(&session);
        assert!(only_log(&app.logs()).closed, "{signal}");
    };
    tokio::join!(
        ends("INT"),
        ends("TERM"),
        ends("HUP"),
        ends("QUIT"),
        ends("TSTP")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_while_a_host_is_starting_leaves_no_host() {
    // A relay that takes a connection and says nothing.
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", relay.local_addr().unwrap());

    // While its start is under way.
    let mut app = App::start("ends_by_exit", &url, "starting").await;
    let (status, _) = app.ended().await;
    assert_eq!(status.code(), Some(0));

    // And while the host is on its way to the relay.
    let mut app = App::start("ends_by_exit", &url, "waiting").await;
    let (mut host, _) = within("the host", relay.accept()).await.unwrap();
    app.signal("TERM").await;
    let (status, _) = app.ended().await;
    assert_eq!(status.code(), Some(0));
    // The host has let go of the relay.
    let mut request = Vec::new();
    within("the end", host.read_to_end(&mut request))
        .await
        .unwrap();
}
