//! Starting a session process, against a program that stands in for one
//! (`examples/stand_in.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_client::ipc::LocalSockets;
use reach_client::start::{
    CODE, NAME_IN_USE, OTHER_VERSION, SESSION_START_VERSION, START_PATIENCE, StartError,
    StartRequest, Started, Withheld, default_name, start_session, start_session_with,
};
use reach_proto::ids::SessionId;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, MutexGuard};
use tokio::time::timeout;
use zeroize::Zeroizing;

/// The longest any step of a test takes before it counts as stuck.
const PATIENCE: Duration = Duration::from_secs(60);

const INVITE: &str = "a made-up text in the place of an invite";

/// One child at a time: a pipe that is being made for one must not be inherited by
/// another, which would keep it open (macOS has no atomic way).
static ONE: Mutex<()> = Mutex::const_new(());

/// The program that stands in. A `cargo test` of the whole package builds it; with
/// one test file named it is that of the last such run, so an old one is refused.
fn stand_in() -> PathBuf {
    let name = Path::new("examples")
        .join("stand_in")
        .with_extension(std::env::consts::EXE_EXTENSION);
    // How deep a test program is below the directory of the build is up to cargo.
    let path = std::env::current_exe()
        .unwrap()
        .ancestors()
        .map(|directory| directory.join(&name))
        .find(|path| path.is_file())
        .expect("it is not built: test the whole package");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/stand_in.rs");
    let modified = |path: &Path| path.metadata().and_then(|found| found.modified());
    let built = modified(&path).unwrap();
    assert!(
        modified(&source).unwrap() <= built,
        "it is old: test the whole package"
    );
    path
}

/// What a test starts a child with, and where the child tells what it got.
struct World {
    program: PathBuf,
    given: Vec<(OsString, OsString)>,
    sockets: LocalSockets,
    listener: TcpListener,
    dir: TempDir,
    _one: MutexGuard<'static, ()>,
}

impl World {
    /// For a child that says `says` and then ends, or `stays`.
    async fn new(says: &str, stays: bool) -> Self {
        let one = ONE.lock().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let given = [
            ("STAND_IN_TELLS", address.as_str()),
            ("STAND_IN_SAYS", says),
            ("STAND_IN_STAYS", if stays { "yes" } else { "no" }),
        ];
        let dir = tempfile::tempdir().unwrap();
        Self {
            program: stand_in(),
            given: given
                .map(|(name, value)| (name.into(), value.into()))
                .into(),
            sockets: LocalSockets::at(&dir.path().join("run")),
            listener,
            dir,
            _one: one,
        }
    }

    fn request(&self) -> StartRequest<'_> {
        StartRequest {
            program: &self.program,
            name: "fw",
            label: "anna@laptop",
            withheld: Withheld::Prefix("REACHSHELL_"),
            directory: None,
            given: &self.given,
        }
    }

    async fn start_alone(&self) -> Result<Started, StartError> {
        let invite = Zeroizing::new(INVITE.to_owned());
        let request = self.request();
        let started = start_session(&request, &invite, &self.sockets);
        timeout(PATIENCE, started).await.expect("it goes on")
    }

    /// With the child, which answers only when the test has heard what it got.
    async fn start(&self) -> (Result<Started, StartError>, Child) {
        tokio::join!(self.start_alone(), self.child())
    }

    /// Why there is no session, and the child.
    async fn fails(&self) -> (StartError, Child) {
        let (started, child) = self.start().await;
        (started.err().expect("no session"), child)
    }

    async fn child(&self) -> Child {
        let accepted = timeout(PATIENCE, self.listener.accept()).await;
        let (stream, _) = accepted.expect("no child").unwrap();
        let mut stream = BufReader::new(stream);
        let mut got = Vec::new();
        loop {
            let mut line = String::new();
            let read = timeout(PATIENCE, stream.read_line(&mut line)).await;
            assert_ne!(read.expect("it says no more").unwrap(), 0, "{got:?}");
            if line == "that is all\n" {
                stream.write_all(b"!").await.unwrap();
                return Child { got, stream };
            }
            got.push(line.trim_end().to_owned());
        }
    }
}

/// The child of a test, with what it got.
struct Child {
    got: Vec<String>,
    stream: BufReader<TcpStream>,
}

impl Child {
    fn all(&self, what: &str) -> Vec<&str> {
        self.got
            .iter()
            .filter_map(|line| line.strip_prefix(what))
            .collect()
    }

    #[cfg(unix)]
    fn number(&self) -> rustix::process::Pid {
        let number = self.all("number ")[0].parse().unwrap();
        rustix::process::Pid::from_raw(number).unwrap()
    }

    /// Waits until it is gone: the system then closes its connection, on Windows
    /// as one that was reset.
    async fn is_gone(&mut self) {
        let mut line = String::new();
        let read = timeout(PATIENCE, self.stream.read_line(&mut line)).await;
        let read = read.expect("the child lives on");
        let gone = match &read {
            Ok(read) => *read == 0,
            Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
        };
        assert!(gone, "{read:?}, {line:?}");
    }
}

#[test]
fn the_usual_name_is_host_and_the_first_four_characters() {
    let id = SessionId::from_bytes([0xa1; 16]);
    assert_eq!(default_name(&id), "host-a1a1");
}

#[test]
fn the_patience_is_a_minute() {
    assert_eq!(START_PATIENCE, Duration::from_secs(60));
}

#[tokio::test]
async fn a_child_that_says_its_code_gives_the_code() {
    let world = World::new(&format!("{CODE}483921\n"), true).await;
    let (started, mut child) = world.start().await;
    let started = started.expect("a session");
    assert_eq!(started.code.to_string(), "483921");
    assert!(started.in_place_of_note.is_none());

    // The session process stays when the start is over.
    let mut line = String::new();
    let more = child.stream.read_line(&mut line);
    let more = timeout(Duration::from_millis(500), more).await;
    assert!(more.is_err(), "it ended with the start");
    end(&child);
    child.is_gone().await;
}

/// Ends a child that is meant to live on.
fn end(child: &Child) {
    #[cfg(unix)]
    rustix::process::kill_process(child.number(), rustix::process::Signal::KILL).unwrap();
    #[cfg(windows)]
    {
        let number = child.all("number ")[0];
        let ended = std::process::Command::new("taskkill")
            .args(["/F", "/PID", number])
            .output()
            .unwrap();
        assert!(ended.status.success(), "{ended:?}");
    }
}

/// A session process that cannot leave a note still has a session: that comes with
/// the code.
#[tokio::test]
async fn what_is_in_the_place_of_a_note_comes_with_the_code() {
    let world = World::new(&format!("{CODE}483921\n"), false).await;
    let notes = world.dir.path().join("notes");
    let sockets = world.sockets.clone();
    #[cfg(windows)]
    let sockets = sockets.notes_in(&notes);
    #[cfg(unix)]
    let sockets = {
        let _ = sockets;
        LocalSockets::at(&notes)
    };
    std::fs::create_dir_all(notes.join("fw.ended").join("something")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&notes, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let invite = Zeroizing::new(INVITE.to_owned());
    let request = world.request();
    let started = start_session(&request, &invite, &sockets);
    let (started, _) = tokio::join!(started, world.child());
    let (path, _) = started.unwrap().in_place_of_note.expect("a place");
    assert!(path.ends_with("fw.ended"), "{}", path.display());
}

#[tokio::test]
async fn a_child_that_says_nothing_and_ends_is_silent() {
    let world = World::new("", false).await;
    let (why, _) = world.fails().await;
    assert!(matches!(why, StartError::Silent), "{why:?}");
}

/// It goes on, so only the bound on what is read ends the reading.
#[tokio::test]
async fn a_child_that_says_too_much_is_not_believed() {
    for start in [CODE, "error ", ""] {
        let says = format!("{start}{}", "1".repeat(5000 - start.len()));
        let world = World::new(&says, true).await;
        let (why, mut child) = world.fails().await;
        assert!(matches!(why, StartError::Silent), "{why:?}");
        child.is_gone().await;
    }
}

/// What is no answer at all: the child is ended, since it has the invite.
#[tokio::test]
async fn a_child_that_says_something_else_is_ended() {
    let world = World::new("good morning\n", true).await;
    let (why, mut child) = world.fails().await;
    assert!(matches!(why, StartError::Silent), "{why:?}");
    child.is_gone().await;
}

#[tokio::test]
async fn a_child_that_never_answers_is_ended_when_the_patience_is_over() {
    let world = World::new("", true).await;
    let invite = Zeroizing::new(INVITE.to_owned());
    let request = world.request();
    let patience = Duration::from_secs(3);
    let started = start_session_with(&request, &invite, &world.sockets, patience);
    let started = timeout(PATIENCE, started);
    let (why, mut child) = tokio::join!(started, world.child());
    let why = why.expect("it goes on").err().expect("no session");
    assert!(matches!(why, StartError::Late { ended: Ok(()) }), "{why:?}");
    child.is_gone().await;
}

#[tokio::test]
async fn the_reason_of_a_child_is_told_as_it_wrote_it() {
    let world = World::new("error no host is waiting\n", false).await;
    let (why, _) = world.fails().await;
    assert!(
        matches!(&why, StartError::Told(said) if said == "no host is waiting"),
        "{why:?}"
    );
}

#[tokio::test]
async fn the_line_other_version_says_so() {
    let world = World::new(&format!("{OTHER_VERSION}\n"), false).await;
    let (why, _) = world.fails().await;
    assert!(matches!(why, StartError::OtherVersion), "{why:?}");
}

#[tokio::test]
async fn the_line_name_in_use_says_so() {
    let world = World::new(&format!("{NAME_IN_USE}\n"), false).await;
    let (why, _) = world.fails().await;
    assert!(matches!(why, StartError::NameInUse), "{why:?}");
}

#[tokio::test]
async fn a_program_that_is_not_there_is_named_as_the_reason() {
    let mut world = World::new("", false).await;
    world.program = world.dir.path().join("no-program");
    let why = world.start_alone().await.err().expect("no session");
    assert!(matches!(why, StartError::Program(_)), "{why:?}");
}

#[tokio::test]
async fn a_name_that_is_none_starts_nothing() {
    let world = World::new(&format!("{CODE}483921\n"), false).await;
    let request = StartRequest {
        name: "Not/A Name",
        ..world.request()
    };
    let invite = Zeroizing::new(INVITE.to_owned());
    let started = start_session(&request, &invite, &world.sockets).await;
    let why = started.err().expect("no session");
    assert!(
        matches!(&why, StartError::Told(said) if said.starts_with("a session name is ")),
        "{why:?}"
    );
}

#[tokio::test]
async fn a_start_that_is_dropped_ends_its_child() {
    let world = World::new("", true).await;
    let mut child = tokio::select! {
        started = world.start_alone() => Err(started.err()),
        child = world.child() => Ok(child),
    }
    .expect("it still waits");
    child.is_gone().await;
}

#[tokio::test]
async fn the_child_gets_the_number_the_name_and_the_label_and_the_invite_on_its_input_alone() {
    let world = World::new("", false).await;
    let (_, child) = world.fails().await;
    let number = format!("\"--start-version={SESSION_START_VERSION}\"");
    assert_eq!(
        child.all("argument "),
        [
            "\"session-daemon\"",
            "\"--name=fw\"",
            "\"--label=anna@laptop\"",
            &number
        ]
    );
    assert_eq!(child.all("input "), [format!("{INVITE:?}")]);
    let elsewhere = |line: &&String| !line.starts_with("input ") && line.contains(INVITE);
    assert!(!child.got.iter().any(|line| elsewhere(&line)));
}

/// This test runs itself once more, with variables that a test cannot set for
/// itself: as the program whose child is looked at.
#[tokio::test]
async fn what_is_given_arrives_although_its_prefix_is_withheld() {
    const ITSELF: &str = "what_is_given_arrives_although_its_prefix_is_withheld";
    if std::env::var_os("TEST_IS_THE_PARENT").is_none() {
        let parent = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", ITSELF])
            .env("TEST_IS_THE_PARENT", "yes")
            .env("REACHSHELL_A", "of the parent")
            .env("REACHSHELL_B", "of the parent")
            .kill_on_drop(true)
            .output();
        let ended = timeout(PATIENCE, parent).await.expect("it goes on");
        let ended = ended.unwrap();
        let said = String::from_utf8_lossy(&ended.stdout);
        assert!(ended.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        return;
    }
    let mut world = World::new("", false).await;
    world.given.push(("REACHSHELL_A".into(), "given".into()));
    let (_, child) = world.fails().await;
    let ours: Vec<_> = child
        .all("variable ")
        .into_iter()
        .filter(|variable| variable.starts_with("\"REACHSHELL_"))
        .collect();
    assert_eq!(ours, ["\"REACHSHELL_A=given\""]);
}

/// Whether it failed or the session ended later: an app that started many would
/// otherwise keep an entry of each in the table of processes.
#[cfg(unix)]
#[tokio::test]
async fn a_child_that_ended_leaves_no_zombie() {
    for says in ["", "code 483921\n"] {
        let world = World::new(says, false).await;
        let (started, child) = world.start().await;
        assert_eq!(started.is_ok(), !says.is_empty());
        let number = child.number();
        let by = tokio::time::Instant::now() + Duration::from_secs(5);
        // A zombie still takes a signal.
        while rustix::process::test_kill_process(number).is_ok() {
            assert!(tokio::time::Instant::now() < by, "{says:?} left a zombie");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
