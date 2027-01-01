//! A relay and hosts in this process, and the built `reachshell` around them.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use reach_client::ipc::LocalSockets;
use reach_host::{Decision, Host, HostConfig, HostEvent, HostHandle};
use reach_proto::code::VerificationCode;
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use reach_relay::{OpenAdmission, Relay, RelayCore, RelayLimits};
use tempfile::TempDir;
use tokio::runtime::Runtime;

/// The longest any step of a test takes before it counts as stuck.
pub const PATIENCE: Duration = Duration::from_secs(60);

pub const BINARY: &str = env!("CARGO_BIN_EXE_reachshell");

/// One spawn at a time: a pipe that is being made for one child must not be
/// inherited by another, which would keep it open (macOS has no atomic way).
static SPAWN: Mutex<()> = Mutex::new(());

pub fn spawn(command: &mut Command) -> Child {
    let _one = SPAWN.lock().unwrap_or_else(PoisonError::into_inner);
    command.spawn().unwrap()
}

/// Runs a command to its end and to the end of both its outputs.
pub fn finish(mut command: Command, input: &[u8], limit: Duration) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command);
    drop(command);
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // A child that does not read it all closes the pipe, which is fine.
    thread::spawn(move || stdin.write_all(&input));
    let (done, waited) = mpsc::channel();
    thread::spawn(move || done.send(child.wait_with_output()));
    waited
        .recv_timeout(limit)
        .expect("the command did not end, or somebody kept its output open")
        .unwrap()
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What was on a screen, for the message of a failed test, which is a log too:
/// an invite, a setup text, a token of these tests and a code are each only
/// named. After an invite or a setup text that is not whole nothing is shown.
pub fn quiet(screen: &str) -> String {
    let mut quiet = String::new();
    for word in screen.split_inclusive(char::is_whitespace) {
        let end = word.trim_end().len();
        let (said, blank) = word.split_at(end);
        // `rss1.` holds no `rs1.`.
        let secret = ["rs1.", "rss1."].iter().find_map(|start| said.find(start));
        if let Some(at) = secret {
            quiet.push_str(&said[..at]);
            quiet.push_str("<an invite or setup text>");
            // Broken by the end of a line, most likely: what follows is of it too,
            // and how far nobody can tell.
            let text = &said[at..];
            if Invite::decode(text).is_err() && RelaySetup::decode(text).is_err() {
                quiet.push_str(" <and the rest, as it was not whole>");
                break;
            }
        } else if said.contains("-token") {
            quiet.push_str("<a token>");
        } else if said
            .split(|c: char| !c.is_ascii_digit())
            .any(|digits| digits.len() == 6)
        {
            quiet.push_str("<a code>");
        } else {
            quiet.push_str(said);
        }
        quiet.push_str(blank);
    }
    quiet
}

/// Everything of one test: a relay, and the directories of one helper.
pub struct World {
    pub runtime: Runtime,
    pub relay: String,
    relay_core: RelayCore,
    pub dir: TempDir,
    sessions: Arc<Mutex<Vec<String>>>,
}

/// The variables that name a place are not read by root, so the tests that
/// give the binary places of their own cannot run as root. They say so.
fn root_reads_no_places() -> bool {
    #[cfg(unix)]
    let root = rustix::process::geteuid().is_root();
    #[cfg(windows)]
    let root = false;
    if root {
        // Straight to the stream, so that it shows for a test that passes.
        let _ = writeln!(
            std::io::stderr(),
            "skipped {}: reachshell takes no places from the environment as root",
            thread::current().name().unwrap_or("a test")
        );
    }
    root
}

impl World {
    /// Nothing for root: see [`root_reads_no_places`].
    pub fn new() -> Option<Self> {
        (!root_reads_no_places()).then(Self::open)
    }

    /// The same without that look, for the tests of what root does.
    pub fn open() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (relay, relay_core) = runtime.block_on(async {
            let relay = Relay::bind(
                "127.0.0.1:0".parse().unwrap(),
                Arc::new(OpenAdmission),
                RelayLimits::default(),
            )
            .await
            .unwrap();
            let url = format!("ws://{}", relay.local_addr());
            let core = relay.core();
            tokio::spawn(relay.run(std::future::pending()));
            (url, core)
        });
        Self {
            runtime,
            relay,
            relay_core,
            dir: tempfile::tempdir().unwrap(),
            sessions: Arc::default(),
        }
    }

    /// The sessions of this world as its `reachshell` sees them, notes
    /// included.
    pub fn sockets(&self) -> LocalSockets {
        LocalSockets::at(&self.dir.path().join("run"))
    }

    /// The file of the note of the session `name`.
    pub fn note_file(&self, name: &str) -> PathBuf {
        let directory = if cfg!(windows) { "run/sessions" } else { "run" };
        self.dir
            .path()
            .join(directory)
            .join(format!("{name}.ended"))
    }

    /// Waits until no session process serves `name` any more.
    pub fn until_over(&self, name: &str) {
        let sockets = self.sockets();
        let deadline = Instant::now() + PATIENCE;
        while sockets.list_sessions().unwrap().iter().any(|n| n == name) {
            assert!(Instant::now() < deadline, "session {name} is still served");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until the world's relay holds no session. A host that has ended
    /// has closed its connection, which the relay learns a moment later.
    pub fn until_the_relay_holds_nothing(&self) {
        let deadline = Instant::now() + PATIENCE;
        while self.relay_core.usage().slots > 0 {
            assert!(Instant::now() < deadline, "the relay still holds a session");
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn helper_logs(&self) -> PathBuf {
        self.dir.path().join("helper")
    }

    pub fn host_logs(&self) -> PathBuf {
        self.dir.path().join("host")
    }

    /// `reachshell` with every path of this test, set on the child only.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BINARY);
        command
            .args(args)
            .env("REACHSHELL_RUNTIME_DIR", self.dir.path().join("run"))
            .env(
                "REACHSHELL_DEVICE_KEY",
                self.dir.path().join("key/device_key"),
            )
            .env("REACHSHELL_AUDIT_DIR", self.helper_logs())
            // Where a host keeps the files of its commands on Unix.
            .env("XDG_RUNTIME_DIR", self.dir.path())
            .env_remove("REACHSHELL_RELAY")
            .env_remove("REACHSHELL_RELAY_TOKEN");
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        finish(self.command(args), b"", PATIENCE)
    }

    pub fn run_with(&self, args: &[&str], input: &[u8]) -> Output {
        finish(self.command(args), input, PATIENCE)
    }

    pub fn host(&self) -> Hosted {
        self.host_at(&self.relay, None)
    }

    /// A host behind another relay than the world's.
    pub fn host_at(&self, relay: &str, token: Option<&str>) -> Hosted {
        let config = HostConfig {
            relay: RelayUrl::parse(relay).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
            audit_dir: self.host_logs(),
            command_files: Some(self.dir.path().join("command_files")),
        };
        let (handle, mut events) = self.runtime.block_on(Host::start(config)).unwrap();
        let (seen, events_seen) = mpsc::channel();
        self.runtime.spawn(async move {
            while let Some(event) = events.recv().await {
                let _ = seen.send(event);
            }
        });
        let mut hosted = Hosted {
            handle,
            events: events_seen,
            invite: String::new(),
        };
        hosted.invite = hosted.until(|event| match event {
            HostEvent::InviteReady { invite, .. } => Some(invite.to_string()),
            _ => None,
        });
        hosted
    }

    /// Remembers a session, to disconnect it when the test is over.
    pub fn remember(&self, name: &str) {
        self.sessions.lock().unwrap().push(name.to_owned());
    }

    /// `connect`, with the invite on standard input.
    pub fn connect(&self, host: &Hosted, extra: &[&str]) -> Connected {
        let mut args = vec!["connect", "-"];
        args.extend_from_slice(extra);
        let output = self.run_with(&args, host.invite.as_bytes());
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let connected = Connected::read(&text(&output.stdout));
        self.remember(&connected.name);
        connected
    }

    /// A session the host person has approved.
    pub fn session(&self, host: &mut Hosted) -> String {
        let connected = self.connect(host, &[]);
        host.approve(&self.runtime, &connected.code);
        let waited = self.run(&["wait", "-s", &connected.name]);
        assert_eq!(waited.status.code(), Some(0), "{}", text(&waited.stderr));
        connected.name
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // No session process outlives its test.
        for name in self.sessions.lock().unwrap().clone() {
            let mut command = self.command(&["disconnect", "-s", &name]);
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let _ = spawn(&mut command).wait();
        }
    }
}

/// What can stand where the audit logs go and is refused.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
pub enum Unfit {
    /// A link to a directory that would do.
    Link,
    File,
    /// This user's directory, with a mode.
    Open(u32),
}

/// Each with what the refusal says.
#[cfg(unix)]
pub const UNFIT: [(Unfit, &str); 5] = [
    (Unfit::Link, "it is a link"),
    (Unfit::File, "it is not a directory"),
    (Unfit::Open(0o720), "others can write in it (mode 720)"),
    (Unfit::Open(0o702), "others can write in it (mode 702)"),
    // Only the owner of a file may remove it there; anyone may still make one.
    (Unfit::Open(0o1777), "others can write in it (mode 777)"),
];

#[cfg(unix)]
impl Unfit {
    /// Puts it at `place`, in a directory of this user's that is made if need
    /// be.
    pub fn put(self, place: &std::path::Path) {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        fs::create_dir_all(place.parent().unwrap()).unwrap();
        let mode = |at: &std::path::Path, mode| {
            fs::set_permissions(at, fs::Permissions::from_mode(mode)).unwrap();
        };
        match self {
            Self::Link => {
                let real = place.with_extension("real");
                fs::create_dir(&real).unwrap();
                mode(&real, 0o700);
                std::os::unix::fs::symlink(&real, place).unwrap();
            }
            Self::File => fs::write(place, "").unwrap(),
            Self::Open(open) => {
                fs::create_dir(place).unwrap();
                mode(place, open);
            }
        }
    }
}

/// What `connect` said.
pub struct Connected {
    pub name: String,
    pub code: String,
}

impl Connected {
    pub fn read(said: &str) -> Self {
        let line = said.trim_end();
        let name = line.split('"').nth(1).unwrap().to_owned();
        let code = line.rsplit_once("this code: ").unwrap().1.to_owned();
        let whole = format!(
            "Session \"{name}\" is waiting for approval. Tell the person at the host this \
             code: {code}"
        );
        assert!(line == whole, "`connect` said something else as well");
        Self { name, code }
    }
}

/// A host in this process.
pub struct Hosted {
    pub handle: HostHandle,
    pub events: mpsc::Receiver<HostEvent>,
    pub invite: String,
}

impl Hosted {
    /// The next event that `pick` takes something from.
    pub fn until<T>(&mut self, mut pick: impl FnMut(&HostEvent) -> Option<T>) -> T {
        loop {
            let event = self.events.recv_timeout(PATIENCE).expect("no such event");
            if let Some(found) = pick(&event) {
                return found;
            }
        }
    }

    pub fn approve(&mut self, runtime: &Runtime, code: &str) {
        self.until(|event| matches!(event, HostEvent::ApprovalRequested { .. }).then_some(()));
        let code: VerificationCode = code.parse().unwrap();
        runtime.block_on(self.handle.decide(Decision::Code(code)));
        self.until(|event| matches!(event, HostEvent::SessionActive { .. }).then_some(()));
    }
}

/// Reads one line, with a bound.
pub fn first_line(from: impl Read + Send + 'static) -> String {
    let (done, read) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(from), &mut line);
        done.send(line)
    });
    read.recv_timeout(PATIENCE).expect("no line")
}
