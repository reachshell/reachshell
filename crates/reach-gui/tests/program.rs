//! The program from outside: its arguments, its output, its exit codes, and what
//! it lets others put into it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

#[cfg_attr(not(windows), allow(dead_code))] // The helper programs.
mod common;

use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use common::PROGRAM;

/// Runs a program to its end. One that opened a window instead would never get
/// there, so it is killed after a while.
fn output(command: &mut Command) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{command:?} was still running after 30 seconds");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// Refused: exit code 2, nothing on standard output, one line on standard error.
fn refusal(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let line = String::from_utf8(output.stderr.clone()).unwrap();
    assert!(line.ends_with('\n') && line.lines().count() == 1, "{line}");
    line
}

#[test]
fn version_is_printed_and_nothing_starts() {
    let output = output(Command::new(PROGRAM).arg("--version"));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        concat!("reachshell-app ", env!("CARGO_PKG_VERSION"), "\n")
    );
    assert!(output.stderr.is_empty());
}

/// The reason is lost then, and the exit code is not.
#[cfg(unix)]
#[tokio::test]
async fn a_refusal_that_nobody_reads_holds_nothing_up() {
    let (errors, _full) = common::nobody_reads().await;
    let mut app = tokio::process::Command::new(PROGRAM)
        .arg("--minimized")
        .stderr(errors)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(30), app.wait()).await;
    let status = ended.expect("it waits for somebody to read").unwrap();
    assert_eq!(status.code(), Some(2));
}

#[test]
fn any_other_argument_is_refused_with_exit_2() {
    for arguments in [
        &["--minimized"][..],
        &["--tray"],
        &["-h"],
        &["x"],
        &[""],
        &["--version", "x"],
        &["x", "--version"],
    ] {
        // The line for this, not the one for a missing display.
        let line = refusal(&output(Command::new(PROGRAM).args(arguments)));
        assert!(line.contains("takes no argument"), "{line}");
    }
}

#[test]
fn no_reachshell_variable_changes_anything() {
    let plain = output(Command::new(PROGRAM).arg("--version"));
    let with_variables = output(
        Command::new(PROGRAM)
            .arg("--version")
            .env("REACHSHELL_RELAY", "wss://relay.example")
            .env("REACHSHELL_RELAY_TOKEN", "a-token"),
    );
    assert_eq!(plain, with_variables);
}

#[cfg(target_os = "linux")]
#[test]
fn without_a_display_it_names_terminal_mode_and_exits_2() {
    let mut command = Command::new(PROGRAM);
    command.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
    assert!(refusal(&output(&mut command)).contains("reachshell host --no-gui"));
    // Set and empty is how some launchers say that there is none.
    command.env("DISPLAY", "").env("WAYLAND_DISPLAY", "");
    assert!(refusal(&output(&mut command)).contains("reachshell host --no-gui"));
}

/// Like the root test of `reachshell` (`tests/terminal.rs` there): only where it is
/// asked for, in the step of the workflow that has root.
#[cfg(unix)]
#[test]
fn as_root_the_app_refuses_and_names_terminal_mode() {
    use std::io::Write as _;

    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(PROGRAM);
    // `sudo` can leave the home of the person who called it.
    command
        .env("HOME", home.path())
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME");
    let is_root = reach_host::system_directories().is_some();
    let asked = std::env::var_os("REQUIRE_ROOT_TESTS").is_some();
    assert!(
        is_root || !asked,
        "REQUIRE_ROOT_TESTS is set, and this is not root"
    );
    if !asked {
        let _ = writeln!(std::io::stderr(), "SKIPPED: not asked for as root");
        return;
    }
    let line = refusal(&output(&mut command));
    assert!(line.contains("sudo reachshell host --no-gui"), "{line}");
    let left = std::fs::read_dir(home.path()).unwrap().count();
    assert_eq!(left, 0, "something was written in the home");
    let _ = writeln!(std::io::stderr(), "as root: checked");
}

#[cfg(windows)]
mod on_windows {
    use std::path::PathBuf;

    use super::common::example;
    use super::*;

    #[test]
    fn a_library_beside_the_program_is_not_loaded_by_name() {
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("loads_by_name.exe");
        std::fs::copy(example("loads_by_name"), &program).unwrap();
        // Any real library will do, under a name that the system does not have.
        let system = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(
            PathBuf::from(system).join("System32").join("version.dll"),
            directory.path().join("planted.dll"),
        )
        .unwrap();
        let run = |arguments: &[&str]| {
            let output = output(Command::new(&program).args(arguments));
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        // Windows does load it, unless told not to: else this would show nothing.
        assert_eq!(run(&["unguarded"]).trim(), "loaded");
        assert_eq!(run(&[]).trim(), "not loaded");
    }

    /// What a double-click brings about: no console and nowhere to write.
    fn started_by_a_double_click(argument: &str) -> String {
        let mut command = Command::new(example("without_standard_handles"));
        let output = output(command.arg(PROGRAM).arg(argument));
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn a_refused_argument_shows_a_box_with_the_fixed_text() {
        // As a file that was dropped on the icon arrives.
        let said = started_by_a_double_click(r"C:\Users\anna\dropped.txt");
        assert!(said.contains("box: reachshell\n"), "{said}");
        let text = "box: reachshell-app takes no argument except --version.\n";
        assert!(said.contains(text), "{said}");
        assert!(!said.contains("dropped"), "{said}");
        assert!(said.ends_with("exit: Some(2)\n"), "{said}");
    }

    #[test]
    fn version_shows_no_box() {
        assert_eq!(started_by_a_double_click("--version"), "exit: Some(0)\n");
    }

    #[test]
    fn the_environment_does_not_change_the_renderer_setup() {
        // Each asks for something else than the code does: a field that is read
        // from the environment has to show. A debug build has the two flags on.
        let flag = if cfg!(debug_assertions) { "0" } else { "1" };
        let variables = [
            ("WGPU_DX12_AGILITY_SDK_PATH", r"C:\planted"),
            ("WGPU_DX12_AGILITY_SDK_VERSION", "619"),
            ("WGPU_DX12_AGILITY_SDK_REQUIRE", "1"),
            ("WGPU_DX12_COMPILER", "dxc"),
            ("WGPU_DX12_PRESENTATION_SYSTEM", "visual"),
            ("WGPU_BACKEND", "vulkan"),
            ("WGPU_ADAPTER_NAME", "planted"),
            ("WGPU_POWER_PREF", "high"),
            ("WGPU_VALIDATION", flag),
            ("WGPU_DEBUG", flag),
        ];
        let print = |command: &mut Command| {
            let output = output(command);
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stdout).unwrap()
        };
        let mut command = Command::new(example("renderer_setup"));
        for (name, _) in variables {
            command.env_remove(name);
        }
        let plain = print(&mut command);
        let with_variables = print(command.envs(variables));
        assert_eq!(plain, with_variables);
        assert!(plain.contains("agility_sdk: None"), "{plain}");
        assert!(plain.contains("Backends(DX12)"), "{plain}");
    }

    /// What the build script and `main.rs` ask of the linker, read from the file.
    #[test]
    fn the_program_file_carries_its_load_flag_subsystem_and_manifest() {
        let file = std::fs::read(PROGRAM).unwrap();
        let u16_at = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;

        let header = u32_at(0x3c);
        assert_eq!(&file[header..header + 4], b"PE\0\0");
        let sections = usize::from(u16_at(header + 6));
        let optional = header + 24;
        assert_eq!(u16_at(optional), 0x20b, "a 64-bit program");
        assert_eq!(u16_at(optional + 68), 2, "a window program, no console");

        // Entry 10 of the data directory is the load configuration, which has
        // `DependentLoadFlags` at 0x4e.
        let address = u32_at(optional + 112 + 10 * 8);
        let table = optional + usize::from(u16_at(header + 20));
        let configuration = (0..sections)
            .map(|index| table + index * 40)
            .find_map(|section| {
                let within = address.checked_sub(u32_at(section + 12))?;
                (within < u32_at(section + 16)).then(|| u32_at(section + 20) + within)
            })
            .expect("a load configuration");
        assert_eq!(u16_at(configuration + 0x4e), 0x800, "system directory only");

        for part in ["asInvoker", "PerMonitorV2", "longPathAware"] {
            assert!(
                file.windows(part.len())
                    .any(|bytes| bytes == part.as_bytes()),
                "the manifest lacks {part}"
            );
        }
    }
}
