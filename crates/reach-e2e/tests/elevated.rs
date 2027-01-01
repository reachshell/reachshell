//! Windows, in an elevated process: a whole session with an elevated host, beside a
//! program of the same user that is not elevated. The tests skip themselves, and
//! say so, where this process is not elevated; where `REQUIRE_ELEVATED_TESTS` is
//! set, as in CI, that is a failure.
//!
//! Each host lives in a process of its own, because its `PATH` is what the test is
//! about: this same program, started again.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::env::{join_paths, split_paths, var_os};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use reach_audit::Record;
use reach_client::{Chunk, Exit};
use reach_e2e::{Rig, only_log, within};
use reach_host::is_elevated;
use reach_proto::exec::Shell;
use tokio::process::Command;
use tokio::sync::mpsc;

use common::elevated;

#[allow(dead_code)]
#[path = "../../reach-host/tests/common/elevated.rs"]
mod common;

const LIMIT: Duration = Duration::from_secs(60);

/// The directory of the test, for the processes it starts.
const PLACE: &str = "REACH_E2E_ELEVATED_PLACE";
/// The command file, for the program at the lower level.
const COMMAND_FILE: &str = "REACH_E2E_COMMAND_FILE";
/// Starts the lines in which that program says how its tries went.
const WENT: &str = "went: ";

/// A program that leaves `<its own path>.ran` behind, whatever it is asked to do.
const LEAVES_A_MARKER: &str = "Add-Type -OutputType ConsoleApplication -OutputAssembly \
    $env:REACH_E2E_ELEVATED_PLACE\\marker.exe -TypeDefinition 'class P { static void Main() { \
    System.IO.File.WriteAllText(System.Reflection.Assembly.GetEntryAssembly().Location + \
    \".ran\", \"ran\"); } }'";

/// The directory of a test: `bin`, which is to come first on the `PATH` of the
/// host; `marker.exe`; and `lowered.exe`, this program one level down, since a new
/// process gets no higher level than the label of its file says.
async fn place() -> tempfile::TempDir {
    let place = tempfile::tempdir().unwrap();
    fs::create_dir(place.path().join("bin")).unwrap();
    let made = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", LEAVES_A_MARKER])
        .env(PLACE, place.path())
        .output();
    let made = within("the marker program", made).await.unwrap();
    assert!(place.path().join("marker.exe").is_file(), "{made:?}");
    let lowered = place.path().join("lowered.exe");
    fs::copy(std::env::current_exe().unwrap(), &lowered).unwrap();
    let label = Command::new("icacls")
        .arg(&lowered)
        .args(["/setintegritylevel", "Medium"])
        .output();
    let label = within("the label", label).await.unwrap();
    assert!(label.status.success(), "{label:?}");
    place
}

/// Runs the test `name`, which is none of its own, from `program`.
async fn run(program: &Path, name: &str, place: &Path, more: &[(&str, &OsStr)]) -> String {
    let output = Command::new(program)
        .args(["--exact", name, "--ignored", "--nocapture"])
        .env(PLACE, place)
        .envs(more.iter().copied())
        .output();
    // It waits for several steps, each with a limit of its own.
    let output = tokio::time::timeout(5 * LIMIT, output).await;
    let output = output.expect("the other process ends").unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{output:?}"
    );
    said
}

/// What the program at the lower level says of its tries.
async fn tries(place: &Path, name: &str, more: &[(&str, &OsStr)]) -> Vec<String> {
    let said = run(&place.join("lowered.exe"), name, place, more).await;
    said.lines()
        .filter_map(|line| line.strip_prefix(WENT))
        .map(str::to_owned)
        .collect()
}

fn say(what: &str, went: std::io::Result<()>) {
    let error = went.err().map(|error| error.raw_os_error());
    println!("\n{WENT}{what} {error:?}");
}

/// Not a test of its own: the program at the lower level, which puts a shell where
/// the host looks first.
#[test]
#[ignore = "started by the tests of this file"]
fn plants_a_shell() {
    let Some(place) = var_os(PLACE).map(PathBuf::from) else {
        return;
    };
    let planted = place.join("bin").join("pwsh.exe");
    say(
        "plant",
        fs::copy(place.join("marker.exe"), planted).map(drop),
    );
}

/// Not a test of its own: that program, at the file of a running command.
#[test]
#[ignore = "started by invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system"]
fn writes_a_command_file() {
    let Some(file) = var_os(COMMAND_FILE) else {
        return;
    };
    let opened = OpenOptions::new().append(true).open(file);
    say("write", opened.map(drop));
}

/// The one file below `folder` whose name begins like that of a command file.
fn command_file(folder: &Path) -> PathBuf {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .flat_map(|run| fs::read_dir(run).unwrap())
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("command-")
        })
        .expect("the file of the running command")
}

/// Not a test of its own: the session of invariant 11.
#[tokio::test]
#[ignore = "started by invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system"]
async fn a_session_beside_a_lower_program() {
    let Some(place) = var_os(PLACE).map(PathBuf::from) else {
        return;
    };
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    let planted = tries(&place, "plants_a_shell", &[]).await;
    assert_eq!(planted, ["plant None"]);

    let go = place.join("go");
    let text = format!(
        "[Console]::Out.Write('given')\nwhile (-not (Test-Path -LiteralPath '{}')) {{ \
         Start-Sleep -Milliseconds 50 }}\n",
        go.display()
    );
    let (out, mut chunks) = mpsc::channel(4);
    let attack = async {
        let mut said = Vec::new();
        while let Some(chunk) = chunks.recv().await {
            let Chunk::Stdout(bytes) = chunk else {
                continue;
            };
            if said.is_empty() {
                let file = command_file(&rig.dir.path().join("command_files"));
                let more = [(COMMAND_FILE, file.as_os_str())];
                // Access denied: by the label, before anybody asks who holds it.
                let went = tries(&place, "writes_a_command_file", &more).await;
                assert_eq!(went, ["write Some(Some(5))"]);
                fs::write(&go, "").unwrap();
            }
            said.extend_from_slice(&bytes);
        }
        said
    };
    let (ended, said) = tokio::join!(session.exec(None, &text, LIMIT, out), attack);
    assert_eq!(ended, Ok(Exit::Code(0)));
    assert_eq!(String::from_utf8_lossy(&said), "given");

    within("disconnect", session.disconnect()).await;
    rig.spent().await;
    let given = HEXLOWER.encode(digest(&SHA256, text.as_bytes()).as_ref());
    let log = only_log(&rig.host_logs());
    let recorded: Vec<_> = log
        .records
        .iter()
        .filter_map(|(_, record)| match record {
            Record::CommandStarted { text_sha256, .. } => Some(text_sha256.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(recorded, [given]);
}

/// On Windows an elevated host runs only command files, and only shells, that a
/// process below its integrity level cannot change.
#[tokio::test]
async fn invariant_11_an_elevated_host_runs_what_it_wrote_with_a_shell_of_the_system() {
    if !elevated(is_elevated()) {
        return;
    }
    let place = place().await;
    let bin = place.path().join("bin");
    let usual = var_os("PATH").unwrap();
    let path = join_paths([bin.clone()].into_iter().chain(split_paths(&usual))).unwrap();
    let own = std::env::current_exe().unwrap();
    let name = "a_session_beside_a_lower_program";
    run(&own, name, place.path(), &[("PATH", &path)]).await;

    let (planted, marker) = (bin.join("pwsh.exe"), bin.join("pwsh.exe.ran"));
    assert!(!marker.exists(), "the planted program ran");
    // It would have left one.
    let ran = Command::new(&planted).arg("-NoLogo").output();
    within("the planted program", ran).await.unwrap();
    assert!(marker.exists(), "the planted program leaves no marker");
}

/// Not a test of its own: a session with a host whose only `pwsh` is a planted one.
#[tokio::test]
#[ignore = "started by as_elevated_a_named_shell_out_of_reach_is_refused_and_says_why"]
async fn a_session_without_a_safe_pwsh() {
    let Some(place) = var_os(PLACE).map(PathBuf::from) else {
        return;
    };
    let planted = tries(&place, "plants_a_shell", &[]).await;
    assert_eq!(planted, ["plant None"]);
    let mut rig = Rig::start().await;
    let session = rig.session().await;
    let info = within("the question", session.info()).await.unwrap();
    assert!(info.elevated);
    assert_eq!(info.default_shell, Shell::Powershell);
    assert_eq!(info.shells, [Shell::Powershell, Shell::Cmd]);

    for (shell, line) in [
        (
            Shell::Pwsh,
            "reachshell: this shell is installed where programs without administrator rights can \
             change it; the host runs with administrator rights\n",
        ),
        (
            Shell::Bash,
            "reachshell: that shell is not available on the host\n",
        ),
    ] {
        let (out, mut chunks) = mpsc::channel(4);
        let gather = async {
            let mut said = String::new();
            while let Some(chunk) = chunks.recv().await {
                match chunk {
                    Chunk::Stderr(bytes) => said += &String::from_utf8_lossy(&bytes),
                    Chunk::Stdout(bytes) => panic!("{bytes:?}"),
                }
            }
            said
        };
        let (ended, said) = tokio::join!(session.exec(Some(shell), "exit 0", LIMIT, out), gather);
        // What the helper makes of 125, which the host's log has below.
        assert_eq!(ended, Ok(Exit::Killed), "{shell}");
        assert_eq!(said, line);
    }
    within("disconnect", session.disconnect()).await;
    rig.spent().await;
    let log = only_log(&rig.host_logs());
    let ends: Vec<_> = log
        .records
        .iter()
        .filter_map(|(_, record)| match record {
            Record::CommandFinished { exit, .. } => Some(exit.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ends, [Exit::Code(125), Exit::Code(125)]);
}

#[tokio::test]
async fn as_elevated_a_named_shell_out_of_reach_is_refused_and_says_why() {
    if !elevated(is_elevated()) {
        return;
    }
    let place = place().await;
    let bin = place.path().join("bin");
    let own = std::env::current_exe().unwrap();
    let name = "a_session_without_a_safe_pwsh";
    let path = [("PATH", bin.as_os_str())];
    run(&own, name, place.path(), &path).await;
    assert!(
        !bin.join("pwsh.exe.ran").exists(),
        "the planted program ran"
    );
}
