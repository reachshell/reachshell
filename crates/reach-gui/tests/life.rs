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
mod giving_help;

use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{example, nobody_reads};
use giving_help::{Started, World, kill};
use reach_app::CLOSE_TIMEOUT;
use reach_client::{ActiveSession, DeviceKey, ExecError, Exit, open};
use reach_e2e::{Family, LABEL, exec, only_log, process, start_relay, tunnel, within};
use reach_proto::invite::Invite;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::TcpListener;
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
    session: Arc<ActiveSession>,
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
        Session { session, family }
    }

    /// Sends the program a signal.
    async fn signal(&self, signal: &str) {
        let pid = self.child.id().unwrap().to_string();
        let mut kill = Command::new("/bin/kill");
        let sent = kill.args(["-s", signal, &pid]).status().await.unwrap();
        assert!(sent.success());
    }

    /// Waits for the end of the program.
    async fn ended(&mut self) -> ExitStatus {
        let status = within("the program to end", self.child.wait()).await;
        status.unwrap()
    }

    /// What it wrote to standard error until its end. On macOS a program that
    /// another test starts at the wrong moment has the pipe open too, and this waits
    /// for the end of that one as well: only for a test that needs the words.
    async fn said(&mut self) -> String {
        let mut said = String::new();
        let mut errors = self.child.stderr.take().unwrap();
        within("its last words", errors.read_to_string(&mut said))
            .await
            .unwrap();
        said
    }

    fn logs(&self) -> PathBuf {
        self.place.path().join("audit")
    }
}

fn assert_gone(session: &Session) {
    assert_gone_within(session, GONE_WITHIN);
}

fn assert_gone_within(session: &Session, limit: Duration) {
    let end = Instant::now() + limit;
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
        let status = app.ended().await;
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
        let status = app.ended().await;
        let said = app.said().await;
        assert_eq!(status.code(), Some(101), "{what}");
        assert_gone(&session);
        // Where it was, and nothing of what it said: that can quote anything.
        assert!(said.contains("panicked at"), "{said}");
        assert!(said.contains("ends_by_panic.rs"), "{said}");
        assert!(!said.contains("foreign-text-or-a-secret"), "{said}");
    }
}

/// The one panic that does not: in the task of a command it is known what is
/// missing, and the session ends as a disconnect ends it, with its records and with
/// words on the screen.
#[tokio::test(flavor = "multi_thread")]
async fn invariant_6_a_panic_in_the_task_of_a_command_ends_the_session_in_order() {
    let relay = start_relay(None).await;
    let mut app = App::start("ends_by_panic", &relay, "request").await;
    let session = app.session().await;
    app.tell("panic").await;
    assert_eq!(app.line().await, "planted");
    let failed = exec(&session.session, "echo spoken; sleep 300", LIMIT).await;
    assert!(
        matches!(failed.ended, Ok(Exit::Killed) | Err(ExecError::Lost)),
        "{failed:?}"
    );
    assert_gone(&session);
    assert_eq!(app.line().await, "EndProgramError");
    within("the helper to hear of it", session.session.closed()).await;
    within("the helper's end", session.session.disconnect()).await;

    let log = only_log(&app.logs());
    assert!(log.closed);
    let last = format!("{:?}", log.records.last());
    assert!(last.contains("the host failed"), "{last}");

    app.tell("end").await;
    assert_eq!(app.ended().await.code(), Some(0), "the program goes on");
    let said = app.said().await;
    assert!(said.contains("planted.rs"), "{said}");
    assert!(!said.contains("foreign-text-or-a-secret"), "{said}");
}

/// As in terminal mode: the transfer fails, and the session goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_in_a_step_on_the_disk_fails_only_that_step() {
    let relay = start_relay(None).await;
    let mut app = App::start("ends_by_panic", &relay, "disk").await;
    let session = app.session().await;
    app.tell("panic").await;
    assert_eq!(app.line().await, "planted");
    let from = app.place.path().join("from");
    let to = app.place.path().join("to");
    std::fs::write(&from, "content").unwrap();
    let pushed = session.session.push(&from, to.to_str().unwrap(), false);
    let pushed = within("the push", pushed).await;
    assert!(pushed.is_err(), "{pushed:?}");
    assert!(!to.exists());
    let goes_on = exec(&session.session, "echo spoken", LIMIT).await;
    assert_eq!(goes_on.stdout, b"spoken\n");

    app.tell("end").await;
    assert_eq!(app.ended().await.code(), Some(0));
    assert_gone(&session);
    let said = app.said().await;
    assert!(said.contains("planted.rs"), "{said}");
}

/// Whoever started the app can have left its standard error to nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_ends_the_program_also_if_nobody_takes_its_words() {
    let (errors, _full) = nobody_reads().await;
    let relay = start_relay(None).await;
    let mut app = App::start_with("ends_by_panic", &relay, "held", errors).await;
    let session = app.session().await;
    app.tell("panic").await;
    // The panic itself has killed them, and not the end of the program: that waits
    // for this test.
    assert_gone_within(&session, LIMIT / 10);
    assert!(app.child.try_wait().unwrap().is_none(), "it has ended");
    app.tell("end").await;
    assert_eq!(app.ended().await.code(), Some(101));
}

/// A host that does not close would hold the program for half a minute.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_signal_ends_the_program_at_once() {
    let mut app = App::start("ends_by_exit", "ws://127.0.0.1:1", "stuck").await;
    app.signal("TERM").await;
    assert_eq!(app.line().await, "closing");
    app.signal("INT").await;
    let ended = tokio::time::timeout(CLOSE_TIMEOUT / 2, app.child.wait()).await;
    let status = ended.expect("it waits for its host all the same");
    assert_eq!(status.unwrap().code(), Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signal_ends_the_session_in_order() {
    let relay = start_relay(None).await;
    let ends = async |signal: &str| {
        let mut app = App::start("ends_by_exit", &relay, "session").await;
        let session = app.session().await;
        app.signal(signal).await;
        let status = app.ended().await;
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
    let status = app.ended().await;
    assert_eq!(status.code(), Some(0));

    // And while the host is on its way to the relay.
    let mut app = App::start("ends_by_exit", &url, "waiting").await;
    let (mut host, _) = within("the host", relay.accept()).await.unwrap();
    app.signal("TERM").await;
    let status = app.ended().await;
    assert_eq!(status.code(), Some(0));
    // The host has let go of the relay.
    let mut request = Vec::new();
    within("the end", host.read_to_end(&mut request))
        .await
        .unwrap();
}

/// An app that gives help in this world, and its session process.
fn with_a_session(world: &World) -> (giving_help::App, Started) {
    let (app, _) = world.unpacks("unpacked");
    let app = world.gives_help(&app, None);
    assert_eq!(app.screen, "work");
    let mut started = world.started();
    assert_eq!(started.len(), 1, "{started:?}");
    (app, started.remove(0))
}

/// It runs, and nobody has asked it to end.
fn assert_goes_on(world: &World, session: &Started) {
    let told = world.at("told");
    let was_told = told.join(format!("{}.was_told_to_end", session.number));
    assert!(!was_told.exists(), "it was told to end");
    assert!(process::alive(session.number), "it ended with the app");
}

/// The agent works on without a window (ADR 0021).
#[tokio::test]
async fn an_exit_a_signal_and_a_panic_leave_a_session_process_running() {
    for (how, code) in [("exit", 0), ("TERM", 0), ("panic", 101)] {
        let world = World::new();
        let (mut app, session) = with_a_session(&world);
        if how == "TERM" {
            kill(how, app.number());
        } else {
            app.tell(how);
        }
        assert_eq!(app.ended().code(), Some(code), "{how}");
        assert_goes_on(&world, &session);
        session.ends();
        assert!(!process::alive(session.number), "{how}");
    }
}

/// An agent in a sandbox needs the directory of the sockets, which is found when the app
/// is put together. Windows has none.
#[tokio::test]
async fn the_agent_is_told_the_directory_that_the_sessions_of_the_app_are_in() {
    let world = World::new();
    let (mut app, session) = with_a_session(&world);
    app.tell("sentence");
    let sentence = app.line();
    let quoted: Vec<_> = sentence.split('"').skip(1).step_by(2).collect();
    assert!(
        quoted.contains(&session.program.to_str().unwrap()),
        "{sentence}"
    );
    let sockets = world.at("run").join("reachshell");
    let is_it = |path: &&str| {
        PathBuf::from(path)
            .canonicalize()
            .is_ok_and(|it| it == sockets)
    };
    assert!(quoted.iter().any(is_it), "{sentence}");
}

/// The system or a driver took the window, and nobody was asked. What the app does after
/// its window is the same then as after a close, and it is the app's own here.
#[tokio::test]
async fn an_app_whose_window_is_gone_leaves_a_session_process_running() {
    let world = World::new();
    let (mut app, session) = with_a_session(&world);
    app.tell("gone");
    assert_eq!(app.line(), "closed");
    assert_eq!(app.ended().code(), Some(0));
    assert_goes_on(&world, &session);
}

/// The first close asks what becomes of the session, and the app stays. The second says
/// that it goes on.
#[tokio::test]
async fn the_question_at_closing_is_asked_and_a_second_close_closes() {
    let world = World::new();
    let (mut app, session) = with_a_session(&world);
    app.tell("close");
    assert_eq!(app.line(), "the question");
    assert!(app.is_there());
    app.tell("close");
    assert_eq!(app.line(), "closed");
    assert_eq!(app.ended().code(), Some(0));
    assert_goes_on(&world, &session);
}

/// Whether the system still has an entry of this process: one that ended keeps it until
/// its parent asks how, and takes a signal for as long.
fn has_an_entry(number: u32) -> bool {
    let mut kill = std::process::Command::new("/bin/kill");
    let kill = kill.args(["-0", &number.to_string()]).stderr(Stdio::null());
    kill.status().unwrap().success()
}

/// An app that is open for weeks would otherwise keep one of each session.
#[tokio::test]
async fn a_session_that_ended_leaves_no_zombie_of_the_app() {
    let world = World::new();
    let (mut app, session) = with_a_session(&world);
    assert!(has_an_entry(session.number));
    session.ends();
    let end = Instant::now() + GONE_WITHIN * 10;
    while has_an_entry(session.number) {
        assert!(Instant::now() < end, "its entry stays");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.is_there(), "it went with the app");
}
