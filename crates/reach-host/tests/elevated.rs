//! Windows, in an elevated process: the folder in which an elevated host keeps its
//! command files is out of reach of the programs of the same user that are not
//! elevated. The tests skip themselves, and say so, where this process is not
//! elevated; where `REQUIRE_ELEVATED_TESTS` is set, as in CI, that is a failure.
#![cfg(windows)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::io::AsHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use reach_audit::Exit;
use reach_host::{Chunk, CommandSpec, RunError, Runner, is_elevated};
use reach_proto::exec::Shell;
use reach_transfer::windows::{Label, NO_READ_UP, NO_WRITE_UP, hold_dir, label_of, own_level};
use tokio::sync::mpsc;

/// Says that a test did its checks, or that it did not, past the capture of the
/// test runner.
fn elevated() -> bool {
    let elevated = is_elevated();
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
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([at, to])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}

/// The run directory in `folder`, in which one runner lives.
fn run_dir(folder: &Path) -> PathBuf {
    let mut entries = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    entries.find(|path| path.is_dir()).unwrap()
}

/// A command that says `one` and waits until `go` is there.
fn waiting(go: &Path) -> CommandSpec {
    CommandSpec {
        seq: 1,
        shell: Some(Shell::Cmd),
        text: format!(
            "@echo one\r\n:wait\r\n@if not exist \"{}\" (ping -n 1 127.0.0.1 >nul & goto wait)\r\n",
            go.display()
        ),
        timeout: Duration::from_secs(60),
    }
}

#[tokio::test]
async fn as_elevated_the_command_files_are_in_a_folder_labelled_with_this_level() {
    if !elevated() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("folder");
    let runner = Runner::in_directory(&folder).unwrap();
    let own = Some(Label {
        level: own_level().unwrap(),
        mask: NO_WRITE_UP | NO_READ_UP,
    });
    let run = run_dir(&folder);
    for directory in [&folder, &run] {
        let held = hold_dir(directory).unwrap();
        assert_eq!(label_of(held.as_handle()).unwrap(), own);
    }
    let go = temp.path().join("go");
    let (out, mut chunks) = mpsc::channel(64);
    let look = async {
        assert!(matches!(chunks.recv().await, Some(Chunk::Stdout(_))));
        let file = fs::read_dir(&run).unwrap().next().unwrap().unwrap().path();
        let label = label_of(File::open(file).unwrap().as_handle()).unwrap();
        fs::write(&go, "").unwrap();
        label
    };
    let (ended, label) = tokio::join!(runner.run(waiting(&go), out), look);
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert_eq!(label, own);
}

/// Anybody at a lower level can have made it, with something in it or with a
/// hand on it.
#[test]
fn as_elevated_a_folder_without_the_label_is_refused_and_named() {
    if !elevated() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("run-elevated");
    fs::create_dir(&folder).unwrap();
    let refused = Runner::in_directory(&folder).err().expect("refused");
    assert!(matches!(refused, RunError::CommandFiles(_)), "{refused:?}");
    let said = refused.to_string();
    assert!(said.contains(folder.to_str().unwrap()), "{said}");
    assert!(said.contains("remove this folder"), "{said}");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);

    // Nor is another label enough: this one keeps nobody from reading.
    let labelled = Command::new("icacls")
        .arg(&folder)
        .args(["/setintegritylevel", "(OI)(CI)H"])
        .output()
        .unwrap();
    assert!(labelled.status.success(), "{labelled:?}");
    let refused = Runner::in_directory(&folder).err().expect("refused");
    assert!(matches!(refused, RunError::CommandFiles(_)), "{refused:?}");
}

/// The link leads to a folder that would do, so that it is the link that is
/// refused.
#[test]
fn as_elevated_a_link_in_its_place_is_refused() {
    if !elevated() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let [folder, link] = ["folder", "run-elevated"].map(|name| temp.path().join(name));
    drop(Runner::in_directory(&folder).unwrap());
    junction(&link, &folder);
    let refused = Runner::in_directory(&link).err().expect("refused");
    assert!(matches!(refused, RunError::CommandFiles(_)), "{refused:?}");
    let said = refused.to_string();
    assert!(said.contains(link.to_str().unwrap()), "{said}");
    assert!(said.contains("a link"), "{said}");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
}

const TRIES_FILE: &str = "REACH_HOST_TRIES_FILE";
/// Starts the lines in which the other process says how its tries went.
const WENT: &str = "went: ";

/// Not a test of its own: the program at a lower level.
#[test]
#[ignore = "started by as_elevated_a_lowered_token_cannot_create_or_change_a_command_file"]
fn tries_on_a_command_file() {
    let Some(file) = std::env::var_os(TRIES_FILE).map(PathBuf::from) else {
        return;
    };
    let run = file.parent().unwrap();
    let folder = run.parent().unwrap();
    println!("\n{WENT}level {}", own_level().unwrap());
    let tries = [
        ("create", fs::write(run.join("new"), "")),
        ("create a directory", fs::create_dir(run.join("newer"))),
        ("list", fs::read_dir(run).map(drop)),
        ("read", File::open(&file).map(drop)),
        (
            "write",
            OpenOptions::new().append(true).open(&file).map(drop),
        ),
        ("rename", fs::rename(&file, run.join("away"))),
        ("delete", fs::remove_file(&file)),
        ("create beside", fs::write(folder.join("new"), "")),
        (
            "rename the run directory",
            fs::rename(run, folder.join("away")),
        ),
        ("list the folder", fs::read_dir(folder).map(drop)),
    ];
    for (what, went) in tries {
        let error = went.err().and_then(|error| error.raw_os_error());
        println!("{WENT}{what} {error:?}");
    }
    // Its right to do this is one on what is above.
    let aside = folder.with_file_name("aside");
    println!("{WENT}swap {}", fs::rename(folder, aside).is_err());
}

/// Gives up every privilege but that to pass through directories, and then
/// starts the program it is given. A program that is not elevated never had
/// those to back up and to restore files, with which Windows asks neither the
/// access list nor the label; a new process gets what its parent has.
const WITHOUT_PRIVILEGES: &str = r#"param($program)
Add-Type -TypeDefinition @'
using System; using System.Runtime.InteropServices;
public static class Own {
  [StructLayout(LayoutKind.Sequential)] struct One { public uint Count, Low; public int High; public uint Attributes; }
  [DllImport("kernel32")] static extern IntPtr GetCurrentProcess();
  [DllImport("advapi32")] static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
  [DllImport("advapi32")] static extern bool AdjustTokenPrivileges(IntPtr token, bool all, ref One change, uint size, IntPtr before, IntPtr length);
  public static void Remove() {
    IntPtr token;
    if (!OpenProcessToken(GetCurrentProcess(), 0x28, out token)) throw new Exception("no token");
    for (uint privilege = 2; privilege <= 36; privilege++) {
      if (privilege == 23) continue;
      One change = new One { Count = 1, Low = privilege, Attributes = 4 };
      AdjustTokenPrivileges(token, false, ref change, 0, IntPtr.Zero, IntPtr.Zero);
    }
  }
}
'@
[Own]::Remove()
& $program --exact tries_on_a_command_file --ignored --nocapture
"#;

/// How the tries of `program` go; `without` is where to put the script by which
/// it is started without privileges, if it is.
fn tries_from(program: &Path, without: Option<&Path>, file: &Path) -> Vec<String> {
    let mut command;
    if let Some(script) = without {
        fs::write(script, WITHOUT_PRIVILEGES).unwrap();
        command = Command::new("powershell");
        command
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .args([script, program]);
    } else {
        command = Command::new(program);
        command
            .args(["--exact", "tries_on_a_command_file"])
            .args(["--ignored", "--nocapture"]);
    }
    let output = command.env(TRIES_FILE, file).output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.lines()
        .filter_map(|line| line.strip_prefix(WENT))
        .map(str::to_owned)
        .collect()
}

/// By a process one level below, as a program that is not elevated is beside one
/// that is: a new process gets no higher level than the label of its program file
/// says. The file is that of a running command, and one that nobody holds, so
/// that it is the label which refuses.
#[tokio::test]
async fn as_elevated_a_lowered_token_cannot_create_or_change_a_command_file() {
    const TRIES: [&str; 10] = [
        "create",
        "create a directory",
        "list",
        "read",
        "write",
        "rename",
        "delete",
        "create beside",
        "rename the run directory",
        "list the folder",
    ];
    if !elevated() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let script = temp.path().join("start.ps1");
    let program = temp.path().join("lowered.exe");
    fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let labelled = Command::new("icacls")
        .arg(&program)
        .args(["/setintegritylevel", "Medium"])
        .output()
        .unwrap();
    assert!(labelled.status.success(), "{labelled:?}");

    let folder = temp.path().join("folder");
    let runner = Runner::in_directory(&folder).unwrap();
    let run = run_dir(&folder);
    let mut refused = vec!["level 8192".to_owned()];
    // Access denied.
    refused.extend(TRIES.map(|what| format!("{what} Some(5)")));
    refused.push("swap true".to_owned());

    let go = temp.path().join("go");
    let (out, mut chunks) = mpsc::channel(64);
    let attack = async {
        assert!(matches!(chunks.recv().await, Some(Chunk::Stdout(_))));
        let file = fs::read_dir(&run).unwrap().next().unwrap().unwrap().path();
        assert_eq!(tries_from(&program, Some(&script), &file), refused);
        fs::write(&go, "").unwrap();
    };
    let (ended, ()) = tokio::join!(runner.run(waiting(&go), out), attack);
    assert_eq!(ended.unwrap(), Exit::Code(0));

    let free = run.join("command");
    fs::write(&free, "text").unwrap();
    assert_eq!(tries_from(&program, Some(&script), &free), refused);
    assert_eq!(fs::read_to_string(&free).unwrap(), "text");
    // The same program at the level of the host is refused none of it.
    let own = tries_from(&std::env::current_exe().unwrap(), None, &free);
    for (what, said) in TRIES.iter().zip(&own[1..]) {
        // The renamed file is no longer there to be deleted.
        let expected = if *what == "delete" { "Some(2)" } else { "None" };
        assert_eq!(*said, format!("{what} {expected}"));
    }
}
