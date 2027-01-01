//! What a panic in `host --no-gui` leaves: no command, no process that hangs, an
//! exit code that says it, and a sentence. In programs of their own, each with a
//! host, a helper and a session in it, whose keyboard is a pipe that says nothing:
//! a read of it ends with the program only.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use reach_client::{DeviceKey, open};
use reach_host::{Connector, ConnectorError, Decision};
use reach_proto::ids::RelayUrl;
use reach_proto::invite::Invite;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
use tokio::io::{AsyncRead, DuplexStream, ReadBuf};
use tokio::sync::{mpsc, oneshot};

use super::super::*;

/// Set for a program that a test below starts, to where it panics, and to the
/// folder it has.
const WHERE: &str = "TEST_HOST_PANICS_IN";
const FOLDER: &str = "TEST_HOST_HAS_FOLDER";

/// Longest a test waits for anything.
const PATIENCE: Duration = Duration::from_secs(60);

/// What the text of a command has for the screen to panic at.
const FALLS: &str = "the-screen-falls";

/// One stream to the host, and then none until the panic, if that is its part. The
/// panic is in the host core, or in the connection that the next stream makes.
struct Streams {
    near: mpsc::Receiver<DuplexStream>,
    falls: Option<oneshot::Receiver<()>>,
    is_beside: bool,
}

/// A stream, or none, for a connection that panics at the first read.
struct Stream(Option<DuplexStream>);

impl Stream {
    fn inner(self: Pin<&mut Self>) -> Pin<&mut DuplexStream> {
        let inner = self.get_mut().0.as_mut();
        Pin::new(inner.expect("a panic that quotes foreign-text-or-a-secret"))
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        taken: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.inner().poll_read(cx, taken)
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.inner().poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner().poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner().poll_shutdown(cx)
    }
}

impl Connector for Streams {
    type Stream = Stream;

    async fn next(&mut self) -> Result<Stream, ConnectorError> {
        if let Some(stream) = self.near.recv().await {
            return Ok(Stream(Some(stream)));
        }
        if let Some(falls) = self.falls.take()
            && falls.await.is_ok()
        {
            if self.is_beside {
                return Ok(Stream(None));
            }
            panic!("a panic that quotes foreign-text-or-a-secret");
        }
        std::future::pending().await
    }
}

/// Keeps what is shown.
#[derive(Clone, Default)]
struct Screen(Arc<Mutex<String>>);

impl AsyncWrite for Screen {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        text: &[u8],
    ) -> Poll<io::Result<usize>> {
        let mut shown = self.0.lock().unwrap();
        shown.push_str(&String::from_utf8_lossy(text));
        let falls = shown.contains(FALLS);
        drop(shown);
        assert!(!falls, "a panic that quotes foreign-text-or-a-secret");
        Poll::Ready(Ok(text.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A command that writes which processes it is, itself and a child, and stays.
fn two_processes(file: &Path) -> String {
    let file = file.display();
    if cfg!(windows) {
        format!(
            "$c = Start-Process ping.exe -ArgumentList '-n','300','127.0.0.1' -WindowStyle Hidden -PassThru\n\
             [IO.File]::WriteAllText('{file}', \"$PID $($c.Id) .\")\nStart-Sleep 300\n"
        )
    } else {
        format!("sleep 300 &\necho \"$$ $! .\" > '{file}'\nwait\n")
    }
}

/// The two processes, once both have said who they are.
fn named(file: &Path) -> Option<Vec<u32>> {
    let said = std::fs::read_to_string(file).ok()?;
    let said = said.trim_end().strip_suffix('.')?;
    let pids: Result<Vec<u32>, _> = said.split_whitespace().map(str::parse).collect();
    Some(pids.unwrap())
}

fn alive(pid: u32) -> bool {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().unwrap();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let gone = [ProcessStatus::Zombie, ProcessStatus::Dead];
    system
        .process(pid)
        .is_some_and(|process| !gone.contains(&process.status()))
}

/// The helper's side: a session with a command that runs, and then the panic.
async fn helper(
    host: HostHandle,
    shown: Screen,
    streams: mpsc::Sender<DuplexStream>,
    falls: oneshot::Sender<()>,
    place: String,
    folder: PathBuf,
) {
    let invite = loop {
        let text = shown.0.lock().unwrap().clone();
        let invite = text
            .split_whitespace()
            .find_map(|word| Invite::decode(word).ok());
        match invite {
            Some(invite) => break invite,
            None => tokio::time::sleep(Duration::from_millis(10)).await,
        }
    };
    let (near, far) = tokio::io::duplex(64 * 1024);
    streams.send(near).await.unwrap();
    drop(streams);
    let key = DeviceKey::load_or_create(&folder.join("device_key")).unwrap();
    let pending = open(far, &invite, &key, "anna@laptop").await.unwrap();
    // The request has to be there before the answer.
    while !shown.0.lock().unwrap().contains("six-digit") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    host.decide(Decision::Code(pending.code())).await;
    let session = pending.approved(&folder.join("helper")).await.unwrap();
    let file = folder.join("processes");
    let limit = Duration::from_secs(600);
    let runs = async {
        let (out, _taken) = mpsc::channel(64);
        let _ = session.exec(None, &two_processes(&file), limit, out).await;
    };
    let fails = async {
        while named(&file).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        match place.as_str() {
            "core" | "beside" => falls.send(()).unwrap(),
            #[cfg(debug_assertions)]
            "task" => host.plant_a_panic(reach_host::PanicAt::Outside),
            #[cfg(debug_assertions)] // No other build can plant one.
            "request" => host.plant_a_panic(reach_host::PanicAt::Work),
            #[cfg(debug_assertions)]
            "disk" => {
                host.plant_a_panic(reach_host::PanicAt::Disk);
                let (from, to) = (folder.join("from"), folder.join("to"));
                std::fs::write(&from, "content").unwrap();
                let pushed = session.push(&from, to.to_str().unwrap(), false).await;
                assert!(pushed.is_err() && !to.exists());
            }
            _ => {}
        }
        let text = if place == "screen" {
            format!("echo {FALLS}")
        } else {
            "echo spoken".to_owned()
        };
        let (out, _taken) = mpsc::channel(64);
        let ran = session.exec(None, &text, limit, out).await;
        if place == "disk" {
            // The session went on.
            ran.unwrap();
            host.disconnect().await;
        }
    };
    tokio::join!(runs, fails);
}

/// The program that the tests start: this test program once more.
#[test]
fn the_program_with_a_host_that_panics() {
    let Ok(place) = std::env::var(WHERE) else {
        return;
    };
    let folder = PathBuf::from(std::env::var_os(FOLDER).unwrap());
    catches_panics();
    let code = on_a_runtime(async {
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            audit_dir: folder.join("host"),
            command_files: Some(folder.join("command_files")),
        };
        let (streams, near) = mpsc::channel(1);
        let (fall, falls) = oneshot::channel();
        let connector = Streams {
            near,
            falls: ["core", "beside"]
                .contains(&place.as_str())
                .then_some(falls),
            is_beside: place == "beside",
        };
        let (handle, events) = Host::start_with(config, connector).await.unwrap();
        let screen = Screen::default();
        let shown = screen.clone();
        let helper = tokio::spawn(helper(handle.clone(), shown, streams, fall, place, folder));
        let keyboard = BufReader::new(tokio::io::stdin());
        let code = attend(handle, events, keyboard, screen, std::future::pending()).await;
        // It has a hold on the host too, until its session is over.
        let _ = timeout(PATIENCE / 6, helper).await;
        code
    });
    let code = if code == ExitCode::SUCCESS { 0 } else { 1 };
    std::process::exit(code);
}

/// The end of the program, which is killed if it has none.
fn end_of(program: &mut Child) -> Option<ExitStatus> {
    let end = Instant::now() + PATIENCE;
    while Instant::now() < end {
        if let Some(status) = program.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    program.kill().unwrap();
    program.wait().unwrap();
    None
}

/// Starts a program that panics there, and gives what it said.
fn panics_in(place: &str) -> (Option<ExitStatus>, String) {
    let folder = tempfile::tempdir().unwrap();
    let said = folder.path().join("said");
    let test = "cmd::host::tests::panics::the_program_with_a_host_that_panics";
    let mut program = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(WHERE, place)
        .env(FOLDER, folder.path())
        // Held open until the end, and never written to.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .unwrap();
    let keyboard = program.stdin.take();
    let status = end_of(&mut program);
    drop(keyboard);
    let pids = named(&folder.path().join("processes")).expect("no command ran");
    let end = Instant::now() + PATIENCE / 6;
    while let Some(pid) = pids.iter().find(|pid| alive(**pid)) {
        assert!(Instant::now() < end, "{place}: process {pid} is left");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The directory of the commands goes with the host. After a panic of the host
    // core Windows can be at the end of a command still.
    if place != "core" || cfg!(unix) {
        let left = std::fs::read_dir(folder.path().join("command_files")).unwrap();
        let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert!(left.is_empty(), "{place}: {left:?}");
    }
    let mut logs = std::fs::read_dir(folder.path().join("host")).unwrap();
    let log = std::fs::read_to_string(logs.next().unwrap().unwrap().path()).unwrap();
    let last = log.lines().last().unwrap();
    let reason = match place {
        "core" => None,
        "request" => Some("the host failed under command 2"),
        "disk" => Some("host disconnected"),
        _ => Some("the host failed"),
    };
    match reason {
        Some(reason) => assert!(last.contains(&format!("\"{reason}\"")), "{place}: {last}"),
        // It is not closed.
        None => assert!(!log.contains("session_closed"), "{place}: {last}"),
    }
    let said = std::fs::read_to_string(said).unwrap();
    assert!(said.contains("panicked at"), "{place}: {said}");
    assert!(!said.contains("foreign-text-or-a-secret"), "{said}");
    (status, said)
}

/// Security invariant 6: the front end is gone, the one who reads the keyboard is
/// not, and the commands and the program end all the same.
#[test]
fn invariant_6_a_panic_of_the_front_end_ends_the_commands_and_the_program() {
    let (status, said) = panics_in("screen");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(1), "{said}");
    // No more than that: something a command left behind can have got away, and let
    // the helper in by another way (threat 12).
    let sentence = "reachshell: an error in this program ended the host and, if there was one, \
                    the session; the helper has no access to this computer through reachshell \
                    any more\n";
    assert!(said.ends_with(sentence), "{said}");
}

#[test]
fn invariant_6_a_panic_of_the_host_core_ends_the_commands_and_is_said() {
    let (status, said) = panics_in("core");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(said.contains(PROGRAM_FAILED), "{said}");
}

/// A connection beside the one of the session, which the host only refuses.
#[test]
fn a_panic_in_a_connection_beside_the_session_ends_the_host() {
    let (status, said) = panics_in("beside");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(said.contains(PROGRAM_FAILED), "{said}");
}

/// The task of a request, outside of what looks after it.
#[cfg(debug_assertions)]
#[test]
fn a_task_that_is_lost_ends_the_host() {
    let (status, said) = panics_in("task");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(said.contains(PROGRAM_FAILED), "{said}");
}

/// The live view has said why, so nothing more is said. It is no success.
#[cfg(debug_assertions)]
#[test]
fn a_session_that_ends_by_a_panic_is_no_success() {
    let (status, said) = panics_in("request");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(1), "{said}");
    assert!(!said.contains(PROGRAM_FAILED), "{said}");
}

/// As in the app: the transfer fails, and the session goes on until somebody ends it.
#[cfg(debug_assertions)]
#[test]
fn a_panic_in_a_step_on_the_disk_fails_only_that_step() {
    let (status, said) = panics_in("disk");
    let status = status.expect("the program hangs");
    assert_eq!(status.code(), Some(0), "{said}");
    assert!(said.contains("planted.rs"), "{said}");
    assert!(!said.contains(PROGRAM_FAILED), "{said}");
}

/// Nobody may take the words, and nobody sees any more what the commands do.
#[tokio::test]
async fn invariant_5_a_panic_disconnects_before_it_says_anything() {
    let folder = tempfile::tempdir().unwrap();
    let config = HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        audit_dir: folder.path().join("host"),
        command_files: Some(folder.path().join("command_files")),
    };
    let (_streams, near) = mpsc::channel(1);
    let (host, _events) = Host::start_with(
        config,
        Streams {
            near,
            falls: None,
            is_beside: false,
        },
    )
    .await
    .unwrap();
    let (goes_on, waits) = std::sync::mpsc::channel::<()>();
    let panics = host.for_a_panic_hook();
    std::thread::spawn(move || {
        disconnects_and_says(Some(&panics), || {
            // Words that nobody takes.
            let _ = waits.recv_timeout(PATIENCE * 4);
        });
    });
    let closed = timeout(PATIENCE / 3, host.closed()).await;
    assert!(closed.is_ok(), "the host goes on while it is said");
    drop(goes_on);
}
