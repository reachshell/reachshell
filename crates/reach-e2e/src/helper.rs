//! A helper's computer: the directories of one helper, the built `reachshell`, and the
//! session processes that run there. They are real ones, each started by the app of the
//! test or by the command line, and none outlives its test.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;

use reach_app::Store;
use reach_client::ipc::LocalSockets;
use reach_client::ipc::frame::{Reply, Request};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::setup::RelaySetup;
use sysinfo::Signal;
use tempfile::TempDir;

use crate::process;
use crate::rig::{all_replies, within};

/// Where a session process looks for the sockets. Of each test another one, so it tells
/// whose a process is.
const RUNTIME_DIR: &str = "REACHSHELL_RUNTIME_DIR";

/// The built command-line program. No test is skipped without it: it fails.
pub fn reachshell() -> PathBuf {
    let own = std::env::current_exe().unwrap();
    reachshell_for(&own)
}

/// Beside the program of the test, or in the directory of the whole build, where cargo
/// puts that one some levels below.
fn reachshell_for(test: &Path) -> PathBuf {
    let name = format!("reachshell{}", std::env::consts::EXE_SUFFIX);
    let is_below = |dir: &&Path| {
        let dir = dir.file_name();
        dir.is_some_and(|dir| dir == "deps" || dir == "build")
    };
    let of_the_build = test.ancestors().find(is_below).and_then(Path::parent);
    let places = [test.parent(), of_the_build].into_iter().flatten();
    let found = places.map(|dir| dir.join(&name)).find(|at| at.is_file());
    found.unwrap_or_else(|| {
        panic!("the program is not built: run `cargo build -p reachshell --locked` first")
    })
}

pub struct HelperComputer {
    pub dir: Arc<TempDir>,
    pub program: PathBuf,
}

impl HelperComputer {
    /// None for root, whose `reachshell` takes no place from a test: it then says so.
    pub fn new() -> Option<Self> {
        if cfg!(unix) && reach_host::is_elevated() {
            let line = "SKIPPED: run as root, reachshell reads no places of a test\n";
            let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
            return None;
        }
        Some(Self {
            dir: Arc::new(tempfile::tempdir().unwrap()),
            program: reachshell(),
        })
    }

    pub fn place(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Where the sockets are.
    pub fn run_dir(&self) -> PathBuf {
        self.place("run")
    }

    pub fn device_key(&self) -> PathBuf {
        self.place("device_key")
    }

    pub fn logs(&self) -> PathBuf {
        self.place("helper")
    }

    /// The settings of the app, as it keeps them.
    pub fn store(&self) -> Store {
        Store::new(Some(self.place("settings")), None)
    }

    /// Keeps a setup text, as an earlier run of the app would have.
    pub fn has_relay(&self, relay: &str, token: Option<&str>) {
        let setup = RelaySetup {
            relay: RelayUrl::parse(relay).unwrap(),
            access_token: token.map(|token| AccessToken::parse(token).unwrap()),
        };
        self.store().store(&setup.encode()).unwrap();
    }

    fn places(&self) -> [(&'static str, PathBuf); 3] {
        [
            (RUNTIME_DIR, self.run_dir()),
            ("REACHSHELL_DEVICE_KEY", self.device_key()),
            ("REACHSHELL_AUDIT_DIR", self.logs()),
        ]
    }

    /// Runs the command-line program to its end, as the agent does.
    pub async fn reachshell(&self, args: &[&str]) -> Output {
        let mut command = tokio::process::Command::new(&self.program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("REACHSHELL_") {
                command.env_remove(name);
            }
        }
        let output = command
            .args(args)
            .envs(self.places())
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        within("the command-line program to end", output)
            .await
            .unwrap()
    }

    /// All that the session process of this name answers.
    pub async fn ask(&self, name: &str, request: Request) -> Vec<Reply> {
        all_replies(&LocalSockets::at(&self.run_dir()), name, request).await
    }

    /// Which log the process of this session says is its own.
    pub async fn log_of(&self, name: &str) -> PathBuf {
        match &self.ask(name, Request::Log).await[..] {
            [Reply::Log { path, .. }] => path.into(),
            other => panic!("{other:?}"),
        }
    }

    /// The process of this session.
    pub fn session_process(&self, name: &str) -> SessionNumber {
        let wanted = OsString::from(format!("--name={name}"));
        let mut found = self.children();
        found.retain(|child| child.arguments.contains(&wanted));
        assert_eq!(found.len(), 1, "one session process has the name {name}");
        let number = found.remove(0);
        eprintln!("session process {} is {name}", number.pid);
        number
    }

    /// What this program has started for this helper, and runs.
    fn children(&self) -> Vec<SessionNumber> {
        let mut variable = OsString::from(format!("{RUNTIME_DIR}="));
        variable.push(self.run_dir());
        process::children_with(&variable)
            .into_iter()
            .map(|(pid, arguments, environment)| SessionNumber {
                pid,
                arguments,
                environment,
            })
            .collect()
    }
}

impl Drop for HelperComputer {
    fn drop(&mut self) {
        // No session process outlives its test, however that ends.
        for child in self.children() {
            process::signals(child.pid, Signal::Kill);
        }
    }
}

/// A process that this test has started, by its number.
pub struct SessionNumber {
    pub pid: u32,
    /// What everyone on this computer can read of it.
    pub arguments: Vec<OsString>,
    /// And what its user can.
    pub environment: Vec<OsString>,
}

impl SessionNumber {
    /// Ends it at once, without a word of it.
    pub fn kill(&self) {
        process::signals(self.pid, Signal::Kill);
    }

    /// Stops it, as a debugger does.
    #[cfg(unix)]
    pub fn stop(&self) {
        process::signals(self.pid, Signal::Stop);
    }

    #[cfg(unix)]
    pub fn goes_on(&self) {
        process::signals(self.pid, Signal::Continue);
    }

    /// Waits until it has ended.
    pub async fn over(&self) {
        process::assert_gone(&[self.pid]).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_is_found_from_wherever_cargo_puts_a_test() {
        let dir = tempfile::tempdir().unwrap();
        let name = format!("reachshell{}", std::env::consts::EXE_SUFFIX);
        let built = dir.path().join(name);
        std::fs::write(&built, "").unwrap();
        for test in ["app", "deps/app-1", "build/reach-e2e/1/out/app-1"] {
            assert_eq!(reachshell_for(&dir.path().join(test)), built, "{test}");
        }
    }

    #[test]
    #[should_panic(expected = "run `cargo build -p reachshell --locked` first")]
    fn without_the_program_a_test_fails_and_says_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        reachshell_for(&dir.path().join("deps/app-1"));
    }
}
