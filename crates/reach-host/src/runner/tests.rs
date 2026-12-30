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

use super::{BEFORE_HOLD, Chunk, CommandSpec, RunError, Runner, START_WAIT, Script, usable_home};
#[cfg(windows)]
use super::{BEFORE_SPAWN, HOLD_ATTEMPTS};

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
    // A command may have removed its own, where nobody holds it.
    let gone = script(dir.path());
    super::let_go(&gone.held);
    std::fs::remove_file(&gone.path).unwrap();
    gone.remove().await;
    assert_eq!(began.elapsed(), Duration::ZERO);
}

/// Calls `before` with the path of each command file of this test before every
/// attempt to hold it.
fn before_hold(before: impl Fn(&Path) + Send + Sync + 'static) {
    BEFORE_HOLD.set(Some(Arc::new(before)));
}

/// Where the file of the latest command of this test is.
fn latest_file() -> impl Fn() -> std::path::PathBuf {
    let latest = Arc::new(Mutex::new(None));
    let found = Arc::clone(&latest);
    before_hold(move |path| *found.lock().unwrap() = Some(path.to_owned()));
    move || latest.lock().unwrap().take().expect("a new file")
}

/// The file of a command that waits for `go`, after its first output, is gone
/// after the run, after a run that was dropped, and after one that ended while
/// it was being started.
#[tokio::test]
async fn the_file_is_removed_after_the_run_and_after_a_dropped_run() {
    let dir = tempfile::tempdir().unwrap();
    let runner = Arc::new(Runner::in_directory(&dir.path().join("command_files")).unwrap());
    let file = latest_file();
    let go = dir.path().join("go");
    let (shell, text) = if cfg!(windows) {
        let go = go.display();
        let text = format!("'one'\nwhile (-not (Test-Path '{go}')) {{ Start-Sleep -m 20 }}\n");
        (Shell::Powershell, text)
    } else {
        let go = go.display();
        let text = format!("echo one\nwhile ! test -e '{go}'; do sleep 0.02; done\n");
        (Shell::Sh, text)
    };
    let run = |out| {
        let spec = CommandSpec {
            seq: 1,
            shell: Some(shell),
            text: text.clone(),
            timeout: Duration::from_secs(600),
        };
        runner.run(spec, out)
    };

    // Dropped while it runs.
    let (out, mut chunks) = mpsc::channel(64);
    {
        let mut running = Box::pin(run(out));
        tokio::select! {
            ended = &mut running => panic!("{ended:?}"),
            first = tokio::time::timeout(PATIENCE, chunks.recv()) => {
                assert!(first.unwrap().is_some());
            }
        }
        let file = file();
        assert!(file.is_file());
        drop(running);
        assert!(!file.exists(), "after a dropped run");
    }

    // Run to its end.
    std::fs::write(&go, "").unwrap();
    let (out, _chunks) = mpsc::channel(64);
    assert_eq!(run(out).await.unwrap(), Exit::Code(0));
    assert!(!file().exists(), "after the run");

    // Killed while it is being started. Weak: the runner owns the hook.
    let killer = Arc::downgrade(&runner);
    runner.before_a_group_is_known(Arc::new(move || killer.upgrade().unwrap().kill_all()));
    let (out, _chunks) = mpsc::channel(64);
    let ended = run(out).await;
    assert!(matches!(ended, Err(RunError::Closed)), "{ended:?}");
    assert!(!file().exists(), "after a killed start");
}

/// Windows: the file of a command while its shell runs, and before.
#[cfg(windows)]
mod held {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt as _;

    use super::*;

    /// `ERROR_SHARING_VIOLATION`.
    const SHARING_VIOLATION: Option<i32> = Some(32);

    fn runner(dir: &Path) -> Runner {
        Runner::in_directory(&dir.join("command_files")).unwrap()
    }

    pub(super) fn cmd(text: String) -> CommandSpec {
        CommandSpec {
            seq: 1,
            shell: Some(Shell::Cmd),
            text,
            timeout: Duration::from_secs(600),
        }
    }

    /// A command that makes the file `marker`.
    pub(super) fn marking(marker: &Path) -> String {
        format!("@echo ran> \"{}\"\r\n", marker.display())
    }

    #[tokio::test]
    async fn a_command_file_cannot_be_written_renamed_or_removed_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let runner = runner(dir.path());
        let latest = latest_file();
        let go = dir.path().join("go");
        // `cmd` reads its file while it runs.
        let cmd = format!(
            "@echo one\r\n:wait\r\n@if not exist \"{}\" (ping -n 1 127.0.0.1 >nul & goto wait)\r\n@echo two\r\n",
            go.display()
        );
        let powershell = format!(
            "'one'\r\nwhile (-not (Test-Path '{}')) {{ Start-Sleep -m 20 }}\r\n'two'\r\n",
            go.display()
        );
        for (shell, text) in [(Shell::Cmd, cmd), (Shell::Powershell, powershell)] {
            let spec = CommandSpec {
                shell: Some(shell),
                ..super::held::cmd(text)
            };
            let (out, mut chunks) = mpsc::channel(64);
            let attack = async {
                let mut said = Vec::new();
                while !said.ends_with(b"one\r\n") {
                    let chunk = tokio::time::timeout(PATIENCE, chunks.recv()).await;
                    let Some(Chunk::Stdout(bytes)) = chunk.unwrap() else {
                        panic!("{shell} says nothing");
                    };
                    said.extend_from_slice(&bytes);
                }
                let file = latest();
                let other = dir.path().join("other");
                std::fs::write(&other, "@echo other\r\n").unwrap();
                let refused = |what: &str, done: io::Result<()>| {
                    let code = done.err().and_then(|error| error.raw_os_error());
                    assert_eq!(code, SHARING_VIOLATION, "{shell}: {what}");
                };
                refused(
                    "write",
                    OpenOptions::new().write(true).open(&file).map(drop),
                );
                refused("rename", std::fs::rename(&file, dir.path().join("away")));
                refused("remove", std::fs::remove_file(&file));
                // Windows calls this one access denied.
                assert!(std::fs::rename(&other, &file).is_err(), "{shell}: replace");
                // The directory cannot be put aside with the file in it either.
                let run_dir = file.parent().unwrap();
                assert!(std::fs::rename(run_dir, dir.path().join("aside")).is_err());
                std::fs::write(&go, "").unwrap();
                while let Some(chunk) = chunks.recv().await {
                    let (Chunk::Stdout(bytes) | Chunk::Stderr(bytes)) = chunk;
                    said.extend_from_slice(&bytes);
                }
                said
            };
            let (ended, said) = tokio::join!(runner.run(spec, out), attack);
            assert_eq!(ended.unwrap(), Exit::Code(0), "{shell}");
            assert_eq!(String::from_utf8_lossy(&said), "one\r\ntwo\r\n", "{shell}");
            std::fs::remove_file(&go).unwrap();
        }
    }

    /// Runs a command that makes a marker, which must not come to be, and whose
    /// file must be gone afterwards. Gives back how often it was tried.
    async fn is_not_run(before: impl Fn(&Path) + Send + Sync + 'static) -> usize {
        let dir = tempfile::tempdir().unwrap();
        let runner = runner(dir.path());
        let marker = dir.path().join("marker");
        let (tried, tries) = threads::channel();
        before_hold(move |path| {
            tried.send(path.to_owned()).unwrap();
            before(path);
        });
        let (out, _chunks) = mpsc::channel(64);
        let ended = runner.run(cmd(marking(&marker)), out).await;
        BEFORE_HOLD.set(None);
        assert!(!marker.exists(), "the command ran: {ended:?}");
        assert!(matches!(ended, Err(RunError::Io(_))), "{ended:?}");
        let tried: Vec<_> = tries.try_iter().collect();
        // Not `exists`, which follows a link.
        assert!(tried[0].symlink_metadata().is_err(), "the file stays");
        tried.len()
    }

    #[tokio::test]
    async fn a_command_file_changed_before_it_was_held_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let planted = dir.path().join("planted");
        let other = marking(&planted);
        // Rewritten, lengthened, emptied.
        let text = other.clone();
        is_not_run(move |path| std::fs::write(path, &text).unwrap()).await;
        is_not_run(move |path| {
            let mut text = std::fs::read(path).unwrap();
            text.extend_from_slice(other.as_bytes());
            std::fs::write(path, text).unwrap();
        })
        .await;
        is_not_run(|path| std::fs::write(path, "").unwrap()).await;
        assert!(!planted.exists(), "the other text ran");
    }

    /// Only what somebody else has open is waited for.
    #[tokio::test]
    async fn a_command_file_that_is_gone_is_not_waited_for() {
        let tries = is_not_run(|path| std::fs::remove_file(path).unwrap()).await;
        assert_eq!(tries, 1);
    }

    /// Whoever opens the file without letting others remove it keeps it there,
    /// at most until the runner goes or, if it is still open then, until the
    /// next one starts.
    #[tokio::test]
    async fn a_command_file_that_cannot_be_removed_goes_with_the_runner_or_the_next() {
        for until_the_next in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let runner = runner(dir.path());
            let latest = Arc::new(Mutex::new(None));
            let found = Arc::clone(&latest);
            before_hold(move |path| {
                found.lock().unwrap().get_or_insert_with(|| {
                    // Shares reading and writing.
                    let open = OpenOptions::new().write(true).share_mode(3).open(path);
                    (path.to_owned(), open.unwrap())
                });
            });
            let (out, _chunks) = mpsc::channel(64);
            let ended = runner.run(cmd("@exit 0\r\n".to_owned()), out).await;
            assert!(matches!(ended, Err(RunError::Io(_))), "{ended:?}");
            BEFORE_HOLD.set(None);
            let (file, open) = latest.lock().unwrap().take().unwrap();
            assert!(file.exists(), "removed although it could not be");
            if until_the_next {
                drop(runner);
                assert!(file.exists(), "removed although it could not be");
                drop(open);
                let next = self::runner(dir.path());
                assert_eq!(next.not_cleared(), None);
                assert!(!file.parent().unwrap().exists(), "left by the next");
            } else {
                drop(open);
                drop(runner);
                assert!(!file.parent().unwrap().exists(), "left by the runner");
            }
        }
    }

    /// A link to a file with the right content: that file would be held, and the
    /// link could be made to lead elsewhere.
    #[tokio::test]
    async fn a_link_in_the_place_of_a_command_file_is_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let probe = std::os::windows::fs::symlink_file("nowhere", dir.path().join("probe"));
        if probe.is_err() {
            // GitHub's Windows runner may make links, so there this test runs.
            assert!(std::env::var_os("CI").is_none(), "{probe:?}");
            // Written past the capture of the test runner, so that it shows.
            let _ = io::Write::write_all(
                &mut io::stderr(),
                b"SKIPPED: this account cannot make a symbolic link\n",
            );
            return;
        }
        let same = dir.path().join("same");
        is_not_run(move |path| {
            std::fs::rename(path, &same).unwrap();
            std::os::windows::fs::symlink_file(&same, path).unwrap();
        })
        .await;
        // A link has no content of its own, which an empty command has neither.
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let link = dir.path().join("link");
        std::os::windows::fs::symlink_file(&file, &link).unwrap();
        assert!(super::super::hold(&file, b"").unwrap().is_some());
        let refused = super::super::hold(&link, b"").unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
    }

    fn open_to_write(path: &Path) -> File {
        OpenOptions::new().write(true).open(path).unwrap()
    }

    #[tokio::test]
    async fn a_command_file_someone_holds_open_to_write_is_not_run() {
        let writer = Mutex::new(None);
        let tries = is_not_run(move |path| {
            writer
                .lock()
                .unwrap()
                .get_or_insert_with(|| open_to_write(path));
        })
        .await;
        assert_eq!(tries, HOLD_ATTEMPTS as usize);
    }

    #[tokio::test]
    async fn a_sharing_violation_that_passes_is_waited_out() {
        is_waited_out(|path| {
            // Shares nothing.
            let alone = OpenOptions::new().read(true).share_mode(0).open(path);
            alone.unwrap()
        })
        .await;
    }

    #[tokio::test]
    async fn a_lock_on_a_part_of_the_file_that_passes_is_waited_out() {
        is_waited_out(|path| {
            let file = File::open(path).unwrap();
            file.lock().unwrap();
            file
        })
        .await;
    }

    /// The file is let go right before the last attempt, whatever the time.
    async fn is_waited_out(scan: impl Fn(&Path) -> File + Send + Sync + 'static) {
        let dir = tempfile::tempdir().unwrap();
        let runner = runner(dir.path());
        let marker = dir.path().join("marker");
        let scanner = Mutex::new((0, None));
        before_hold(move |path| {
            let mut scanner = scanner.lock().unwrap();
            scanner.0 += 1;
            if scanner.0 == 1 {
                scanner.1 = Some(scan(path));
            } else if scanner.0 == HOLD_ATTEMPTS {
                scanner.1 = None;
            }
        });
        let (out, _chunks) = mpsc::channel(64);
        let ended = runner.run(cmd(marking(&marker)), out).await;
        assert_eq!(ended.unwrap(), Exit::Code(0));
        assert!(marker.exists());
    }
}

/// Windows, in an elevated process: the folder of an elevated host, and what a
/// program that is not elevated can do around it. These need a step of the
/// product held back or variables of their own; the others are in
/// `tests/elevated.rs`.
#[cfg(windows)]
mod elevated {
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::io;
    use std::os::windows::fs::MetadataExt as _;
    use std::path::PathBuf;

    use super::super::platform::{AFTER_CHECK, OperatingSystem as _, Os, default_parent_from};
    use super::held::{cmd, marking};
    use super::*;

    /// Says that a test did its checks, or that it did not because this process
    /// is not elevated, past the capture of the test runner. Where
    /// `REQUIRE_ELEVATED_TESTS` is set not to be elevated is a failure.
    fn elevated() -> bool {
        let elevated = super::super::is_elevated();
        let asked = std::env::var_os("REQUIRE_ELEVATED_TESTS").is_some();
        assert!(elevated || !asked, "this process is not elevated");
        let said: &[u8] = if elevated {
            b"as elevated: checked\n"
        } else {
            b"SKIPPED: this process is not elevated\n"
        };
        io::Write::write_all(&mut io::stderr(), said).unwrap();
        elevated
    }

    fn junction(at: &Path, to: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// A user's profile of the test's own.
    struct Profile {
        _temp: tempfile::TempDir,
        /// Without a link in it, and in the form of an ordinary path.
        path: PathBuf,
    }

    impl Profile {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let resolved = temp.path().canonicalize().unwrap();
            let path = resolved.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
            let path = PathBuf::from(path).join("user");
            fs::create_dir_all(path.join("Local")).unwrap();
            Self { _temp: temp, path }
        }

        /// What is above the folders of both kinds of host.
        fn own(&self) -> PathBuf {
            self.path.join("Local").join("reachshell")
        }

        fn folder(&self) -> PathBuf {
            self.own().join("run-elevated")
        }

        /// What [`Runner::new`] does where these are the variables.
        fn runner(&self) -> Result<Runner, RunError> {
            let variable = |name: &str| -> Option<OsString> {
                match name {
                    "USERPROFILE" => Some(self.path.clone().into()),
                    "LOCALAPPDATA" => Some(self.path.join("Local").into()),
                    _ => None,
                }
            };
            let prepared = default_parent_from(variable, super::super::is_elevated());
            Runner::open_prepared(prepared.map_err(RunError::CommandFiles)?, File::try_lock)
        }
    }

    /// Between the check of the folder and the making of the run directory a
    /// program that may write above the folder tries to put another in its place.
    #[test]
    fn as_elevated_the_folder_cannot_be_swapped_after_it_was_checked() {
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        let (folder, away) = (profile.folder(), profile.own().join("away"));
        let tried = Arc::new(Mutex::new(None));
        let swap = {
            let (tried, away) = (Arc::clone(&tried), away.clone());
            move |checked: &Path| {
                let renamed = fs::rename(checked, &away);
                if renamed.is_ok() {
                    fs::create_dir(checked).unwrap();
                }
                *tried.lock().unwrap() = Some(renamed);
            }
        };
        AFTER_CHECK.set(Some(Box::new(swap)));
        let runner = profile.runner();
        AFTER_CHECK.set(None);
        let renamed = tried.lock().unwrap().take().expect("it was tried");
        assert!(renamed.is_err(), "the folder was swapped");
        let runner = runner.unwrap();
        assert_eq!(runner.scripts.path().parent(), Some(folder.as_path()));
        assert!(runner.scripts.path().is_dir());
        assert!(!away.exists());
    }

    /// The whole of what a junction above the folder is good for: it stands when
    /// the host starts, and is switched when the command file is held and the
    /// shell not started yet. There a file of the same name with another text
    /// waits.
    #[tokio::test]
    async fn as_elevated_a_junction_above_the_folder_that_is_switched_changes_nothing() {
        const REPARSE_POINT: u32 = 0x400;
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        let [first, second] = ["first", "second"].map(|name| profile.path.join(name));
        let [given, planted] = ["given", "planted"].map(|name| profile.path.join(name));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        junction(&profile.own(), &first);
        let runner = profile.runner().unwrap();

        let started_with = Arc::new(Mutex::new(None));
        let switch = {
            let (started_with, own) = (Arc::clone(&started_with), profile.own());
            let (second, other) = (second.clone(), marking(&planted));
            move |script: &Path| {
                let run = script.parent().unwrap();
                let there = second.join("run-elevated").join(run.file_name().unwrap());
                fs::create_dir_all(&there).unwrap();
                fs::write(there.join(script.file_name().unwrap()), &other).unwrap();
                fs::remove_dir(&own).unwrap();
                junction(&own, &second);
                *started_with.lock().unwrap() = Some(script.to_owned());
            }
        };
        BEFORE_SPAWN.set(Some(Arc::new(switch)));
        let (out, _chunks) = mpsc::channel(64);
        let ended = runner.run(cmd(marking(&given)), out).await;
        BEFORE_SPAWN.set(None);
        assert!(!planted.exists(), "the planted command ran");
        assert_eq!(ended.unwrap(), Exit::Code(0));
        assert!(given.exists(), "the given command did not run");

        let script = started_with.lock().unwrap().take().unwrap();
        assert!(script.starts_with(&first), "{}", script.display());
        // The file itself is gone by now.
        for above in script.ancestors().skip(1) {
            let found = fs::symlink_metadata(above).unwrap();
            let is_link = found.file_attributes() & REPARSE_POINT != 0;
            assert!(!is_link, "{}", above.display());
        }
    }

    /// The path in use has no link in it, and stays what it is only as long as no
    /// real folder in it can be exchanged, also while no command runs. Tried at
    /// the level of the host itself, which may do more than those below.
    #[test]
    fn as_elevated_no_folder_above_can_be_renamed_while_the_host_is_idle() {
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        let runner = profile.runner().unwrap();
        let folder = profile.folder();
        let above: Vec<&Path> = folder
            .ancestors()
            .take_while(|above| above.starts_with(&profile.path))
            .collect();
        assert_eq!(above.len(), 4, "{above:?}");
        for path in &above {
            let away = path.with_file_name("away");
            assert!(fs::rename(path, away).is_err(), "{}", path.display());
            assert!(fs::remove_dir(path).is_err(), "{}", path.display());
        }
        drop(runner);
        fs::rename(profile.own(), profile.path.join("away")).unwrap();
    }

    /// Where the folder really is has to be inside the profile, whatever was
    /// said of the path before.
    #[test]
    fn as_elevated_a_junction_out_of_the_profile_is_refused() {
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        let outside = profile.path.with_file_name("outside");
        fs::create_dir(&outside).unwrap();
        junction(&profile.own(), &outside);
        let refused = profile.runner().err().expect("refused").to_string();
        assert!(
            refused.contains("not inside the user's profile"),
            "{refused}"
        );
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }

    /// What is made in a folder has its label only if the folder hands it down.
    #[test]
    fn as_elevated_a_run_directory_without_the_label_is_not_used() {
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        let plain = profile.path.join("plain");
        fs::create_dir(&plain).unwrap();
        let held = reach_transfer::windows::hold_dir(&plain).unwrap();
        let made = Os::create_run_dir(&Some(held), &plain.join("run"));
        assert!(made.is_err());
        assert_eq!(fs::read_dir(&plain).unwrap().count(), 0, "it stays");
    }

    /// A host clears away with its own rights, so an elevated one does it only
    /// where nobody with fewer can have put anything.
    #[test]
    fn as_elevated_nothing_is_removed_from_the_folder_of_other_levels() {
        if !elevated() {
            return;
        }
        let profile = Profile::new();
        drop(profile.runner().unwrap());
        let others = profile.own().join("run");
        let left = [others, profile.folder()].map(|parent| {
            let dir = parent.join("run-aaaaaaaaaaaaaaaa");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("command"), "text").unwrap();
            dir
        });
        let runner = profile.runner().unwrap();
        assert_eq!(runner.not_cleared(), None);
        let [others, own] = left;
        assert!(others.join("command").is_file(), "it was cleared");
        assert!(!own.exists(), "its own was not cleared");
    }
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
