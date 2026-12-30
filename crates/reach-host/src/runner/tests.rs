//! What happens while a command is being started, which takes a start that a
//! test can hold; where commands start, and how their files are removed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::{Arc, Mutex, mpsc as threads};
use std::time::{Duration, Instant};

use reach_audit::Exit;
use reach_proto::exec::Shell;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::{Chunk, CommandSpec, RunError, Runner, START_WAIT, Script, usable_home};

/// Longest a test waits for anything before it counts as hung: the bound of the
/// tests that start real processes for the app, its `VIEW_DEADLINE` of 10 s and
/// 3 s more.
pub(crate) const PATIENCE: Duration = Duration::from_secs(13);

/// A command that writes which processes it is, itself and a child of it, into
/// `file`, and stays.
pub(crate) fn two_processes(file: &Path) -> (Shell, String) {
    let file = file.display();
    if cfg!(windows) {
        let text = format!(
            "$c = Start-Process ping.exe -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden -PassThru\n\
             [IO.File]::WriteAllText('{file}', \"$PID $($c.Id) .\")\nStart-Sleep 60\n"
        );
        (Shell::Powershell, text)
    } else {
        let text = format!("sleep 60 &\necho \"$$ $! .\" > '{file}'\nwait\n");
        (Shell::Sh, text)
    }
}

/// Waits, blocking the thread, for the two processes and checks that they run.
pub(crate) fn both_run(file: &Path) -> Vec<u32> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let said = std::fs::read_to_string(file).unwrap_or_default();
        // The dot is written last.
        if let Some(said) = said.trim_end().strip_suffix('.') {
            let pids: Vec<u32> = said
                .split_whitespace()
                .map(|pid| pid.parse().unwrap())
                .collect();
            assert_eq!(pids.len(), 2, "{said}");
            assert!(pids.iter().all(|&pid| alive(pid)), "{pids:?}");
            return pids;
        }
        assert!(Instant::now() < deadline, "no report of the processes");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the system still has a running process with this ID.
fn alive(pid: u32) -> bool {
    let mut query = std::process::Command::new(if cfg!(windows) { "tasklist" } else { "ps" });
    if cfg!(windows) {
        query.args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]);
    } else {
        query.args(["-o", "stat=", "-p", &pid.to_string()]);
    }
    let output = query.output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    if cfg!(windows) {
        assert!(output.status.success(), "tasklist failed");
        text.contains(&format!("\"{pid}\""))
    } else {
        !text.trim().is_empty() && !text.trim().starts_with('Z')
    }
}

/// Waits, blocking the thread, until none of them is left.
pub(crate) fn all_gone(pids: &[u32]) {
    let deadline = Instant::now() + PATIENCE;
    while let Some(pid) = pids.iter().find(|&&pid| alive(pid)) {
        assert!(Instant::now() < deadline, "process {pid} is still alive");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Holds every start of a process from now on, once that process is there. Each
/// [`HeldStart::let_go`] lets one go on, and dropping this lets all of them.
pub(crate) struct HeldStart {
    held: Mutex<threads::Receiver<()>>,
    go_on: threads::Sender<()>,
}

impl HeldStart {
    pub(crate) fn of(runner: &Runner) -> Self {
        let (holding, held) = threads::channel();
        let (go_on, released) = threads::channel::<()>();
        let released = Mutex::new(released);
        runner.before_a_group_is_known(Arc::new(move || {
            // Nobody listens once the test is over.
            let _ = holding.send(());
            let _ = released.lock().unwrap().recv();
        }));
        Self {
            held: Mutex::new(held),
            go_on,
        }
    }

    /// Waits, blocking the thread, until a start is held.
    pub(crate) fn is_held(&self) {
        let held = self.held.lock().unwrap();
        held.recv_timeout(PATIENCE).expect("a process is started");
    }

    pub(crate) fn let_go(&self) {
        self.go_on.send(()).unwrap();
    }
}

/// Runs `call` on a thread of its own, which no runtime knows. What comes back
/// says when it has returned.
pub(crate) fn on_a_plain_thread(call: impl FnOnce() + Send + 'static) -> threads::Receiver<()> {
    let (done, returned) = threads::channel();
    std::thread::spawn(move || {
        call();
        let _ = done.send(());
    });
    returned
}

type Run = JoinHandle<Result<Exit, RunError>>;

fn start(runner: &Arc<Runner>, file: &Path) -> (Run, mpsc::Receiver<Chunk>) {
    let (out, chunks) = mpsc::channel(64);
    let (shell, text) = two_processes(file);
    let spec = CommandSpec {
        seq: 1,
        shell: Some(shell),
        text,
        // Never what ends it here.
        timeout: Duration::from_secs(600),
    };
    let runner = Arc::clone(runner);
    (
        tokio::spawn(async move { runner.run(spec, out).await }),
        chunks,
    )
}

/// Security invariant 6, for a command whose process is there and which the
/// runner does not know yet: everything else is killed at once, and it as soon
/// as it is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invariant_6_a_command_that_is_being_started_does_not_escape_kill_all() {
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Runner::in_directory(&dir.path().join("command_files")).unwrap());
    let (first, _chunks) = start(&runner, &dir.path().join("first"));
    let running = both_run(&dir.path().join("first"));

    let slow = HeldStart::of(&runner);
    let (second, _more) = start(&runner, &dir.path().join("second"));
    slow.is_held();
    let starting = both_run(&dir.path().join("second"));

    let killer = Arc::clone(&runner);
    let returned = on_a_plain_thread(move || killer.kill_all());
    returned
        .recv_timeout(PATIENCE)
        .expect("a start that takes long holds nobody up");
    all_gone(&running);
    assert!(starting.iter().all(|&pid| alive(pid)), "{starting:?}");

    slow.let_go();
    all_gone(&starting);
    assert_eq!(first.await.unwrap().unwrap(), Exit::Killed);
    let ended = second.await.unwrap();
    assert!(matches!(ended, Err(RunError::Closed)), "{ended:?}");
    assert_eq!(runner.groups().starting, 0);
}

/// A start that began after `kill_all` starts nothing: no process is there even
/// for a moment.
#[tokio::test]
async fn nothing_is_started_once_everything_was_killed() {
    let dir = tempfile::tempdir().unwrap();
    let runner = Runner::in_directory(&dir.path().join("command_files")).unwrap();
    let (started, starts) = threads::channel();
    runner.before_a_group_is_known(Arc::new(move || started.send(()).unwrap()));
    runner.kill_all();
    let (program, argument) = if cfg!(windows) {
        ("cmd.exe", "/C")
    } else {
        ("sh", "-c")
    };
    let mut command = tokio::process::Command::new(program);
    command.args([argument, "exit 0"]);
    // Past the check `run` makes before it writes the command's file.
    assert!(matches!(runner.start(command), Err(RunError::Closed)));
    assert!(starts.try_recv().is_err(), "a process was started");
}

/// Waiting for a start has an end, also if the start has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_wait_for_a_start_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Runner::in_directory(&dir.path().join("command_files")).unwrap());
    let slow = HeldStart::of(&runner);
    let (run, _chunks) = start(&runner, &dir.path().join("file"));
    slow.is_held();
    let waiter = Arc::clone(&runner);
    let began = Instant::now();
    let returned = on_a_plain_thread(move || {
        waiter.kill_all();
        waiter.wait_for_starts();
    });
    let returned = returned.recv_timeout(PATIENCE);
    let took = began.elapsed();
    slow.let_go();
    returned.expect("the wait ends");
    assert!(took >= START_WAIT, "{took:?}");
    let _ = run.await.unwrap();
}

/// The home directory comes from the environment, which can say anything.
#[test]
fn only_a_home_directory_that_is_there_is_where_commands_start() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_owned();
    assert_eq!(usable_home(Some(home.clone())), home);
    let file = home.join("file");
    std::fs::write(&file, "").unwrap();
    // The relative one is a directory: the tests run in that of the crate.
    for unusable in [
        None,
        Some("src".into()),
        Some(home.join("none")),
        Some(file),
    ] {
        assert_eq!(
            usable_home(unusable.clone()),
            std::env::temp_dir(),
            "{unusable:?}"
        );
    }
}

fn script(dir: &Path) -> Script {
    Script::create(dir, Shell::Sh, b"exit 0").unwrap()
}

#[tokio::test(start_paused = true)]
async fn the_file_of_a_command_is_removed_without_a_wait() {
    let dir = tempfile::tempdir().unwrap();
    let began = tokio::time::Instant::now();
    let there = script(dir.path());
    let path = there.path.to_path_buf();
    there.remove().await;
    assert!(!path.exists());
    // A command may have removed its own.
    let gone = script(dir.path());
    std::fs::remove_file(&gone.path).unwrap();
    gone.remove().await;
    assert_eq!(began.elapsed(), Duration::ZERO);
}

/// Unix: a directory that nothing can be removed from stands for the file
/// that a dying process holds open, which only Windows knows.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_file_that_cannot_be_removed_yet_is_waited_for() {
    use std::os::unix::fs::PermissionsExt;
    // Root removes from a directory whatever its mode.
    if super::is_elevated() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mode = |mode| {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let held = script(dir.path());
    let path = held.path.to_path_buf();
    mode(0o500);
    let mut removing = Box::pin(held.remove());
    let early = tokio::time::timeout(super::REMOVE_RETRY * 5 / 2, &mut removing).await;
    mode(0o700);
    assert!(early.is_err(), "given up");
    assert!(path.exists());
    removing.await;
    assert!(!path.exists());
}
