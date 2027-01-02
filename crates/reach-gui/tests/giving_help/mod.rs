//! An app that gives help (`examples/gives_help.rs`), and in the place of the
//! command-line program that came with it one that stands in
//! (`examples/session_process.rs`), all in a directory of the test.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use reach_e2e::process::alive;
use tempfile::TempDir;

use crate::common::example;

/// The longest any step takes before it counts as stuck.
const PATIENCE: Duration = Duration::from_secs(90);

pub struct World {
    place: TempDir,
}

/// A session process that was started, by what it said of itself.
#[derive(Debug)]
#[allow(dead_code)] // Not every test file looks at all of it.
pub struct Started {
    pub number: u32,
    pub program: PathBuf,
    pub directory: PathBuf,
    /// The names of those of ours that it was given.
    pub variables: Vec<String>,
}

impl World {
    pub fn new() -> Self {
        let world = Self {
            place: tempfile::tempdir().unwrap(),
        };
        for directory in ["home", "run", "told"] {
            std::fs::create_dir(world.place.path().join(directory)).unwrap();
        }
        world
    }

    /// Without the links in the way to it.
    pub fn at(&self, name: &str) -> PathBuf {
        let place = self.place.path();
        if cfg!(windows) {
            return place.join(name);
        }
        place.canonicalize().unwrap().join(name)
    }

    /// Puts one that stands in for the program into this folder.
    pub fn plants(&self, folder: &str) -> PathBuf {
        let folder = self.at(folder);
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder
            .join("reachshell")
            .with_extension(std::env::consts::EXE_EXTENSION);
        let stand_in = example("session_process");
        // On Linux a copy cannot be started as long as another test, which is starting a
        // program, has it open.
        #[cfg(unix)]
        std::os::unix::fs::symlink(stand_in, &program).unwrap();
        #[cfg(windows)]
        std::fs::copy(stand_in, &program).unwrap();
        program
    }

    /// An app in this folder as it is unpacked: the path of its own file, and that of the
    /// program that came with it.
    pub fn unpacks(&self, folder: &str) -> (PathBuf, PathBuf) {
        let program = if cfg!(windows) {
            self.plants(&format!("{folder}\\command-line"))
        } else {
            self.plants(folder)
        };
        let app = self.at(folder).join("reachshell-app");
        std::fs::write(&app, "").unwrap();
        (app, program)
    }

    /// Starts it. It has said whether it can connect, and the screen that led to, when
    /// this returns. `first` comes before all else in its search path.
    pub fn gives_help(&self, app: &Path, first: Option<&Path>) -> App {
        let mut command = self.command("gives_help", app, first);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let (tell, said) = channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        let input = child.stdin.take().unwrap();
        let mut app = App {
            child,
            input,
            said,
            can_connect: false,
            screen: String::new(),
        };
        app.can_connect = app.line() == "can connect: true";
        app.screen = app.line();
        app
    }

    /// What the side of a helper of this app says, with these rights
    /// (`examples/helper_side.rs`).
    #[allow(dead_code)] // Only `program.rs` asks.
    pub fn side_of(&self, app: &Path, first: Option<&Path>, rights: &str) -> String {
        let mut command = self.command("helper_side", app, first);
        let output = command.arg(rights).stdin(Stdio::null()).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .replace("\r\n", "\n")
    }

    /// This helper program in this world, for this app.
    fn command(&self, program: &str, app: &Path, first: Option<&Path>) -> Command {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let first = first.map(Path::to_owned).into_iter();
        let path = std::env::join_paths(first.chain(std::env::split_paths(&path)));
        let mut command = Command::new(example(program));
        command
            .arg(app)
            .arg(self.at("config"))
            .arg(self.at("state"))
            .env("PATH", path.unwrap())
            .env("HOME", self.at("home"))
            .env("USERPROFILE", self.at("home"))
            // As short as it can be: the path of a socket has room for 104 bytes.
            .env("XDG_RUNTIME_DIR", self.place.path().join("run"))
            .env("STAND_IN_TELLS", self.at("told"))
            .env("REACHSHELL_RELAY_TOKEN", "made-up");
        command
    }

    /// Every session process that was started.
    pub fn started(&self) -> Vec<Started> {
        let told = std::fs::read_dir(self.at("told")).unwrap();
        let told = told.map(|entry| entry.unwrap().path());
        let started = told.filter(|path| path.extension().is_some_and(|it| it == "started"));
        let started = started.map(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            let all = |what: &str| -> Vec<String> {
                let lines = text.lines().filter_map(|line| line.strip_prefix(what));
                lines.map(str::to_owned).collect()
            };
            Started {
                number: all("number ")[0].parse().unwrap(),
                program: all("program ")[0].clone().into(),
                directory: all("directory ")[0].clone().into(),
                variables: all("variable "),
            }
        });
        started.collect()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for started in self.started() {
            started.ends();
        }
    }
}

impl Started {
    /// Ends it by its number, if it is still there, and waits until it runs no more.
    pub fn ends(&self) {
        let end = Instant::now() + PATIENCE;
        if alive(self.number) {
            kill("KILL", self.number);
        }
        while alive(self.number) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Sends this signal to a process that a test started. Windows knows one.
pub fn kill(signal: &str, number: u32) {
    let number = number.to_string();
    let mut command = if cfg!(windows) {
        let mut command = Command::new("taskkill");
        command.args(["/F", "/PID", &number]);
        command
    } else {
        let mut command = Command::new("/bin/kill");
        command.args(["-s", signal, &number]);
        command
    };
    let _ = command.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

pub struct App {
    child: Child,
    input: ChildStdin,
    said: Receiver<String>,
    /// Whether "Connect" was offered.
    pub can_connect: bool,
    /// The screen that it led to.
    pub screen: String,
}

#[cfg_attr(windows, allow(dead_code))] // How it ends is tested on Unix.
impl App {
    pub fn line(&self) -> String {
        let line = self.said.recv_timeout(PATIENCE);
        line.expect("the app says nothing")
    }

    pub fn tell(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
    }

    pub fn number(&self) -> u32 {
        self.child.id()
    }

    pub fn is_there(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Waits for its end.
    pub fn ended(&mut self) -> ExitStatus {
        let end = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < end, "the app goes on");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
