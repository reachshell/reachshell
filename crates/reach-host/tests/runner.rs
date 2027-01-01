#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! The command runner against the real shells of the system it runs on.
//!
//! "Gone" is always asked of the operating system, by process ID; a command
//! reports its processes as `pid:<number>` lines, on standard output unless one
//! of them writes there too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reach_audit::Exit;
use reach_host::{Chunk, CommandSpec, RunError, Runner};
use reach_proto::exec::Shell;
use reach_proto::limits::MAX_COMMAND_LEN;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Longest a test waits for anything before it counts as hung.
const PATIENCE: Duration = Duration::from_secs(60);

/// Long enough for the shell to start and report its processes.
const SHORT_TIMEOUT: Duration = Duration::from_secs(if cfg!(windows) { 15 } else { 2 });

/// The shell every system has.
const NATIVE: Shell = if cfg!(windows) {
    Shell::Powershell
} else {
    Shell::Sh
};

/// Every shell the CI runner of this system has.
fn shells() -> &'static [Shell] {
    if cfg!(windows) {
        &[Shell::Powershell, Shell::Pwsh, Shell::Cmd]
    } else {
        &[Shell::Sh, Shell::Bash]
    }
}

/// The text for the native shell of this system.
fn native<'a>(unix: &'a str, powershell: &'a str) -> &'a str {
    if cfg!(windows) { powershell } else { unix }
}

fn spec(shell: Shell, text: impl Into<String>, timeout: Duration) -> CommandSpec {
    CommandSpec {
        seq: 1,
        shell: Some(shell),
        text: text.into(),
        timeout,
    }
}

struct Output {
    exit: Result<Exit, RunError>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

async fn run_with(runner: &Runner, spec: CommandSpec) -> Output {
    let (out, mut chunks) = mpsc::channel(4);
    let collect = async {
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        while let Some(chunk) = chunks.recv().await {
            match chunk {
                Chunk::Stdout(bytes) => stdout.extend_from_slice(&bytes),
                Chunk::Stderr(bytes) => stderr.extend_from_slice(&bytes),
            }
        }
        (stdout, stderr)
    };
    let (exit, (stdout, stderr)) = tokio::time::timeout(PATIENCE, async {
        tokio::join!(runner.run(spec, out), collect)
    })
    .await
    .expect("the run returns");
    Output {
        exit,
        stdout,
        stderr,
    }
}

/// A runner whose files are in a directory of the test's own, not in the user's.
fn runner() -> Runner {
    static PARENT: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let parent = PARENT.get_or_init(|| tempfile::tempdir().unwrap());
    Runner::in_directory(&parent.path().join("command_files")).unwrap()
}

async fn run(shell: Shell, text: impl Into<String>) -> Output {
    run_with(&runner(), spec(shell, text, PATIENCE)).await
}

fn pids(stdout: &[u8]) -> Vec<u32> {
    String::from_utf8_lossy(stdout)
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .filter_map(|line| line.trim().strip_prefix("pid:")?.parse().ok())
        .collect()
}

/// Reads output until the command has reported `count` processes, and checks
/// that they are alive, so that "gone" later means something.
async fn reported(chunks: &mut mpsc::Receiver<Chunk>, count: usize) -> Vec<u32> {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let report = tokio::time::timeout(PATIENCE, async {
        while pids(&stdout).len() < count {
            match chunks.recv().await {
                Some(Chunk::Stdout(bytes)) => stdout.extend_from_slice(&bytes),
                Some(Chunk::Stderr(bytes)) => stderr.extend_from_slice(&bytes),
                None => return false,
            }
        }
        true
    })
    .await;
    assert_eq!(
        report,
        Ok(true),
        "no report of processes: {}",
        String::from_utf8_lossy(&stderr)
    );
    let found = pids(&stdout);
    for &pid in &found {
        assert!(alive(pid), "process {pid} should be running");
    }
    found
}

/// Whether the system still has a running process with this ID. A zombie has
/// ended and only waits to be collected.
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

async fn assert_gone(pids: &[u32]) {
    let deadline = Instant::now() + Duration::from_secs(20);
    for &pid in pids {
        while alive(pid) {
            assert!(Instant::now() < deadline, "process {pid} is still alive");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Starts a command in its own task.
fn start(
    runner: &Arc<Runner>,
    text: &str,
) -> (JoinHandle<Result<Exit, RunError>>, mpsc::Receiver<Chunk>) {
    let (out, chunks) = mpsc::channel(64);
    let runner = Arc::clone(runner);
    let spec = spec(NATIVE, text, PATIENCE);
    (
        tokio::spawn(async move { runner.run(spec, out).await }),
        chunks,
    )
}

async fn finished(task: JoinHandle<Result<Exit, RunError>>) -> Result<Exit, RunError> {
    tokio::time::timeout(PATIENCE, task)
        .await
        .expect("the run returns")
        .unwrap()
}

/// A shell that starts a process that starts a process, and reports both
/// (three processes on Unix, where the outer shell reports itself too).
const FAMILY_UNIX: &str =
    "sh -c 'sleep 60 & echo pid:$!; wait' &\necho pid:$!\necho pid:$$\nwait\n";

const FAMILY_POWERSHELL: &str = r#"$ProgressPreference = 'SilentlyContinue'
$inner = '$ProgressPreference = "SilentlyContinue"
$g = Start-Process ping.exe -ArgumentList "-n","90","127.0.0.1" -WindowStyle Hidden -PassThru
[Console]::Out.WriteLine("pid:$($g.Id)")
Start-Sleep 60'
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($inner))
$c = Start-Process powershell.exe -ArgumentList '-NoProfile','-OutputFormat','Text','-EncodedCommand',$encoded -NoNewWindow -PassThru
[Console]::Out.WriteLine("pid:$($c.Id)")
[Console]::Out.WriteLine("pid:$PID")
Start-Sleep 60
"#;

fn family() -> &'static str {
    native(FAMILY_UNIX, FAMILY_POWERSHELL)
}

fn script_text(shell: Shell) -> &'static str {
    match shell {
        Shell::Sh | Shell::Bash => "echo out; echo err >&2; exit 3\n",
        Shell::Pwsh | Shell::Powershell => {
            "[Console]::Out.WriteLine('out'); [Console]::Error.WriteLine('err'); exit 3\n"
        }
        Shell::Cmd => "@echo off\r\necho out\r\necho err>&2\r\nexit 3\r\n",
    }
}

#[tokio::test]
async fn captures_stdout_stderr_and_exit_code() {
    for &shell in shells() {
        let output = run(shell, script_text(shell)).await;
        assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(3), "{shell}");
        assert_eq!(output.text().trim_end(), "out", "{shell}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.trim_end(), "err", "{shell}");
    }
}

#[tokio::test]
async fn the_default_shell_runs_a_command() {
    let shell = Runner::default_shell();
    assert!(shells().contains(&shell), "{shell}");
    let runner = runner();
    let mut spec = spec(shell, script_text(shell), PATIENCE);
    spec.shell = None;
    assert_eq!(run_with(&runner, spec).await.exit.unwrap(), Exit::Code(3));
}

#[tokio::test]
async fn text_is_data_not_command_line() {
    // Quotes, expansions and separators of every shell, and non-ASCII text.
    let payload = "quotes \" ' $HOME %PATH% `id` $(id) \\ ; & | < > ^ !x!\nsecond: ü é ß 漢 🦀";
    for &shell in shells() {
        let (text, expected) = match shell {
            Shell::Sh | Shell::Bash => (
                format!("cat <<'END'\n{payload}\nEND\n"),
                format!("{payload}\n"),
            ),
            // Writes the bytes itself: the console encoding would replace
            // what the code page lacks.
            Shell::Pwsh | Shell::Powershell => (
                format!(
                    "$t = @'\n{payload}\n'@\n$b = [Text.Encoding]::UTF8.GetBytes($t)\n\
                     [Console]::OpenStandardOutput().Write($b, 0, $b.Length)\n"
                ),
                payload.to_owned(),
            ),
            // `cmd` reads its file in the console code page, so only ASCII is
            // promised. The script prints its own file, byte for byte.
            Shell::Cmd => {
                let text = "@echo !PATH! a!b\r\n@type \"%~f0\"\r\n@exit 0\r\n\
                            quotes \" ' $HOME %PATH% `id` $(id) \\ ; & | < > ^ !x!\r\n"
                    .to_owned();
                let expected = format!("!PATH! a!b\r\n{text}");
                (text, expected)
            }
        };
        let output = run(shell, text).await;
        assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0), "{shell}");
        assert_eq!(output.text(), expected, "{shell}");
    }
}

#[tokio::test]
async fn the_command_line_of_the_shell_does_not_hold_the_text() {
    let marker = "REACHSHELL_MARKER_7f3a";
    let text = native(
        "ps -o args= -p $$; : REACHSHELL_MARKER_7f3a\n",
        "(Get-CimInstance Win32_Process -Filter \"ProcessId=$PID\").CommandLine\n# REACHSHELL_MARKER_7f3a\n",
    );
    let output = run(NATIVE, text).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0));
    let command_line = output.text().to_lowercase();
    assert!(
        command_line.contains(native(".sh", ".ps1")),
        "{command_line}"
    );
    assert!(
        !command_line.contains(&marker.to_lowercase()),
        "{command_line}"
    );
}

#[tokio::test]
async fn output_is_byte_exact_when_not_utf8() {
    let text = native(
        "i=0\nwhile [ $i -lt 256 ]; do\n  printf \"\\\\$(printf %03o $i)\"\n  \
         printf \"\\\\$(printf %03o $((255 - i)))\" >&2\n  i=$((i + 1))\ndone\n",
        "$o = [byte[]](0..255)\n$e = [byte[]](255..0)\n\
         [Console]::OpenStandardOutput().Write($o, 0, 256)\n\
         [Console]::OpenStandardError().Write($e, 0, 256)\n",
    );
    let output = run(NATIVE, text).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0));
    let bytes: Vec<u8> = (0..=255).collect();
    assert_eq!(output.stdout, bytes);
    assert_eq!(output.stderr, bytes.into_iter().rev().collect::<Vec<_>>());
}

#[tokio::test]
async fn large_output_is_streamed_with_bounded_memory() {
    const TOTAL: usize = 200 * 1024 * 1024;
    const CAPACITY: usize = 4;
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("written");
    let text = if cfg!(windows) {
        format!(
            "$o = [Console]::OpenStandardOutput()\n$b = New-Object byte[] 65536\n\
             for ($i = 0; $i -lt 3200; $i++) {{ $o.Write($b, 0, $b.Length) }}\n\
             New-Item -ItemType File -Path '{}' | Out-Null\n",
            marker.display()
        )
    } else {
        format!("head -c {TOTAL} /dev/zero\ntouch '{}'\n", marker.display())
    };
    let runner = runner();
    let (out, mut chunks) = mpsc::channel(CAPACITY);
    let consume = async {
        // Nothing is taken until the channel is full, and for a while after. A
        // runner that buffered would let the command write everything and
        // reach the marker.
        while chunks.len() < CAPACITY {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!marker.exists(), "the command was not held back");
        assert_eq!(chunks.len(), CAPACITY);
        let (mut total, mut count) = (0, 0_u32);
        while let Some(chunk) = chunks.recv().await {
            let (Chunk::Stdout(bytes) | Chunk::Stderr(bytes)) = chunk;
            assert!(bytes.len() <= 32 * 1024);
            assert!(chunks.len() <= CAPACITY);
            total += bytes.len();
            count += 1;
            if count % 256 == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        total
    };
    let (exit, total) = tokio::time::timeout(PATIENCE * 3, async {
        tokio::join!(runner.run(spec(NATIVE, text, PATIENCE * 2), out), consume)
    })
    .await
    .expect("the run returns");
    assert_eq!(exit.unwrap(), Exit::Code(0));
    assert_eq!(total, TOTAL);
    assert!(marker.exists());
}

#[tokio::test]
async fn timeout_kills_and_reports() {
    let text = native(
        "echo \"path:$0\"; sleep 60 & echo pid:$!; echo pid:$$; wait\n",
        "[Console]::Out.WriteLine(\"path:$PSCommandPath\")\n\
         [Console]::Out.WriteLine(\"pid:$PID\")\n\
         $c = Start-Process ping.exe -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden -PassThru\n\
         [Console]::Out.WriteLine(\"pid:$($c.Id)\")\nStart-Sleep 60\n",
    );
    let began = Instant::now();
    let runner = runner();
    let output = run_with(&runner, spec(NATIVE, text, SHORT_TIMEOUT)).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::TimedOut);
    assert!(began.elapsed() < SHORT_TIMEOUT + Duration::from_secs(20));
    let found = pids(&output.stdout);
    assert_eq!(found.len(), 2, "{}", output.text());
    assert_gone(&found).await;
    assert!(!script_path(&output).exists());
}

#[tokio::test]
async fn a_timeout_covers_a_consumer_that_takes_nothing() {
    let text = native(
        "while :; do echo yes; done\n",
        "while ($true) { [Console]::Out.WriteLine('yes') }\n",
    );
    let runner = runner();
    let (out, _chunks) = mpsc::channel(1);
    let exit = tokio::time::timeout(PATIENCE, runner.run(spec(NATIVE, text, SHORT_TIMEOUT), out))
        .await
        .expect("the run returns");
    assert_eq!(exit.unwrap(), Exit::TimedOut);
}

#[tokio::test]
async fn grandchildren_die_with_the_group() {
    let runner = Arc::new(runner());
    let (task, mut chunks) = start(&runner, family());
    let found = reported(&mut chunks, 3).await;
    runner.kill_all();
    assert_gone(&found).await;
    assert_eq!(finished(task).await.unwrap(), Exit::Killed);
}

#[tokio::test]
async fn process_ignoring_termination_is_killed() {
    let text = native(
        "trap '' TERM HUP INT\nsleep 60 & echo pid:$!\necho pid:$$\nwait\n",
        "[Console]::Out.WriteLine(\"pid:$PID\")\n\
         while ($true) { try { Start-Sleep 60 } catch {} }\n",
    );
    let runner = Arc::new(runner());
    let (task, mut chunks) = start(&runner, text);
    let found = reported(&mut chunks, native("2", "1").parse().unwrap()).await;
    runner.kill_all();
    assert_gone(&found).await;
    assert_eq!(finished(task).await.unwrap(), Exit::Killed);
}

/// Security invariant 6: when the runner goes, everything it started goes.
#[tokio::test]
async fn invariant_6_drop_kills_everything() {
    let runner = runner();
    let text = format!(
        "{}{}",
        native(
            "echo \"path:$0\"\n",
            "[Console]::Out.WriteLine(\"path:$PSCommandPath\")\n"
        ),
        family()
    );
    let (out, mut chunks) = mpsc::channel(64);
    let mut running = Box::pin(runner.run(spec(NATIVE, text, PATIENCE), out));
    let mut stdout = Vec::new();
    tokio::time::timeout(PATIENCE, async {
        while pids(&stdout).len() < 3 {
            tokio::select! {
                exit = &mut running => panic!("ended early: {exit:?}"),
                Some(chunk) = chunks.recv() => {
                    if let Chunk::Stdout(bytes) = chunk {
                        stdout.extend_from_slice(&bytes);
                    }
                }
            }
        }
    })
    .await
    .expect("the command reports its processes");
    let found = pids(&stdout);
    assert!(found.iter().all(|&pid| alive(pid)));
    let path = script_path(&Output {
        exit: Ok(Exit::Killed),
        stdout,
        stderr: Vec::new(),
    });
    assert!(path.exists());

    // The run is never polled or dropped again, so only `Drop` of the runner
    // can end its processes.
    std::mem::forget(running);
    drop(runner);

    assert_gone(&found).await;
    assert!(!path.exists());
    assert!(!path.parent().unwrap().exists());
}

#[tokio::test]
async fn dropping_the_run_future_kills_the_command() {
    let runner = Arc::new(runner());
    let text = format!(
        "{}{}",
        native(
            "echo \"path:$0\"\n",
            "[Console]::Out.WriteLine(\"path:$PSCommandPath\")\n"
        ),
        family()
    );
    let (task, mut chunks) = start(&runner, &text);
    let mut stdout = Vec::new();
    tokio::time::timeout(PATIENCE, async {
        while pids(&stdout).len() < 3 {
            if let Some(Chunk::Stdout(bytes)) = chunks.recv().await {
                stdout.extend_from_slice(&bytes);
            }
        }
    })
    .await
    .expect("the command reports its processes");
    let found = pids(&stdout);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_gone(&found).await;
    assert!(
        !script_path(&Output {
            exit: Ok(Exit::Killed),
            stdout,
            stderr: Vec::new(),
        })
        .exists()
    );
    // The runner is still usable.
    let output = run_with(&runner, spec(NATIVE, script_text(NATIVE), PATIENCE)).await;
    assert_eq!(output.exit.unwrap(), Exit::Code(3));
}

#[tokio::test]
async fn a_consumer_that_goes_away_ends_the_command() {
    let runner = Arc::new(runner());
    // Silent after the report: the loss is noticed without any output.
    let (task, mut chunks) = start(&runner, family());
    let found = reported(&mut chunks, 3).await;
    drop(chunks);
    assert_eq!(finished(task).await.unwrap(), Exit::Killed);
    assert_gone(&found).await;
}

#[tokio::test]
async fn a_background_process_does_not_outlive_its_command() {
    // It keeps the output pipes open and, on Windows, keeps writing to standard
    // output. `ping` writes a line in pieces, and the report could come between
    // two of them, so it goes to standard error, where `ping` writes nothing.
    let text = native(
        "sleep 60 & echo pid:$! >&2\n",
        "$c = Start-Process ping.exe -ArgumentList '-n','90','127.0.0.1' -NoNewWindow -PassThru\n\
         [Console]::Error.WriteLine(\"pid:$($c.Id)\")\n",
    );
    let output = run(NATIVE, text).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0));
    let found = pids(&output.stderr);
    let said = String::from_utf8_lossy(&output.stderr);
    assert_eq!(found.len(), 1, "{said:?}, and {:?}", output.text());
    assert_gone(&found).await;
}

#[tokio::test]
async fn two_commands_run_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    // Each waits for the other, so neither ends unless both are running.
    let meet = |mine: &str, theirs: &str| {
        let (mine, theirs) = (dir.path().join(mine), dir.path().join(theirs));
        let (mine, theirs) = (mine.display(), theirs.display());
        if cfg!(windows) {
            format!(
                "New-Item -ItemType File -Path '{mine}' | Out-Null\n\
                 while (-not (Test-Path '{theirs}')) {{ Start-Sleep -Milliseconds 50 }}\n"
            )
        } else {
            format!("touch '{mine}'\nwhile [ ! -e '{theirs}' ]; do sleep 0.05; done\n")
        }
    };
    let runner = runner();
    let (first, second) = tokio::join!(
        run_with(&runner, spec(NATIVE, meet("a", "b"), PATIENCE)),
        run_with(&runner, spec(NATIVE, meet("b", "a"), PATIENCE)),
    );
    assert_eq!(first.exit.unwrap(), Exit::Code(0));
    assert_eq!(second.exit.unwrap(), Exit::Code(0));
}

#[tokio::test]
async fn a_timeout_ends_only_its_own_command() {
    let runner = Arc::new(runner());
    let (task, mut chunks) = start(&runner, family());
    let found = reported(&mut chunks, 3).await;
    let sleep = native("sleep 60\n", "Start-Sleep 60\n");
    let other = run_with(&runner, spec(NATIVE, sleep, Duration::from_secs(1))).await;
    assert_eq!(other.exit.unwrap(), Exit::TimedOut);
    assert!(found.iter().all(|&pid| alive(pid)));
    runner.kill_all();
    assert_gone(&found).await;
    assert_eq!(finished(task).await.unwrap(), Exit::Killed);
}

#[tokio::test]
async fn kill_all_is_idempotent_and_closes_the_runner() {
    let runner = Arc::new(runner());
    let other = Arc::clone(&runner);
    std::thread::spawn(move || other.kill_all()).join().unwrap();
    runner.kill_all();
    let output = run_with(&runner, spec(NATIVE, script_text(NATIVE), PATIENCE)).await;
    assert!(
        matches!(output.exit, Err(RunError::Closed)),
        "{:?}",
        output.exit
    );
}

/// Runs itself again with an empty `PATH`, so that PowerShell is missing on
/// every system.
#[tokio::test]
async fn missing_shell_is_reported() {
    const CHILD: &str = "REACHSHELL_TEST_EMPTY_PATH";
    if std::env::var_os(CHILD).is_some() {
        let output = run(Shell::Pwsh, "exit 0\n").await;
        assert!(
            matches!(output.exit, Err(RunError::ShellNotFound(Shell::Pwsh))),
            "{:?}",
            output.exit
        );
        return;
    }
    let empty = tempfile::tempdir().unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "missing_shell_is_reported"])
        .env(CHILD, "1")
        .env("PATH", empty.path())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && said.contains("1 passed"),
        "{said}"
    );

    if !cfg!(windows) {
        for shell in [Shell::Cmd, Shell::Powershell] {
            let output = run(shell, "exit 0\n").await;
            assert!(
                matches!(output.exit, Err(RunError::ShellNotFound(missing)) if missing == shell),
                "{:?}",
                output.exit
            );
        }
    }
}

fn script_path(output: &Output) -> PathBuf {
    output
        .text()
        .lines()
        .find_map(|line| line.strip_prefix("path:"))
        .map(|path| PathBuf::from(path.trim_end()))
        .expect("the command reports its file")
}

#[tokio::test]
async fn temp_file_is_removed_and_was_owner_only() {
    let text = native(
        "echo \"path:$0\"; ls -ld \"$0\" \"$(dirname \"$0\")\"\n",
        "[Console]::Out.WriteLine(\"path:$PSCommandPath\")\n",
    );
    let runner = runner();
    let output = run_with(&runner, spec(NATIVE, text, PATIENCE)).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0));
    let path = script_path(&output);
    assert!(path.is_absolute());
    assert!(!path.exists(), "the file is removed when the command ends");
    let dir = path.parent().unwrap().to_owned();
    assert!(dir.is_dir());
    // Where Windows puts it is checked with the real place, in
    // `command_files_stay_in_the_profile_when_temp_is_redirected`.
    if !cfg!(windows) {
        let listed = output.text();
        let mode_of = |wanted: &Path| {
            listed
                .lines()
                .find(|line| line.ends_with(&format!(" {}", wanted.display())))
                .map(|line| line[..10].to_owned())
                .unwrap_or_else(|| panic!("{listed}"))
        };
        assert_eq!(mode_of(&path), "-rw-------");
        assert_eq!(mode_of(&dir), "drwx------");
    }
    drop(runner);
    assert!(!dir.exists(), "the directory is removed with the runner");
}

#[tokio::test]
async fn text_over_limit_is_refused() {
    let output = run(NATIVE, "#".repeat(MAX_COMMAND_LEN + 1)).await;
    assert!(
        matches!(output.exit, Err(RunError::TooLong)),
        "{:?}",
        output.exit
    );
    let output = run(NATIVE, "#".repeat(MAX_COMMAND_LEN)).await;
    assert_eq!(output.exit.unwrap(), Exit::Code(0));
}

/// What a person reads in the live view must be what the shell runs, and
/// shells disagree about a NUL.
#[tokio::test]
async fn text_with_a_nul_byte_is_refused() {
    let output = run(NATIVE, "echo a\0b\n").await;
    assert!(
        matches!(output.exit, Err(RunError::NulByte)),
        "{:?}",
        output.exit
    );
}

#[tokio::test]
async fn empty_text_succeeds_without_output() {
    for &shell in shells() {
        let output = run(shell, "").await;
        assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0), "{shell}");
        assert!(output.stdout.is_empty(), "{shell}: {}", output.text());
    }
}

/// On Windows the job closes with the host program however it ends. Unix has no
/// such guarantee (threat 12).
#[cfg(windows)]
#[tokio::test]
async fn a_killed_host_program_takes_its_commands_with_it() {
    use std::io::{BufRead, BufReader};

    const CHILD: &str = "REACHSHELL_TEST_HOST_PROGRAM";
    if std::env::var_os(CHILD).is_some() {
        let runner = Arc::new(runner());
        let (_task, mut chunks) = start(&runner, family());
        for pid in reported(&mut chunks, 3).await {
            println!("found {pid}");
        }
        tokio::time::sleep(PATIENCE).await;
        return;
    }
    let mut host = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_killed_host_program_takes_its_commands_with_it",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let found: Vec<u32> = BufReader::new(host.stdout.take().unwrap())
        .lines()
        .map(Result::unwrap)
        .filter_map(|line| line.split("found ").nth(1)?.trim().parse().ok())
        .take(3)
        .collect();
    assert_eq!(found.len(), 3);
    host.kill().unwrap();
    host.wait().unwrap();
    assert_gone(&found).await;
}

#[tokio::test]
async fn elevation_is_what_the_system_says() {
    let text = native(
        "id -u\n",
        "$me = [Security.Principal.WindowsIdentity]::GetCurrent()\n\
         ([Security.Principal.WindowsPrincipal]$me).IsInRole(\
         [Security.Principal.WindowsBuiltInRole]::Administrator)\n",
    );
    let output = run(NATIVE, text).await;
    assert_eq!(output.exit.as_ref().unwrap(), &Exit::Code(0));
    let elevated = output.text().trim() == native("0", "True");
    assert_eq!(reach_host::is_elevated(), elevated, "{}", output.text());
}

/// A host that is not elevated gives commands its environment as it is: who could
/// put a program in the working directory has its rights already.
#[cfg(windows)]
#[tokio::test]
async fn only_an_elevated_host_keeps_the_working_directory_out_of_the_search() {
    const VARIABLE: &str = "NoDefaultCurrentDirectoryInExePath";
    assert_eq!(std::env::var_os(VARIABLE), None, "of the test's own host");
    let text = format!("@if defined {VARIABLE} (echo set) else echo not set\r\n");
    let output = run(Shell::Cmd, &text).await;
    let set = output.text().trim() == "set";
    assert_eq!(set, reach_host::is_elevated(), "{}", output.text());
}

/// Windows: the directory of the command files lies under the user's local
/// application data, whose access list the threat model relies on.
#[cfg(windows)]
fn assert_in_the_profile(dir: &Path) {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA"));
    let base = local.join("reachshell").join("run");
    let base = base.canonicalize().unwrap();
    let dir = dir.canonicalize().unwrap();
    assert!(dir.starts_with(&base), "{}", dir.display());
}

/// A consumer that takes nothing must not keep a run open after `kill_all`.
#[tokio::test]
async fn kill_all_ends_a_run_whose_consumer_takes_nothing() {
    let text = native(
        "while :; do echo yes; done\n",
        "while ($true) { [Console]::Out.WriteLine('yes') }\n",
    );
    let runner = Arc::new(runner());
    let (out, chunks) = mpsc::channel(1);
    let spec = spec(NATIVE, text, PATIENCE);
    let task = tokio::spawn({
        let runner = Arc::clone(&runner);
        async move { runner.run(spec, out).await }
    });
    tokio::time::timeout(PATIENCE, async {
        while chunks.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command writes");
    runner.kill_all();
    let exit = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the run returns promptly")
        .unwrap();
    assert_eq!(exit.unwrap(), Exit::Killed);
}

/// The record of a command says how it ended, not what came after.
#[tokio::test]
async fn a_command_that_exited_before_kill_all_reports_its_own_exit() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pid");
    let written = file.display();
    let text = if cfg!(windows) {
        format!(
            "Set-Content -Path '{written}' -Value $PID\n[Console]::Out.WriteLine('out')\n\
             [Console]::Error.WriteLine('err')\nexit 3\n"
        )
    } else {
        format!("echo $$ > '{written}'\necho out\necho err >&2\nexit 3\n")
    };
    let runner = Arc::new(runner());
    // Holds one of the two pieces of output, so the run cannot finish.
    let (out, chunks) = mpsc::channel(1);
    let spec = spec(NATIVE, text, PATIENCE);
    let task = tokio::spawn({
        let runner = Arc::clone(&runner);
        async move { runner.run(spec, out).await }
    });
    let pid: u32 = tokio::time::timeout(PATIENCE, async {
        loop {
            let pid = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            if let Some(pid) = pid.filter(|_| chunks.len() == 1) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the command reports its process");
    assert_gone(&[pid]).await;
    assert!(!task.is_finished());
    runner.kill_all();
    let exit = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the run returns promptly")
        .unwrap();
    assert_eq!(exit.unwrap(), Exit::Code(3));
}

/// A command must not reach the terminal of the host person: it could write
/// past the live view, or type answers to the host program.
///
/// The test runs itself again as the leader of a new session with a
/// pseudo-terminal as its controlling terminal, the way the host program runs
/// in terminal mode, and reads the other end of that terminal.
#[cfg(unix)]
#[tokio::test]
async fn a_command_has_no_controlling_terminal() {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};

    use process_wrap::tokio::{CommandWrap, ProcessSession};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    const CHILD: &str = "REACHSHELL_TEST_TERMINAL";
    if let Some(path) = std::env::var_os(CHILD) {
        let terminal = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        // Linux has given it to us by opening it; the BSDs want to be asked.
        rustix::process::ioctl_tiocsctty(&terminal).unwrap();
        // The host program itself does reach its terminal.
        OpenOptions::new()
            .write(true)
            .open("/dev/tty")
            .unwrap()
            .write_all(b"the host program\n")
            .unwrap();
        let output = run(Shell::Sh, "sh -c 'echo leak > /dev/tty'\n").await;
        let exit = output.exit.unwrap();
        assert!(
            matches!(exit, Exit::Code(code) if code != 0),
            "opening /dev/tty must fail: {exit:?}"
        );
        return;
    }

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let path = ptsname(&master, Vec::new()).unwrap().into_string().unwrap();
    // Held open so that nothing written is lost when the child has gone.
    let _slave = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    rustix::io::ioctl_fionbio(&master, true).unwrap();
    let mut master = std::fs::File::from(master);

    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "a_command_has_no_controlling_terminal"])
        .env(CHILD, &path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut command = CommandWrap::from(command);
    command.wrap(ProcessSession);
    let child = command.spawn().unwrap();

    // Read while the child runs: a session leader that exits waits for its
    // terminal to drain.
    let mut seen = Vec::new();
    let mut read = |seen: &mut Vec<u8>| {
        let mut buffer = [0; 256];
        while let Ok(length @ 1..) = master.read(&mut buffer) {
            seen.extend_from_slice(&buffer[..length]);
        }
    };
    let finished = Box::into_pin(child.wait_with_output());
    tokio::pin!(finished);
    let child = tokio::time::timeout(PATIENCE, async {
        loop {
            read(&mut seen);
            tokio::select! {
                output = &mut finished => break output.unwrap(),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await
    .expect("the child ends");
    read(&mut seen);

    let seen = String::from_utf8_lossy(&seen);
    let said = String::from_utf8_lossy(&child.stdout);
    assert!(seen.contains("the host program"), "{seen:?}");
    assert!(
        !seen.contains("leak"),
        "a command reached the terminal: {seen:?}"
    );
    assert!(
        child.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
}

/// Of a host that is not elevated. No variable moves the folder of an elevated one, so
/// this would be in the real profile of whoever runs the test. That it is not moved is
/// shown by `invariant_11_the_folder_of_an_elevated_host_is_not_taken_from_the_environment`,
/// and where the files go that no other variable is asked for, on every runner, by
/// `command_files_go_inside_the_profile_or_nowhere`, both beside the code.
#[cfg(windows)]
#[tokio::test]
async fn command_files_stay_in_the_profile_when_temp_is_redirected() {
    const CHILD: &str = "REACHSHELL_TEST_ENVIRONMENT";
    if reach_host::is_elevated() {
        eprintln!("SKIPPED: this process is elevated");
        return;
    }
    if let Ok(case) = std::env::var(CHILD) {
        if case == "temp" {
            // The real place, under the `LOCALAPPDATA` the test gave this run.
            let runner = Runner::new().unwrap();
            let text = "[Console]::Out.WriteLine(\"path:$PSCommandPath\")\n";
            let output = run_with(&runner, spec(NATIVE, text, PATIENCE)).await;
            let path = script_path(&output);
            let dir = path.parent().unwrap();
            assert_in_the_profile(dir);
            let temp = std::env::temp_dir().canonicalize().unwrap();
            assert!(!dir.canonicalize().unwrap().starts_with(temp));
        } else {
            // No fallback to another directory.
            assert!(matches!(Runner::new(), Err(RunError::CommandFiles(_))));
        }
        return;
    }
    let other = tempfile::tempdir().unwrap();
    // Not the user's own: one of the test's, inside the profile as that is.
    let local = tempfile::tempdir_in(std::env::var_os("USERPROFILE").unwrap()).unwrap();
    let again = |case: &str, variables: &[&str]| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "command_files_stay_in_the_profile_when_temp_is_redirected",
            ])
            .env(CHILD, case);
        for variable in variables {
            command.env(variable, other.path());
        }
        if case == "temp" {
            command.env("LOCALAPPDATA", local.path());
        }
        let child = command.output().unwrap();
        let said = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && said.contains("1 passed"),
            "{said}"
        );
    };
    again("temp", &["TMP", "TEMP"]);
    // A local application data directory outside the profile is refused.
    again("outside", &["USERPROFILE"]);
}

/// The token the person set for `host` must not show in what a command prints,
/// and so neither in the live view, the audit log nor the agent's transcript.
///
/// The variable has to be in the environment of the host program, so the test
/// runs itself again with it.
#[tokio::test]
async fn a_command_does_not_inherit_the_relay_token() {
    const CHILD: &str = "REACHSHELL_TEST_TOKEN_CHILD";
    const TOKEN: &str = "REACHSHELL_RELAY_TOKEN";
    if std::env::var_os(CHILD).is_some() {
        assert!(std::env::var_os(TOKEN).is_some(), "the host program has it");
        for &shell in shells() {
            let output = run(shell, list_of_variables(shell)).await;
            assert_eq!(output.exit.as_ref().ok(), Some(&Exit::Code(0)), "{shell}");
            let said = output.text();
            assert!(!said.contains("sekret-relay-token"), "{shell}: the token");
            // The rest of the environment is there.
            assert!(said.contains(CHILD), "{shell}: {said}");
        }
        return;
    }
    let variables = [(CHILD, "1"), (TOKEN, "sekret-relay-token")];
    run_again("a_command_does_not_inherit_the_relay_token", &variables).await;
}

/// The same test in a process of its own, a host program with these variables.
async fn run_again(test: &str, variables: &[(&str, &str)]) {
    let output = tokio::time::timeout(
        PATIENCE,
        tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .envs(variables.iter().copied())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("the child ends")
    .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{said}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // What it left out, and why.
    std::io::Write::write_all(&mut std::io::stderr(), &output.stderr).unwrap();
}

/// A command gets the environment of the host program, elevated or not, also what
/// tells a shell or a runtime to load something. Only the relay token is kept from it.
/// On Windows `bash` and `sh` are asked too, where the host finds them.
#[tokio::test]
async fn a_command_gets_the_environment_of_the_host_as_it_is() {
    const CHILD: &str = "REACHSHELL_TEST_ENVIRONMENT_CHILD";
    const TOKEN: &str = "REACHSHELL_RELAY_TOKEN";
    // Each is of a kind that makes a shell load code, with a value by which it
    // loads nothing, so that every shell starts.
    const GIVEN: [(&str, &str); 7] = [
        (CHILD, "1"),
        ("COR_PROFILER", "given-1"),
        ("CORECLR_PROFILER", "given-2"),
        ("COMPlus_Given", "given-3"),
        ("DOTNET_Given", "given-4"),
        ("BASH_ENV", "no-such-file-5"),
        ("ENV", "no-such-file-6"),
    ];
    if std::env::var_os(CHILD).is_none() {
        let mut variables = GIVEN.to_vec();
        variables.push((TOKEN, "sekret-relay-token"));
        run_again(
            "a_command_gets_the_environment_of_the_host_as_it_is",
            &variables,
        )
        .await;
        return;
    }
    assert!(std::env::var_os(TOKEN).is_some(), "the host program has it");
    let of_git: &[Shell] = if cfg!(windows) {
        &[Shell::Bash, Shell::Sh]
    } else {
        &[]
    };
    for &shell in shells().iter().chain(of_git) {
        let output = run(shell, list_of_variables(shell)).await;
        if of_git.contains(&shell)
            && matches!(
                output.exit,
                Err(RunError::ShellNotFound(_) | RunError::ShellOutOfReach(_))
            )
        {
            say(&format!("SKIPPED: {shell} is not here\n"));
            continue;
        }
        assert_eq!(output.exit.as_ref().ok(), Some(&Exit::Code(0)), "{shell}");
        say(&format!("the environment in {shell}: checked\n"));
        let said = output.text();
        for (name, value) in GIVEN {
            let line = format!("{name}={value}");
            assert!(
                said.lines().any(|said| said == line),
                "{shell}, {line}: {said}"
            );
        }
        assert!(!said.contains("sekret-relay-token"), "{shell}: the token");
    }
}

/// Past the test harness, which keeps what a test that passed has printed.
fn say(line: &str) {
    std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes()).unwrap();
}

/// The command by which `shell` prints its environment, `name=value` in a line.
fn list_of_variables(shell: Shell) -> &'static str {
    match shell {
        Shell::Cmd => "@set\r\n",
        Shell::Powershell | Shell::Pwsh => {
            "Get-ChildItem env: | ForEach-Object { \"$($_.Name)=$($_.Value)\" }\n"
        }
        Shell::Sh | Shell::Bash => "env\n",
    }
}
