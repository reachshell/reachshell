//! The executable's arguments, output and exit codes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use common::{BINARY, Connected, PATIENCE, World, finish, first_line, spawn, text};
use reach_audit::{AuditWriter, Exit, Record, Side, TransferResult};
use reach_client::ipc::frame::ErrorKind;
#[cfg(unix)]
use reach_client::ipc::frame::{Reply, State, encode};
use reach_host::{Decision, EndReason, HostEvent};
#[cfg(unix)]
use reach_proto::exec::Shell;
use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
#[cfg(unix)]
use reach_proto::limits::IPC_REQUEST_TIMEOUT;
use reach_proto::limits::{MAX_IPC_CONNECTIONS, MAX_TRANSFER_PATH_LEN};
use reach_proto::relay::Role;
use reach_proto::setup::RelaySetup;
use reach_proto::transfer::Direction;
#[cfg(unix)]
use reach_proto::transfer::HostInfo;
use reach_tunnel::TunnelError;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A command in the host's default shell, by system.
fn per_system(sh: &'static str, powershell: &'static str) -> &'static str {
    if cfg!(windows) { powershell } else { sh }
}

/// A failure of `reachshell` itself: 125 and exactly one line.
fn assert_own_failure(output: &Output, says: &str) {
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(125), "{stderr}");
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert_eq!(stderr.lines().count(), 1, "{stderr:?}");
    assert!(stderr.starts_with("reachshell: "), "{stderr:?}");
    assert!(stderr.contains(says), "{stderr:?} does not say {says:?}");
}

#[test]
fn host_without_no_gui_names_the_app() {
    let Some(world) = World::new() else {
        return;
    };
    let output = world.run(&["host", "--relay", "wss://relay.example"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr).trim_end(),
        "For a window, start the app, reachshell-app; for this terminal, use --no-gui."
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn invariant_5_host_no_gui_with_piped_stdio_refuses() {
    let Some(world) = World::new() else {
        return;
    };
    let output = world.run(&["host", "--no-gui", "--relay", &world.relay]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("must run in a terminal window"));
    assert!(
        output.stdout.is_empty(),
        "no invite: {}",
        text(&output.stdout)
    );
    assert!(!world.host_logs().exists(), "no host was started");
}

#[test]
fn connect_prints_code_and_returns_while_pending() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    // Both outputs are read to their end: a session process that kept either
    // open would be seen here.
    let output = finish(
        world.command(&["connect", "-"]),
        host.invite.as_bytes(),
        Duration::from_secs(5),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let connected = common::Connected::read(&text(&output.stdout));
    world.remember(&connected.name);
    assert!(connected.name.starts_with("host-") && connected.name.len() == 9);
    let code = connected.code.as_bytes();
    assert_eq!(code.len(), 7);
    assert_eq!(code[3], b' ');
    host.until(|event| matches!(event, HostEvent::ApprovalRequested { .. }).then_some(()));
}

/// `connect` as a shell runs it that holds more copies of its output than the
/// three standard streams, as a login over SSH and many harnesses do.
fn connect_through_a_shell(world: &World, name: &str) -> Command {
    let direct = world.command(&[]);
    let mut shell = if cfg!(windows) {
        Command::new("cmd")
    } else {
        Command::new("sh")
    };
    for (variable, value) in direct.get_envs() {
        match value {
            Some(value) => shell.env(variable, value),
            None => shell.env_remove(variable),
        };
    }
    let script = format!("\"{BINARY}\" connect - --name {name} 3>&1 4>&2");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::raw_arg(&mut shell, format!("/S /C \"{script}\""));
    #[cfg(not(windows))]
    shell.args(["-c", &script]);
    shell
}

/// Whoever reads the output of the caller of `connect` to its end must not have
/// to wait for the session to end.
#[test]
fn the_session_process_keeps_nothing_of_its_caller_open() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.remember("kept");

    // Reads both streams to their end, within the patience of a test.
    let output = finish(
        connect_through_a_shell(&world, "kept"),
        host.invite.as_bytes(),
        PATIENCE,
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let connected = Connected::read(&text(&output.stdout));

    host.approve(&world.runtime, &connected.code);
    let waited = world.run(&["wait", "-s", "kept"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited.stderr));
    let ran = world.run(&["exec", "-s", "kept", "--", "echo alive"]);
    assert_eq!(ran.status.code(), Some(0), "{}", text(&ran.stderr));
    assert_eq!(text(&ran.stdout).trim_end(), "alive");
}

#[test]
fn connect_with_damaged_invite_exits_125_with_message() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let damaged = &host.invite[..host.invite.len() - 4];
    let output = world.run_with(&["connect", "-"], damaged.as_bytes());
    assert_own_failure(&output, "the invite is damaged");
    assert!(!text(&output.stderr).contains(&damaged[damaged.len() - 20..]));
    let output = world.run(&["connect", "nonsense"]);
    assert_own_failure(&output, "not a reachshell invite");
    let setup = RelaySetup {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: Some(AccessToken::parse("setup-token").unwrap()),
    };
    let setup = setup.encode();
    let output = world.run_with(&["connect", "-"], setup.as_bytes());
    assert_own_failure(&output, "this is a setup text, not an invite");
    let said = text(&output.stderr);
    assert!(!said.contains(&setup[5..25]) && !said.contains("setup-token"));
    let bad_name = ["connect", "-", "--name", "Not/A Name"];
    let output = world.run_with(&bad_name, host.invite.as_bytes());
    assert_own_failure(&output, "session name");
}

/// An invite that the shell has split must not come back in an error message.
#[test]
fn usage_errors_are_one_line_with_125_and_quote_no_value() {
    let Some(world) = World::new() else {
        return;
    };
    for args in [
        &["connect", "RS1first", "SECONDHALF"][..],
        &["connect", "RS1first", "--SECONDHALF"],
        &["relay", "--listen", "SECONDHALF"],
        &["host", "--relay-tokn=SECONDHALF"],
        &["exec", "echo", "SECONDHALF"],
        &["exec", "--timeout", "0", "--", "true"],
        &["exec", "--shell", "SECONDHALF", "--", "true"],
        &["exec", "--stdin", "--", "true"],
        &["exec"],
        &["SECONDHALF"],
    ] {
        let output = world.run(args);
        assert_own_failure(&output, "--help");
        assert!(!text(&output.stderr).contains("SECONDHALF"), "{args:?}");
    }
}

#[test]
fn help_says_where_secrets_show_and_what_exit_codes_mean() {
    let Some(world) = World::new() else {
        return;
    };
    let help = |args: &[&str]| {
        let mut command = world.command(args);
        command.env("REACHSHELL_RELAY_TOKEN", "sekret-token-value");
        let output = finish(command, b"", PATIENCE);
        assert_eq!(output.status.code(), Some(0));
        let said = text(&output.stdout);
        assert!(!said.contains("sekret-token-value"), "the token is in it");
        // Wrapped or not.
        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let top = help(&["--help"]);
    assert!(!top.contains("session-daemon"), "{top}");
    for (command, flag) in [
        ("host", "--relay-token"),
        ("relay", "--token"),
        ("setup-text", "--relay-token"),
    ] {
        let said = help(&[command, "--help"]);
        assert!(said.contains(flag), "{said}");
        assert!(said.contains("process list"), "{said}");
        assert!(said.contains("REACHSHELL_RELAY_TOKEN"), "{said}");
    }
    let relay = help(&["relay", "--help"]);
    assert!(relay.contains("--max-connections") && relay.contains("reverse proxy"));
    let setup = help(&["setup-text", "--help"]);
    for says in [
        "REACHSHELL_RELAY",
        "secret",
        "--output",
        "reachshell-setup.txt",
        "UTF-16",
        "let them read it",
        "125",
    ] {
        assert!(setup.contains(says), "{says}: {setup}");
    }
    let connect = help(&["connect", "--help"]);
    assert!(connect.contains("process list") && connect.contains("history"));
    assert!(connect.contains("standard input"));
    let exec = help(&["exec", "--help"]);
    for says in ["124", "125", "quoting", "byte for byte", "del \"%~f0\""] {
        assert!(exec.contains(says), "{says}: {exec}");
    }
}

#[test]
fn wait_then_exec_returns_remote_exit_code() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let output = world.run(&["exec", "-s", &name, "--", "exit", "7"]);
    assert_eq!(output.status.code(), Some(7), "{}", text(&output.stderr));
    // Without a name, the one session.
    let output = world.run(&["exec", "--", "echo", "hello"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout).trim_end(), "hello");
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
}

/// Busy says nothing about the host person, who has not decided yet.
#[test]
fn a_busy_session_process_is_not_a_refusal() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let connected = world.connect(&host, &["--name", "one"]);
    assert_eq!(connected.name, "one");
    // One more than there are places for; the others end with the session.
    let (done, ended) = mpsc::channel();
    for _ in 0..MAX_IPC_CONNECTIONS {
        let mut command = world.command(&["wait", "-s", "one"]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = spawn(&mut command);
        let done = done.clone();
        std::thread::spawn(move || done.send(child.wait_with_output()));
    }
    let output = ended.recv_timeout(PATIENCE).unwrap().unwrap();
    assert_own_failure(&output, "busy");
    let said = text(&output.stderr);
    assert!(said.contains("try again"), "{said}");
    assert!(!said.contains("approve"), "{said}");
    let output = world.run(&["exec", "-s", "one", "--", "true"]);
    assert_own_failure(&output, "busy");
}

#[test]
fn several_sessions_have_to_be_named() {
    let Some(world) = World::new() else {
        return;
    };
    let mut first = world.host();
    let mut second = world.host();
    let one = world.connect(&first, &["--name", "one"]);
    let two = world.connect(&second, &["--name", "two"]);
    let output = world.run(&["exec", "--", "true"]);
    assert_own_failure(&output, "one, two");
    // Not approved yet: nothing runs.
    let output = world.run(&["exec", "-s", "one", "--", "true"]);
    assert_own_failure(&output, "reachshell wait");
    // A second session process under a name leaves the first alone.
    let third = world.host();
    let output = world.run_with(&["connect", "-", "--name", "one"], third.invite.as_bytes());
    assert_own_failure(&output, "already running");
    first.approve(&world.runtime, &one.code);
    second.approve(&world.runtime, &two.code);
}

#[test]
fn exec_stdin_script_with_awkward_quoting() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let script = per_system(
        "cat <<'END'\nit's \"quoted\" $HOME `id` \\n \\ %PATH% ümlaut\n\n  two  spaces\nEND\n",
        "@'\nit's \"quoted\" $HOME `id` \\n \\ %PATH% umlaut\n\n  two  spaces\n'@\n",
    );
    let output = world.run_with(&["exec", "--stdin"], script.as_bytes());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let sent = host.until(|event| match event {
        HostEvent::CommandStarted { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(sent, script, "the text arrives byte for byte");
    let expected: Vec<&str> = script.lines().collect();
    let expected = &expected[1..expected.len() - 1];
    assert_eq!(text(&output.stdout).lines().collect::<Vec<_>>(), expected);
}

#[test]
fn exec_stdin_refuses_text_it_cannot_send_as_it_is() {
    let Some(world) = World::new() else {
        return;
    };
    let output = world.run_with(&["exec", "--stdin"], b"echo \xff\n");
    assert_own_failure(&output, "UTF-8");
    let long = vec![b'a'; reach_proto::limits::MAX_COMMAND_LEN + 1];
    let output = world.run_with(&["exec", "--stdin"], &long);
    assert_own_failure(&output, "1048576 bytes");
}

#[test]
fn exec_keeps_stdout_and_stderr_apart() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let script = per_system(
        "echo out; echo err >&2",
        "[Console]::Out.WriteLine('out'); [Console]::Error.WriteLine('err')",
    );
    let output = world.run_with(&["exec", "--stdin"], script.as_bytes());
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stdout).trim_end(), "out");
    assert_eq!(text(&output.stderr).trim_end(), "err");
}

#[test]
fn exec_passes_bytes_through_unchanged() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let script = per_system(
        "printf '\\377\\000\\001\\r\\n\\033[2J'",
        "[Console]::OpenStandardOutput().Write([byte[]](255,0,1,13,10,27,91,50,74),0,9)",
    );
    let output = world.run_with(&["exec", "--stdin"], script.as_bytes());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(output.stdout, b"\xff\x00\x01\r\n\x1b[2J");
}

#[test]
fn exec_timeout_exits_124() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let output = world.run(&["exec", "--timeout", "2", "--", "sleep", "30"]);
    assert_eq!(output.status.code(), Some(124), "{}", text(&output.stderr));
    assert_eq!(text(&output.stderr).lines().count(), 1);
}

#[test]
fn exec_whose_output_is_not_read_exits_125_quietly() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let script = per_system("head -c 3000000 /dev/zero", "'x' * 3000000");
    let mut command = world.command(&["exec", "--", script]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command);
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_exact(&mut [0; 16]).unwrap();
    drop(stdout);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(125), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
}

#[test]
fn exec_without_session_exits_125_and_says_how_to_connect() {
    let Some(world) = World::new() else {
        return;
    };
    let output = world.run(&["exec", "--", "true"]);
    assert_own_failure(&output, "reachshell connect");
    assert_own_failure(&world.run(&["wait"]), "reachshell connect");
    assert_own_failure(&world.run(&["disconnect"]), "reachshell connect");
    assert_own_failure(
        &world.run(&["exec", "-s", "gone", "--", "true"]),
        "reachshell connect",
    );
}

#[test]
fn disconnect_ends_session_and_host_reports_it() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let output = world.run(&["disconnect", "-s", &name]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let reason = host.until(|event| match event {
        HostEvent::SessionEnded { reason } => Some(*reason),
        _ => None,
    });
    assert_eq!(reason, EndReason::HelperDisconnected);
    assert_own_failure(
        &world.run(&["exec", "-s", &name, "--", "true"]),
        "no session",
    );
}

/// Every session process of `name`, with its arguments and environment.
fn session_processes<'a>(system: &'a mut System, name: &str) -> Vec<&'a sysinfo::Process> {
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cmd(UpdateKind::Always)
            .with_environ(UpdateKind::Always),
    );
    let name = format!("--name={}", name);
    system
        .processes()
        .values()
        // Linux lists threads too, each with the arguments of its process.
        .filter(|process| process.thread_kind().is_none())
        .filter(|process| {
            let args = process.cmd();
            args.iter().any(|arg| arg == "session-daemon") && args.iter().any(|arg| *arg == *name)
        })
        .collect()
}

/// The session process of `name`.
fn session_process<'a>(system: &'a mut System, name: &str) -> &'a sysinfo::Process {
    let daemons = session_processes(system, name);
    assert_eq!(daemons.len(), 1, "the session process runs");
    assert!(
        daemons[0].environ().iter().any(|value| value
            .to_string_lossy()
            .starts_with("REACHSHELL_RUNTIME_DIR=")),
        "the environment was read"
    );
    daemons[0]
}

/// `connect` run in a real job that ends when its caller does, with these limits
/// beside that.
#[cfg(windows)]
fn connect_in_a_job(world: &World, host: &common::Hosted, name: &str, limits: u32) -> Connected {
    // PowerShell compiles the calls it needs first.
    let output = finish(job(world, host, name, limits), b"", PATIENCE);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    Connected::read(&text(&output.stdout))
}

/// The script that runs `connect` in a job with these limits.
#[cfg(windows)]
fn job(world: &World, host: &common::Hosted, name: &str, limits: u32) -> Command {
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    let direct = world.command(&[]);
    let mut shell = Command::new("powershell");
    for (variable, value) in direct.get_envs() {
        match value {
            Some(value) => shell.env(variable, value),
            None => shell.env_remove(variable),
        };
    }
    shell
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/common/in_a_job.ps1"
        ))
        .args([
            "-Exe",
            BINARY,
            "-Invite",
            &host.invite,
            "-Name",
            name,
            "-Limits",
        ])
        .arg((KILL_ON_JOB_CLOSE | limits).to_string());
    world.remember(name);
    shell
}

#[cfg(windows)]
#[test]
fn the_session_process_outlives_a_job_that_permits_leaving() {
    const BREAKAWAY_OK: u32 = 0x0800;
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let connected = connect_in_a_job(&world, &host, "left", BREAKAWAY_OK);
    host.approve(&world.runtime, &connected.code);
    let waited = world.run(&["wait", "-s", "left"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited.stderr));
    let ran = world.run(&["exec", "-s", "left", "--", "echo alive"]);
    assert_eq!(ran.status.code(), Some(0), "{}", text(&ran.stderr));
}

/// As in a command that a reachshell host runs: the job keeps what is in it.
/// `connect` still works, and the session ends with the job.
#[cfg(windows)]
#[test]
fn the_session_process_ends_with_a_job_that_forbids_leaving() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let release = world.dir.path().join("release-the-job");
    let mut shell = job(&world, &host, "kept-in", 0);
    shell.arg("-Release").arg(&release);
    let running = std::thread::spawn(move || finish(shell, b"", PATIENCE));
    let mut system = System::new().unwrap();
    let by = Instant::now() + PATIENCE;
    // The search has to find the process while the job lives: one that finds
    // nothing would be satisfied at once below.
    while session_processes(&mut system, "kept-in").len() != 1 {
        assert!(!running.is_finished(), "connect ended unseen");
        assert!(Instant::now() < by, "no session process was found");
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::write(&release, "").unwrap();
    let output = running.join().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    Connected::read(&text(&output.stdout));
    let by = Instant::now() + PATIENCE;
    while !session_processes(&mut system, "kept-in").is_empty() {
        assert!(Instant::now() < by, "the session process outlived its job");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn invite_never_appears_in_daemon_arguments() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let connected = world.connect(&host, &[]);
    let mut system = System::new().unwrap();
    let daemon = session_process(&mut system, &connected.name);
    // Without its prefix, so that no spelling of the invite gets through.
    let part = &host.invite[host.invite.len() / 3..][..24];
    for value in daemon.cmd().iter().chain(daemon.environ()) {
        assert!(!value.to_string_lossy().contains(part));
    }
}

/// Without a variable that names it the device key is where the system keeps
/// the settings of a user.
#[cfg(unix)]
#[test]
fn the_device_key_is_kept_with_the_users_settings() {
    let Some(world) = World::new() else {
        return;
    };
    let settings = if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".config"
    };
    let home = world.dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let host = world.host();
    let mut command = world.command(&["connect", "-"]);
    command
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("REACHSHELL_DEVICE_KEY")
        .current_dir(world.dir.path());
    let output = finish(command, host.invite.as_bytes(), PATIENCE);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    world.remember(&Connected::read(&text(&output.stdout)).name);
    let key = home.join(settings).join("reachshell/device_key");
    assert!(key.is_file(), "{}", key.display());
}

#[test]
fn the_relay_token_is_not_in_the_session_process() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let mut command = world.command(&["connect", "-"]);
    command.env("REACHSHELL_RELAY_TOKEN", "sekret-relay-token");
    let output = finish(command, host.invite.as_bytes(), PATIENCE);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let connected = common::Connected::read(&text(&output.stdout));
    world.remember(&connected.name);
    let mut system = System::new().unwrap();
    let daemon = session_process(&mut system, &connected.name);
    for value in daemon.cmd().iter().chain(daemon.environ()) {
        assert!(!value.to_string_lossy().contains("sekret-relay-token"));
    }
}

/// No socket and no lock of a session: the directory of the sockets is empty or
/// was never made. One that cannot be read proves neither.
fn nothing_claimed(world: &World) {
    let left: Vec<_> = match std::fs::read_dir(world.dir.path().join("run")) {
        Ok(entries) => entries.map(|entry| entry.unwrap().file_name()).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("the directory of the sockets cannot be read: {error}"),
    };
    assert!(left.is_empty(), "{left:?}");
}

/// The directory of the logs is there and takes no new file: it has to be
/// written in to be found out.
#[cfg(unix)]
#[test]
fn connect_refuses_an_audit_directory_it_cannot_write_in() {
    use std::os::unix::fs::PermissionsExt;

    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let closed = world.dir.path().join("closed-logs");
    std::fs::create_dir(&closed).unwrap();
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o500)).unwrap();
    let mut command = world.command(&["connect", "-", "--name", "unrecorded"]);
    command.env("REACHSHELL_AUDIT_DIR", &closed);
    let output = finish(command, host.invite.as_bytes(), PATIENCE);
    assert_own_failure(&output, "audit log");
    assert!(text(&output.stderr).contains("closed-logs"));
    nothing_claimed(&world);
}

/// A full disk or a used-up quota lets an empty file be made and takes nothing
/// into it. A limit on the size of files stands in for them.
#[cfg(unix)]
#[test]
fn connect_refuses_an_audit_directory_that_takes_no_bytes() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    // Once, so that the device key is there: nothing else is written before.
    let first = world.connect(&host, &["--name", "first"]);
    let ended = world.run(&["disconnect", "-s", &first.name]);
    assert_eq!(ended.status.code(), Some(0), "{}", text(&ended.stderr));
    let host = world.host();
    let direct = world.command(&[]);
    let mut limited = Command::new("sh");
    for (variable, value) in direct.get_envs() {
        match value {
            Some(value) => limited.env(variable, value),
            None => limited.env_remove(variable),
        };
    }
    // The signal of the limit is ignored, so that writing fails instead.
    limited.args([
        "-c",
        "trap '' XFSZ; ulimit -f 0; exec \"$0\" \"$@\"",
        BINARY,
        "connect",
        "-",
        "--name",
        "unrecorded",
    ]);
    world.remember("unrecorded");
    let output = finish(limited, host.invite.as_bytes(), PATIENCE);
    assert_own_failure(&output, "audit log");
}

/// A session whose commands could not be recorded is not started: `connect` says
/// so, naming the directory, and leaves nothing behind.
#[test]
fn connect_refuses_an_audit_directory_it_cannot_use() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let in_the_way = world.dir.path().join("not-a-directory");
    std::fs::write(&in_the_way, "").unwrap();
    let mut command = world.command(&["connect", "-", "--name", "unrecorded"]);
    command.env("REACHSHELL_AUDIT_DIR", &in_the_way);
    let output = finish(command, host.invite.as_bytes(), PATIENCE);
    assert_own_failure(&output, "audit log");
    let said = text(&output.stderr);
    assert!(said.contains("not-a-directory"), "{said}");
    nothing_claimed(&world);
    // The invite was not used up.
    let connected = world.connect(&host, &["--name", "unrecorded"]);
    assert_eq!(connected.name, "unrecorded");
}

/// Where another user can write, or aim a link, they decide what the log of a
/// session is. `connect` names the directory and the reason, whether it was
/// named to it or is the usual one.
#[cfg(unix)]
#[test]
fn connect_refuses_an_audit_directory_that_is_not_the_users_alone() {
    let Some(world) = World::new() else {
        return;
    };
    let host = world.host();
    let refused = |directory: &Path, named: &str, state: &Path, says: &str| {
        let mut command = world.command(&["connect", "-", "--name", "unrecorded"]);
        command
            .env("REACHSHELL_AUDIT_DIR", named)
            .env("XDG_STATE_HOME", state);
        world.remember("unrecorded");
        let output = finish(command, host.invite.as_bytes(), PATIENCE);
        assert_own_failure(&output, "audit log");
        let said = text(&output.stderr);
        let wanted = format!("{}: {says}", directory.display());
        assert!(said.contains(&wanted), "no {wanted:?}: {said}");
        nothing_claimed(&world);
    };
    let unused = world.dir.path().join("unused");
    for (n, (unfit, says)) in common::UNFIT.into_iter().enumerate() {
        let named = world.dir.path().join(format!("named-{n}"));
        unfit.put(&named);
        refused(&named, named.to_str().unwrap(), &unused, says);
        // An empty variable counts as none.
        let state = world.dir.path().join(format!("state-{n}"));
        let usual = state.join("reachshell/audit");
        unfit.put(&usual);
        refused(&usual, "", &state, says);
    }
    refused(Path::new("/"), "/", &unused, "it belongs to user 0");
    assert!(!unused.exists());
    // The invite was not used up.
    world.connect(&host, &["--name", "unrecorded"]);
}

#[test]
fn an_empty_command_is_refused() {
    let Some(world) = World::new() else {
        return;
    };
    for args in [
        &["exec", "--stdin"][..],
        &["exec", "--"],
        &["exec", "--", ""],
    ] {
        assert_own_failure(&world.run(args), "");
    }
    assert_own_failure(&world.run(&["exec", "--stdin"]), "empty");
    assert_own_failure(&world.run(&["exec", "--", ""]), "empty");
}

#[test]
fn audit_verify_accepts_good_and_rejects_altered_log() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    world.run(&["exec", "--", "echo", "audited"]);
    world.run(&["disconnect", "-s", &name]);
    let log = std::fs::read_dir(world.helper_logs())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let good = std::fs::read_to_string(&log).unwrap();
    let verify = |content: &str| {
        let copy = world.dir.path().join("copy.jsonl");
        std::fs::write(&copy, content).unwrap();
        world.run(&["audit", "verify", copy.to_str().unwrap()])
    };

    let output = verify(&good);
    let said = text(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{said}");
    assert!(said.contains("records: 4\n"), "{said}");
    let hash = said.split("final hash: ").nth(1).unwrap();
    assert_eq!(hash.lines().next().unwrap().len(), 64, "{said}");
    assert!(said.contains("closed: yes"), "{said}");
    assert!(output.stderr.is_empty());

    let output = verify(&good.replacen("echo audited", "echo edited!", 1));
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).contains("line 3"),
        "{}",
        text(&output.stderr)
    );
    assert!(output.stdout.is_empty());

    let cut: String = good
        .lines()
        .take(3)
        .map(|line| format!("{line}\n"))
        .collect();
    let output = verify(&cut);
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).contains("closed: NO"));
    assert!(text(&output.stderr).contains("may have been cut off"));

    let missing = world.run(&["audit", "verify", "no-such-file"]);
    assert_eq!(missing.status.code(), Some(1));
}

/// Writes a log of one command and one transfer, with this exit, path and, if
/// there is one, this reason of the end.
fn write_log(path: &Path, side: Side, exit: i32, remote: &str, reason: Option<&str>) {
    let mut writer = AuditWriter::create(path).unwrap();
    let mut records = vec![
        Record::SessionOpened {
            side,
            session_id: "00112233445566778899aabbccddeeff".into(),
            host_key: "SHA256:host".into(),
            device_key: "SHA256:device".into(),
            helper_label: "anna".into(),
            verification_code: "123456".into(),
            relay: "wss://relay.example".into(),
            elevated: None,
            version: "0.1.0".into(),
        },
        Record::CommandStarted {
            seq: 1,
            shell: "sh".into(),
            text: "id".into(),
            text_sha256: "t".into(),
        },
        Record::CommandFinished {
            seq: 1,
            exit: Exit::Code(exit),
            stdout_sha256: "o".into(),
            stderr_sha256: "e".into(),
            stdout: String::new(),
            stderr: String::new(),
            truncated: false,
        },
        Record::TransferStarted {
            seq: 2,
            direction: Direction::ToHost,
            path: remote.into(),
            force: false,
        },
        Record::TransferFinished {
            seq: 2,
            result: TransferResult::Done,
            size: 1,
            sha256: "c".into(),
        },
    ];
    records.extend(reason.map(|reason| Record::SessionClosed {
        reason: reason.into(),
    }));
    for record in records {
        writer.append(1, &record).unwrap();
    }
}

#[test]
fn audit_compare_says_whether_two_logs_agree() {
    let Some(world) = World::new() else {
        return;
    };
    let file = |name: &str| world.dir.path().join(name).to_str().unwrap().to_owned();
    let write = |name: &str, side, exit, remote: &str, reason| {
        let path = file(name);
        write_log(Path::new(&path), side, exit, remote, reason);
        path
    };
    let helper = write("helper-log", Side::Helper, 0, "a", Some("x"));
    let host = write("host-log", Side::Host, 0, "a", Some("y"));
    let open = write("open-log", Side::Host, 0, "a", None);
    let evil = "a\u{1b}[2J\nthe logs agree";
    let other = write("other-log", Side::Host, 3, evil, Some("y"));

    for [mine, theirs] in [[&helper, &host], [&host, &helper]] {
        let output = world.run(&["audit", "compare", mine, theirs]);
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            text(&output.stdout),
            "the logs agree (1 commands, 1 transfers)\n"
        );
        assert!(output.stderr.is_empty());
    }

    let output = world.run(&["audit", "compare", &helper, &open]);
    let said = text(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{said}");
    let mut lines = said.lines();
    assert_eq!(
        lines.next(),
        Some("the logs agree (1 commands, 1 transfers)")
    );
    let note = lines.next().unwrap();
    assert!(
        note.starts_with("note: the host's log is not closed"),
        "{note}"
    );
    assert_eq!(lines.next(), None);

    let output = world.run(&["audit", "compare", &helper, &other]);
    assert_eq!(output.status.code(), Some(1));
    // Nothing of what a log says is repeated.
    assert_eq!(
        text(&output.stdout),
        "difference: command 1 did not end the same in both logs\n\
         difference: transfer 2 has another path in the other log\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn audit_compare_names_the_file_it_cannot_use() {
    let Some(world) = World::new() else {
        return;
    };
    let file = |name: &str| world.dir.path().join(name).to_str().unwrap().to_owned();
    let (helper, host) = (file("helper-log"), file("host-log"));
    write_log(Path::new(&helper), Side::Helper, 0, "a", None);
    write_log(Path::new(&host), Side::Host, 0, "a", None);
    let broken = file("broken-log");
    let good = std::fs::read_to_string(&host).unwrap();
    std::fs::write(&broken, good.replacen("\"id\"", "\"ls\"", 1)).unwrap();
    let no_opening = file("no-opening-log");
    AuditWriter::create(Path::new(&no_opening))
        .unwrap()
        .append(1, &Record::InfoSent { seq: 1 })
        .unwrap();

    for (bad, says) in [
        (&broken, "broken at line 3"),
        (&no_opening, "opening"),
        (&file("missing-log"), "missing-log"),
    ] {
        for [mine, theirs] in [[&helper, bad], [bad, &helper]] {
            let output = world.run(&["audit", "compare", mine, theirs]);
            let said = text(&output.stderr);
            assert_eq!(output.status.code(), Some(2), "{said}");
            assert!(output.stdout.is_empty());
            assert_eq!(said.lines().count(), 1, "{said}");
            assert!(said.contains(bad.as_str()), "{said}");
            assert!(!said.contains(helper.as_str()), "{said}");
            assert!(said.contains(says), "{said}");
        }
    }

    let output = world.run(&["audit", "compare", &helper, &helper]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("same side"));

    // The name of a file can come from the other side too.
    let output = world.run(&["audit", "compare", "a\u{1b}[2J", &helper]);
    assert_eq!(output.status.code(), Some(2));
    assert!(!text(&output.stderr).contains('\u{1b}'));

    assert_own_failure(&world.run(&["audit", "compare", &helper]), "THEIRS");
}

/// A child that is killed when this is dropped, so that a test that fails
/// half way leaves no relay running.
struct Guarded(Child);

impl Drop for Guarded {
    fn drop(&mut self) {
        // It may have ended by itself; either way it is gone after this.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_guarded_relay_does_not_outlive_the_test() {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["relay", "--listen", "127.0.0.1:0"]);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut relay = Guarded(spawn(&mut command));
    let line = first_line(relay.0.stdout.take().unwrap());
    let address = line.trim_end().rsplit(' ').next().unwrap();
    TcpStream::connect(address).expect("the relay listens");
    drop(relay);
    assert!(TcpStream::connect(address).is_err(), "the relay lives on");
}

#[test]
fn relay_token_can_come_from_environment() {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["relay", "--listen", "127.0.0.1:0"]);
    command
        .env("REACHSHELL_RELAY_TOKEN", "from-the-environment")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut relay = Guarded(spawn(&mut command));
    let line = first_line(relay.0.stdout.take().unwrap());
    let address = line.trim_end().rsplit(' ').next().unwrap();
    let url = RelayUrl::parse(&format!("ws://{address}")).unwrap();
    let session = SessionId::from_bytes([7; 16]);
    let token = AccessToken::parse("from-the-environment").unwrap();
    world.runtime.block_on(async {
        let refused = reach_tunnel::connect(&url, None, &session, Role::Helper).await;
        assert_eq!(refused.err(), Some(TunnelError::Unauthorized));
        let both = tokio::join!(
            reach_tunnel::connect(&url, Some(&token), &session, Role::Host),
            reach_tunnel::connect(&url, Some(&token), &session, Role::Helper),
        );
        assert!(both.0.is_ok() && both.1.is_ok());
    });
}

/// Whoever runs a relay sees each session end, with what it carried.
#[test]
fn a_relay_says_one_line_for_each_session() {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["relay", "--listen", "127.0.0.1:0"]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut relay = Guarded(spawn(&mut command));
    let wrote = drain(relay.0.stderr.take().unwrap());
    let line = first_line(relay.0.stdout.take().unwrap());
    let address = line.trim_end().rsplit(' ').next().unwrap();
    let url = RelayUrl::parse(&format!("ws://{address}")).unwrap();
    let session = SessionId::from_bytes([7; 16]);
    world.runtime.block_on(async {
        let (host, helper) = tokio::join!(
            reach_tunnel::connect(&url, None, &session, Role::Host),
            reach_tunnel::connect(&url, None, &session, Role::Helper),
        );
        drop(helper.unwrap());
        // The relay closes this end after it has written the line.
        let mut host = host.unwrap();
        let _ = tokio::io::AsyncReadExt::read_to_end(&mut host, &mut Vec::new()).await;
    });
    drop(relay);
    let wrote = wrote.recv_timeout(PATIENCE).unwrap();
    let lines: Vec<&str> = wrote.lines().filter(|l| l.starts_with("INFO ")).collect();
    assert_eq!(lines.len(), 1, "{wrote}");
    let id = session.to_string();
    for says in [&format!("session={}", &id[..8]), " bytes=0", " code=1000"] {
        assert!(lines[0].contains(says), "{says}: {wrote}");
    }
    assert!(!lines[0].contains("message="), "{wrote}");
}

/// An empty variable must not quietly open the relay to everyone.
#[test]
fn relay_refuses_an_empty_token() {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["relay", "--listen", "127.0.0.1:0"]);
    command.env("REACHSHELL_RELAY_TOKEN", "");
    let output = finish(command, b"", PATIENCE);
    assert_own_failure(&output, "access token is empty");
}

#[test]
fn connect_without_a_host_says_so() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let invite = host.invite.clone();
    world.runtime.block_on(host.handle.disconnect());
    host.until(|event| matches!(event, HostEvent::InviteSpent { .. }).then_some(()));
    // Until then the helper would be paired with the host that is closing.
    world.until_the_relay_holds_nothing();
    let since = Instant::now();
    let output = world.run_with(&["connect", "-"], invite.as_bytes());
    assert_own_failure(&output, "no host is waiting");
    assert!(since.elapsed() < PATIENCE);
}

/// A starter of another version may hand over the invite in another way, or mean
/// something else by it. The input is a pipe that is never written and stays open:
/// a session process that read it would not answer.
fn refuses_before_the_invite(number: Option<&str>) {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["session-daemon", "--name=fw", "--label=test"]);
    command
        .args(number)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut daemon = Guarded(spawn(&mut command));
    drop(command);
    let input = daemon.0.stdin.take().unwrap();
    assert_eq!(
        first_line(daemon.0.stdout.take().unwrap()),
        "other-version\n"
    );
    let by = Instant::now() + PATIENCE;
    let ended = loop {
        if let Some(ended) = daemon.0.try_wait().unwrap() {
            break ended;
        }
        assert!(Instant::now() < by, "it waits for the invite");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(ended.code(), Some(125));
    drop(input);
    nothing_claimed(&world);
}

#[test]
fn session_daemon_without_a_number_reads_no_invite() {
    refuses_before_the_invite(None);
}

#[test]
fn session_daemon_with_another_number_reads_no_invite() {
    for number in ["--start-version=0", "--start-version=2"] {
        refuses_before_the_invite(Some(number));
    }
}

/// And the invite is not used up by it.
#[test]
fn connect_says_what_it_said_when_the_name_is_in_use() {
    let Some(world) = World::new() else {
        return;
    };
    let (first, second) = (world.host(), world.host());
    world.connect(&first, &["--name", "fw"]);
    let taken = ["connect", "-", "--name", "fw"];
    let output = world.run_with(&taken, second.invite.as_bytes());
    assert_own_failure(&output, "");
    assert_eq!(
        text(&output.stderr).trim_end(),
        "reachshell: a session with this name is already running; disconnect it or choose \
         another name"
    );
    world.connect(&second, &["--name", "other"]);
}

/// The sentence above is the same whichever way the session process says it, and an app
/// has one of its own for a name in use.
#[test]
fn session_daemon_says_a_name_in_use_in_a_fixed_line() {
    let Some(world) = World::new() else {
        return;
    };
    let (first, second) = (world.host(), world.host());
    world.connect(&first, &["--name", "fw"]);
    let daemon = [
        "session-daemon",
        "--name=fw",
        "--label=test",
        "--start-version=1",
    ];
    let output = world.run_with(&daemon, second.invite.as_bytes());
    assert_eq!(output.status.code(), Some(125));
    assert_eq!(text(&output.stdout), "name-in-use\n");
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
}

/// Reads to the end in the background and then hands over everything.
fn drain(mut from: impl Read + Send + 'static) -> mpsc::Receiver<String> {
    let (done, read) = mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = from.read_to_end(&mut said);
        done.send(text(&said))
    });
    read
}

/// Invariant 7 rests on this: `tungstenite` writes the access token at trace
/// level, so no role may install anything that writes what libraries log. The
/// host on a terminal has its own test beside the other terminal tests.
#[test]
fn invariant_7_no_role_writes_a_library_log() {
    const TOKEN: &str = "sekret-access-token";
    let Some(world) = World::new() else {
        return;
    };
    let verbose = |args: &[&str]| {
        let mut command = world.command(args);
        command.env("RUST_LOG", "trace");
        command
    };

    let mut command = verbose(&["relay", "--listen", "127.0.0.1:0"]);
    command
        .env("REACHSHELL_RELAY_TOKEN", TOKEN)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut relay = Guarded(spawn(&mut command));
    // Taken as it comes: a full pipe would hold back a program that writes too
    // much, and the test would fail on something else.
    let relay_wrote = drain(relay.0.stderr.take().unwrap());
    let line = first_line(relay.0.stdout.take().unwrap());
    let address = line.trim_end().rsplit(' ').next().unwrap();
    let mut host = world.host_at(&format!("ws://{address}"), Some(TOKEN));

    // The session process, started as `connect` starts it, but with its
    // standard error kept: `connect` throws it away.
    let mut command = verbose(&[
        "session-daemon",
        "--name=quiet",
        "--label=test",
        "--start-version=1",
    ]);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut daemon = spawn(&mut command);
    drop(command);
    let daemon_wrote = drain(daemon.stderr.take().unwrap());
    let mut stdin = daemon.stdin.take().unwrap();
    stdin.write_all(host.invite.as_bytes()).unwrap();
    drop(stdin);
    let said = first_line(daemon.stdout.take().unwrap());
    let code = said.trim_end().strip_prefix("code ").expect(&said);
    world.remember("quiet");
    host.approve(&world.runtime, code);

    let quiet = |args: &[&str]| {
        let output = finish(verbose(args), b"", PATIENCE);
        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {stderr}");
        assert!(stderr.is_empty(), "{args:?} wrote: {stderr}");
    };
    quiet(&["wait", "-s", "quiet"]);
    quiet(&["exec", "-s", "quiet", "--", "echo", "done"]);
    quiet(&["disconnect", "-s", "quiet"]);
    daemon.wait().unwrap();
    let stderr = daemon_wrote.recv_timeout(PATIENCE).unwrap();
    assert!(stderr.is_empty(), "the session process wrote: {stderr}");

    // Ends what it writes, so that all of it can be read.
    drop(relay);
    for line in relay_wrote.recv_timeout(PATIENCE).unwrap().lines() {
        // First, so that no message below shows a token.
        assert!(
            !line.contains(TOKEN) && !line.contains("Bearer"),
            "the relay wrote a token"
        );
        // Its own events, `info` and above, and the warnings of the program.
        assert!(
            ["INFO ", "WARN ", "ERROR ", "reachshell: "]
                .iter()
                .any(|start| line.starts_with(start)),
            "the relay wrote: {line}"
        );
    }
}

/// `abc`, hashed.
const ABC_HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// The text of a path inside the directory of a test.
fn at(world: &World, name: &str) -> String {
    world.dir.path().join(name).to_str().unwrap().to_owned()
}

/// Success: exit 0, one line on standard output and nothing beside it.
fn said(output: &Output) -> String {
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let stdout = text(&output.stdout);
    assert_eq!(stdout.lines().count(), 1, "{stdout:?}");
    stdout.trim_end().to_owned()
}

/// A transfer that failed: exit 1 and exactly this line.
fn assert_failed(output: &Output, line: &str) {
    assert_eq!(output.status.code(), Some(1), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert_eq!(text(&output.stderr), format!("reachshell: {line}\n"));
}

#[test]
fn push_then_pull_gives_back_the_same_bytes() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let [source, there, back] = ["source", "there", "back"].map(|file| at(&world, file));
    let content: Vec<u8> = (0..=u8::MAX).cycle().take(1536).collect();
    std::fs::write(&source, &content).unwrap();

    let sent = said(&world.run(&["push", "-s", &name, &source, &there]));
    let start = format!("sent {source} to {there} (1.5 KiB, SHA-256 ");
    let hash = sent.strip_prefix(&start).expect(&sent);
    let hash = hash.strip_suffix(')').expect(&sent);
    assert_eq!(hash.len(), 64, "{sent}");
    assert_eq!(std::fs::read(&there).unwrap(), content);

    // Without a name, the one session.
    let received = said(&world.run(&["pull", &there, &back]));
    assert_eq!(
        received,
        format!("received {there} as {back} (1.5 KiB, SHA-256 {hash})")
    );
    assert_eq!(std::fs::read(&back).unwrap(), content);
}

#[test]
fn push_refuses_an_existing_remote_file_with_exit_1_and_force_replaces_it() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let [source, there] = ["source", "there"].map(|file| at(&world, file));
    std::fs::write(&source, "abc").unwrap();
    std::fs::write(&there, "old").unwrap();

    let output = world.run(&["push", &source, &there]);
    assert_failed(&output, "a file is already there (on the host)");
    assert_eq!(std::fs::read(&there).unwrap(), b"old");

    assert_eq!(
        said(&world.run(&["push", "--force", &source, &there])),
        format!(
            "sent {source} to {there} (3 B, SHA-256 {ABC_HASH}), replacing the file that was there"
        )
    );
    assert_eq!(std::fs::read(&there).unwrap(), b"abc");
}

#[test]
fn pull_refuses_an_existing_local_file_with_exit_1() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let [there, here, gone] = ["there", "here", "gone"].map(|file| at(&world, file));
    std::fs::write(&there, "abc").unwrap();
    std::fs::write(&here, "old").unwrap();

    let output = world.run(&["pull", &there, &here]);
    assert_failed(&output, "a file is already there (on this computer)");
    assert_eq!(std::fs::read(&here).unwrap(), b"old");
    let output = world.run(&["pull", &gone, &at(&world, "new")]);
    assert_failed(&output, "no such file (on the host)");

    assert_eq!(
        said(&world.run(&["pull", "--force", &there, &here])),
        format!(
            "received {there} as {here} (3 B, SHA-256 {ABC_HASH}), replacing the file that was there"
        )
    );
    assert_eq!(std::fs::read(&here).unwrap(), b"abc");
}

/// Making a path absolute drops a `/.` at its end, and with it the word that it
/// can only be a directory: `file/.` would become the file.
#[test]
fn a_local_path_that_can_only_be_a_directory_is_not_shortened_to_a_file() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let [there, here, new] = ["there", "here", "new"].map(|file| at(&world, file));
    std::fs::write(&there, "abc").unwrap();
    std::fs::write(&here, "old").unwrap();
    let endings: &[&str] = if cfg!(windows) {
        // The system leaves out dots and spaces at the end of a path.
        &["/.", "/", "\\.", "\\", "\\. ", "\\ ", "/...", "/. ."]
    } else {
        &["/.", "/"]
    };
    for ending in endings {
        let local = format!("{here}{ending}");
        let output = world.run(&["pull", "--force", &there, &local]);
        assert_own_failure(&output, "can only name a directory");
        assert_eq!(std::fs::read(&here).unwrap(), b"old", "{ending}");
        let output = world.run(&["push", &local, &new]);
        assert_own_failure(&output, "can only name a directory");
        assert!(!Path::new(&new).exists(), "{ending}");
    }
}

#[test]
fn a_relative_local_path_is_taken_from_the_current_directory() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let work = world.dir.path().join("work");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    std::fs::write(work.join("source"), "abc").unwrap();
    let there = at(&world, "there");
    let run_there = |args: &[&str]| {
        let mut command = world.command(args);
        command.current_dir(work.join("sub"));
        finish(command, b"", PATIENCE)
    };

    // The line has the path as it was given.
    let sent = said(&run_there(&["push", "../source", &there]));
    assert!(
        sent.starts_with(&format!("sent ../source to {there} (")),
        "{sent}"
    );
    assert_eq!(std::fs::read(&there).unwrap(), b"abc");

    let received = said(&run_there(&["pull", &there, "back"]));
    assert!(
        received.starts_with(&format!("received {there} as back (")),
        "{received}"
    );
    assert_eq!(std::fs::read(work.join("sub/back")).unwrap(), b"abc");
}

/// The path on this computer is made absolute and no more: resolved, it would
/// name the link's target, and `--force` would write through the link.
#[cfg(unix)]
#[test]
fn pull_force_replaces_a_link_and_leaves_its_target() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    world.session(&mut host);
    let [there, target, link] = ["there", "target", "link"].map(|file| at(&world, file));
    std::fs::write(&there, "abc").unwrap();
    std::fs::write(&target, "untouched").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    said(&world.run(&["pull", "--force", &there, &link]));
    assert!(std::fs::symlink_metadata(&link).unwrap().is_file());
    assert_eq!(std::fs::read(&link).unwrap(), b"abc");
    assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
}

#[test]
fn info_prints_what_the_host_said_and_json_is_one_object() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);

    let output = world.run(&["info", "-s", &name]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    let plain = text(&output.stdout);
    let pairs: Vec<_> = plain
        .lines()
        .map(|line| line.split_once(": ").expect(&plain))
        .collect();
    let mut keys: Vec<_> = pairs.iter().map(|(key, _)| *key).collect();
    // A system that states no release has no line for it.
    keys.retain(|key| *key != "release");
    assert_eq!(
        keys,
        [
            "version",
            "os",
            "arch",
            "user",
            "elevated",
            "default_shell",
            "shells"
        ],
        "{plain}"
    );
    let value = |key: &str| pairs.iter().find(|pair| pair.0 == key).unwrap().1;
    assert_eq!(value("os"), std::env::consts::OS);
    assert_eq!(value("arch"), std::env::consts::ARCH);
    assert_eq!(plain.contains("\nrelease: "), cfg!(unix), "{plain}");
    let shells: Vec<_> = value("shells").split(", ").collect();
    assert!(shells.contains(&value("default_shell")), "{plain}");

    let json = said(&world.run(&["info", "--json"]));
    let info: reach_proto::transfer::HostInfo = serde_json::from_str(&json).unwrap();
    assert_eq!(info.os, std::env::consts::OS);
    assert_eq!(info.user, value("user"));
}

#[test]
fn push_without_a_session_exits_125() {
    let Some(world) = World::new() else {
        return;
    };
    let file = at(&world, "file");
    for args in [
        &["push", &file, "there"][..],
        &["pull", "there", &file],
        &["info"],
        &["push", "-s", "gone", &file, "there"],
    ] {
        assert_own_failure(&world.run(args), "reachshell connect");
    }
}

#[test]
fn a_path_that_cannot_be_named_is_refused_before_a_session_is_asked() {
    let Some(world) = World::new() else {
        return;
    };
    let file = at(&world, "file");
    let longest = "a".repeat(MAX_TRANSFER_PATH_LEN);
    let longer = "a".repeat(MAX_TRANSFER_PATH_LEN + 1);
    for bad in [longer.as_str(), ""] {
        assert_own_failure(
            &world.run(&["push", &file, bad]),
            "the path on the host has to be 1 to 4096 bytes long",
        );
        assert_own_failure(
            &world.run(&["pull", bad, &file]),
            "the path on the host has to be 1 to 4096 bytes long",
        );
    }
    // The longest one goes on to the session, of which there is none.
    assert_own_failure(&world.run(&["push", &file, &longest]), "reachshell connect");
    // An empty path on this computer is no argument at all.
    assert_own_failure(&world.run(&["pull", &file, ""]), "<LOCAL>");
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_refused_in_words() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let Some(world) = World::new() else {
        return;
    };
    let odd = OsStr::from_bytes(b"od\xffd");
    let run = |first: &[&str], last: &[&OsStr]| {
        let mut command = world.command(first);
        command.args(last);
        finish(command, b"", PATIENCE)
    };
    // On this computer: the local socket carries text.
    let output = run(&["pull", "there"], &[odd]);
    assert_own_failure(&output, "the path on this computer is not UTF-8");
    // On the host.
    let output = run(&["push", "file"], &[odd]);
    assert_own_failure(&output, "--help");
}

/// The path as it was typed is plain text; the current directory is what is not.
#[cfg(target_os = "linux")]
#[test]
fn a_current_directory_that_is_not_utf8_is_named_as_the_reason() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let Some(world) = World::new() else {
        return;
    };
    let odd = world.dir.path().join(OsStr::from_bytes(b"od\xffd"));
    std::fs::create_dir(&odd).unwrap();
    for args in [["push", "plain", "there"], ["pull", "there", "plain"]] {
        let mut command = world.command(&args);
        command.current_dir(&odd);
        assert_own_failure(
            &finish(command, b"", PATIENCE),
            "taken from the current directory, is not UTF-8",
        );
    }
}

#[test]
fn the_new_commands_are_known_to_the_command_line_check() {
    let Some(world) = World::new() else {
        return;
    };
    for command in ["push", "pull", "info", "sessions", "setup-text"] {
        let output = world.run(&[command, "--no-such-flag"]);
        assert_own_failure(&output, &format!("see `reachshell {command} --help`"));
    }
}

/// A stand-in for the session process of the session `fake`, which answers one
/// request with `reply`: what a real host core would never say can be said.
#[cfg(unix)]
fn answering(world: &World, reply: Reply) {
    answering_in_turn(world, vec![reply]);
}

/// The same for as many requests as there are replies.
#[cfg(unix)]
fn answering_in_turn(world: &World, replies: Vec<Reply>) {
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;

    let run = world.dir.path().join("run");
    let mut private = std::fs::DirBuilder::new();
    private.recursive(true).mode(0o700).create(&run).unwrap();
    let _ = std::fs::remove_file(run.join("fake"));
    let listener = UnixListener::bind(run.join("fake")).unwrap();
    std::thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut length = [0; 4];
            stream.read_exact(&mut length).unwrap();
            let mut request = vec![0; u32::from_be_bytes(length) as usize];
            stream.read_exact(&mut request).unwrap();
            stream.write_all(&encode(&reply).unwrap()).unwrap();
        }
    });
}

/// Every string of it tries to steer the terminal or to add a line.
#[cfg(unix)]
fn hostile() -> HostInfo {
    HostInfo {
        version: "1\u{1b}[2J\u{1b}]0;title\u{7}".to_owned(),
        os: "linux\nelevated: false".to_owned(),
        arch: "a\r\u{9b}31m\u{7f}".to_owned(),
        release: Some("r\u{2028}elevated: false\u{2029}".to_owned()),
        user: format!("\u{202e}\u{2066}\u{e0041}{}", "u".repeat(5000)),
        elevated: true,
        default_shell: Shell::Sh,
        shells: vec![Shell::Sh, Shell::Bash],
    }
}

/// Whether `c` can do anything but stand there.
#[cfg(unix)]
fn steers(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{e0000}'..)
}

#[cfg(unix)]
#[test]
fn what_a_hostile_host_says_of_itself_starts_no_line_and_steers_no_terminal() {
    let Some(world) = World::new() else {
        return;
    };
    let info = hostile();
    answering(&world, Reply::Info { info: info.clone() });
    let output = world.run(&["info", "-s", "fake"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let plain = text(&output.stdout);
    assert!(!plain.chars().any(|c| c != '\n' && steers(c)), "{plain:?}");
    let lines: Vec<_> = plain.lines().collect();
    assert_eq!(lines.len(), 8, "{plain:?}");
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("elevated:"))
            .count(),
        1,
        "{plain:?}"
    );
    assert_eq!(lines[1], "os: linux\u{fffd}elevated: false");
    assert_eq!(lines[5], "elevated: true");
    assert_eq!(lines[6], "default_shell: sh");
    assert_eq!(lines[7], "shells: sh, bash");
    assert!(lines[4].ends_with(&"u".repeat(5000)));

    answering(&world, Reply::Info { info: info.clone() });
    let output = world.run(&["info", "-s", "fake", "--json"]);
    let json = said(&output);
    assert_eq!(output.stdout.last(), Some(&b'\n'));
    assert!(!json.chars().any(steers), "{json:?}");
    // Escaped, not altered.
    assert_eq!(serde_json::from_str::<HostInfo>(&json).unwrap(), info);
}

#[cfg(unix)]
#[test]
fn a_path_with_control_characters_is_echoed_visibly() {
    let Some(world) = World::new() else {
        return;
    };
    let done = || Reply::Transferred {
        size: 3,
        sha256: ABC_HASH.to_owned(),
        replaced: false,
    };
    let (local, remote) = ("lo\u{1b}\ncal", "re\u{202e}\rmote");
    let (shown_local, shown_remote) = (
        "lo\u{fffd}\u{fffd}cal",
        "\u{2068}re\u{fffd}\u{fffd}mote\u{2069}",
    );
    answering(&world, done());
    assert_eq!(
        said(&world.run(&["push", "-s", "fake", local, remote])),
        format!("sent {shown_local} to {shown_remote} (3 B, SHA-256 {ABC_HASH})")
    );
    answering(&world, done());
    assert_eq!(
        said(&world.run(&["pull", "-s", "fake", remote, local])),
        format!("received {shown_remote} as {shown_local} (3 B, SHA-256 {ABC_HASH})")
    );
}

/// As strict as the live view of the host: a blank that makes it another name
/// leaves a sign, and right-to-left letters turn nothing round outside the path.
#[cfg(unix)]
#[test]
fn a_path_that_ends_in_a_space_or_reads_from_the_right_is_echoed_as_the_live_view_shows_it() {
    let Some(world) = World::new() else {
        return;
    };
    let done = || Reply::Transferred {
        size: 3,
        sha256: ABC_HASH.to_owned(),
        replaced: false,
    };
    for (path, shown) in [
        ("there ", "there\u{fffd}"),
        ("the re  ", "the re\u{fffd}\u{fffd}"),
        ("there\u{a0}x", "\u{2068}there\u{fffd}x\u{2069}"),
        ("\u{5d0}\u{5d1}", "\u{2068}\u{5d0}\u{5d1}\u{2069}"),
    ] {
        answering(&world, done());
        assert_eq!(
            said(&world.run(&["push", "-s", "fake", "x", path])),
            format!("sent x to {shown} (3 B, SHA-256 {ABC_HASH})")
        );
        answering(&world, done());
        assert_eq!(
            said(&world.run(&["pull", "-s", "fake", path, "x"])),
            format!("received {shown} as x (3 B, SHA-256 {ABC_HASH})")
        );
    }
    // The local one too.
    answering(&world, done());
    assert_eq!(
        said(&world.run(&["pull", "-s", "fake", "there", "\u{5d0} "])),
        format!("received there as \u{2068}\u{5d0}\u{fffd}\u{2069} (3 B, SHA-256 {ABC_HASH})")
    );
}

#[cfg(unix)]
#[test]
fn a_session_error_of_a_transfer_or_of_info_is_125_and_says_what_did_not_happen() {
    let Some(world) = World::new() else {
        return;
    };
    let error = |kind, message: &str| Reply::Error {
        kind,
        message: message.to_owned(),
    };
    let push: &[&str] = &["push", "-s", "fake", "file", "there"];
    let pull: &[&str] = &["pull", "-s", "fake", "there", "file"];
    let info: &[&str] = &["info", "-s", "fake"];
    for (args, kind, message, says) in [
        (
            push,
            ErrorKind::Busy,
            "busy; try again",
            "the transfer was not started: busy; try again",
        ),
        (
            pull,
            ErrorKind::Refused,
            "why",
            "the file was not transferred: why",
        ),
        (
            push,
            ErrorKind::Lost,
            "why",
            "why; check the target before trying again",
        ),
        (
            push,
            ErrorKind::BadRequest,
            "why",
            "refused the request: why",
        ),
        (
            info,
            ErrorKind::Refused,
            "unreadable",
            "no information about the host: unreadable",
        ),
        (
            info,
            ErrorKind::Busy,
            "busy; try again",
            "no information about the host: busy; try again",
        ),
    ] {
        answering(&world, error(kind, message));
        let output = world.run(args);
        assert_own_failure(&output, says);
        assert!(
            !text(&output.stderr).contains("command"),
            "{}",
            text(&output.stderr)
        );
    }
}

/// Whoever can serve the local socket of this user is this user, but what it
/// says is still put on a terminal: no word of it steers one.
#[cfg(unix)]
#[test]
fn what_a_session_process_says_in_an_error_cannot_steer_the_terminal() {
    let Some(world) = World::new() else {
        return;
    };
    let said = "a\u{1b}[2Jb\u{202e}c\u{7}d";
    let shown = "a\u{fffd}[2Jb\u{fffd}c\u{fffd}d";
    for args in [
        &["push", "-s", "fake", "file", "there"][..],
        &["pull", "-s", "fake", "there", "file"],
        &["info", "-s", "fake"],
        &["exec", "-s", "fake", "--", "true"],
        &["wait", "-s", "fake"],
    ] {
        for kind in [ErrorKind::Lost, ErrorKind::BadRequest, ErrorKind::Busy] {
            answering(
                &world,
                Reply::Error {
                    kind,
                    message: said.to_owned(),
                },
            );
            let output = world.run(args);
            assert_own_failure(&output, shown);
        }
    }
}

/// The digest is printed, so it is what a digest is or the reply is none.
#[cfg(unix)]
#[test]
fn a_digest_that_is_none_is_not_printed() {
    let Some(world) = World::new() else {
        return;
    };
    for sha256 in [
        String::new(),
        "\u{1b}[2J".to_owned(),
        ABC_HASH.to_uppercase(),
        ABC_HASH[1..].to_owned(),
        format!("{ABC_HASH}0"),
        format!("{}g", &ABC_HASH[1..]),
    ] {
        for args in [
            ["push", "-s", "fake", "file", "there"],
            ["pull", "-s", "fake", "there", "file"],
        ] {
            answering(
                &world,
                Reply::Transferred {
                    size: 3,
                    sha256: sha256.clone(),
                    replaced: false,
                },
            );
            let output = world.run(&args);
            assert_own_failure(&output, "malformed message");
        }
    }
}

/// No approval comes any more once a session has ended, so nobody is sent to
/// wait for one. The session process still answers for a moment then.
#[cfg(unix)]
#[test]
fn a_command_that_comes_after_the_end_is_told_to_connect_and_not_to_wait() {
    let Some(world) = World::new() else {
        return;
    };
    let refused = Reply::Error {
        kind: ErrorKind::NotActive,
        message: "why".to_owned(),
    };
    let status = |state| Reply::Status {
        state,
        code: "123456".to_owned(),
        host_label: String::new(),
    };
    let ended = "reachshell: session \"fake\" has ended: why; connect with a new invite\n";
    let waiting = "reachshell: session \"fake\" is not active: why; wait for approval with \
                   `reachshell wait -s fake`, or connect with a new invite\n";
    for args in [
        &["exec", "-s", "fake", "--", "true"][..],
        &["push", "-s", "fake", "file", "there"],
        &["pull", "-s", "fake", "there", "file"],
        &["info", "-s", "fake"],
    ] {
        for (state, says) in [
            (Some(State::Ended), ended),
            // The session process is gone by the time it is asked.
            (None, ended),
            (Some(State::Pending), waiting),
        ] {
            let mut replies = vec![refused.clone()];
            replies.extend(state.map(status));
            answering_in_turn(&world, replies);
            let output = world.run(args);
            assert_eq!(output.status.code(), Some(125), "{args:?} {state:?}");
            assert_eq!(text(&output.stderr), says, "{args:?} {state:?}");
        }
    }
}

/// What a command that did well printed, as many lines as it is.
fn printed(output: &Output) -> String {
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    text(&output.stdout).trim_end().to_owned()
}

/// The exit code, and one line that says which session ended and why.
fn assert_ended(output: &Output, code: i32, name: &str, why: &str) {
    assert_eq!(output.status.code(), Some(code), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    assert_eq!(
        text(&output.stderr),
        format!("reachshell: session \"{name}\" ended: {why}\n")
    );
}

const REFUSED: &str = "the host did not approve the session";
const LOST: &str = "the connection to the host was lost";

/// Connects as `name` to a new host that refuses, and waits for the session
/// process to be gone without anybody having asked it.
fn refused_unseen(world: &World, name: &str) {
    let mut host = world.host();
    world.connect(&host, &["--name", name]);
    host.until(|event| matches!(event, HostEvent::ApprovalRequested { .. }).then_some(()));
    world.runtime.block_on(host.handle.decide(Decision::Deny));
    world.until_over(name);
}

#[test]
fn a_refusal_nobody_waited_for_is_said_by_the_next_command() {
    let Some(world) = World::new() else {
        return;
    };
    refused_unseen(&world, "one");
    assert_ended(&world.run(&["wait", "-s", "one"]), 1, "one", REFUSED);
    assert_own_failure(&world.run(&["wait", "-s", "one"]), "reachshell connect");
}

#[test]
fn a_lost_session_is_said_once() {
    let Some(world) = World::new() else {
        return;
    };
    // A relay of its own, to take away.
    let mut command = world.command(&["relay", "--listen", "127.0.0.1:0"]);
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut relay = Guarded(spawn(&mut command));
    let line = first_line(relay.0.stdout.take().unwrap());
    let address = line.trim_end().rsplit(' ').next().unwrap();
    let mut host = world.host_at(&format!("ws://{address}"), None);
    let name = world.session(&mut host);
    drop(relay);
    world.until_over(&name);
    // Without a name, the one note.
    assert_ended(&world.run(&["exec", "--", "true"]), 125, &name, LOST);
    assert_own_failure(&world.run(&["exec", "--", "true"]), "reachshell connect");
}

/// `push`, `pull`, `info` and `disconnect` find their session as `wait` and
/// `exec` do.
#[test]
fn every_command_that_needs_a_session_says_why_it_ended() {
    let Some(world) = World::new() else {
        return;
    };
    let file = at(&world, "file");
    let commands: [&[&str]; 6] = [
        &["wait"],
        &["exec", "--", "true"],
        &["push", &file, "there"],
        &["pull", "there", &file],
        &["info"],
        &["disconnect"],
    ];
    // A refusal is 1 to `wait` only: of every other command 125 says that it
    // did not run, and the status of `exec` is otherwise the host command's.
    for (kind, command) in [ErrorKind::NotActive, ErrorKind::Refused]
        .into_iter()
        .flat_map(|kind| commands.map(|command| (kind, command)))
    {
        let code = if kind == ErrorKind::Refused && command == ["wait"] {
            1
        } else {
            125
        };
        for named in [true, false] {
            world.sockets().leave_note("gone", kind, "why").unwrap();
            let mut args = vec![command[0]];
            if named {
                args.extend(["-s", "gone"]);
            }
            args.extend(&command[1..]);
            assert_ended(&world.run(&args), code, "gone", "why");
            assert!(!world.note_file("gone").exists(), "{args:?}");
        }
    }
}

#[test]
fn several_ended_sessions_have_to_be_named() {
    let Some(world) = World::new() else {
        return;
    };
    for name in ["two", "one"] {
        world
            .sockets()
            .leave_note(name, ErrorKind::Refused, REFUSED)
            .unwrap();
    }
    assert_own_failure(
        &world.run(&["wait"]),
        "no session is running; several have ended, name one of them: one, two",
    );
    assert_ended(&world.run(&["wait", "-s", "two"]), 1, "two", REFUSED);
}

#[test]
fn disconnect_leaves_no_note() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let output = world.run(&["disconnect", "-s", &name]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    world.until_over(&name);
    assert_own_failure(&world.run(&["wait", "-s", &name]), "reachshell connect");
    assert_eq!(said(&world.run(&["sessions"])), "no sessions");
}

#[test]
fn sessions_lists_pending_with_its_code_then_active_then_ended() {
    let Some(world) = World::new() else {
        return;
    };
    let pending_host = world.host();
    let code = world.connect(&pending_host, &["--name", "a"]).code;
    let mut active_host = world.host();
    let active = world.connect(&active_host, &["--name", "b"]);
    active_host.approve(&world.runtime, &active.code);
    let waited = world.run(&["wait", "-s", "b"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited.stderr));
    refused_unseen(&world, "c");

    let listed = world.run(&["sessions"]);
    assert_eq!(listed.status.code(), Some(0), "{}", text(&listed.stderr));
    assert!(listed.stderr.is_empty(), "{}", text(&listed.stderr));
    assert_eq!(
        text(&listed.stdout),
        format!("a  pending  code {code}\nb  active\nc  ended  {REFUSED}\n")
    );
    // What was shown is gone.
    refused_unseen(&world, "d");
    let json = said(&world.run(&["sessions", "--json"]));
    assert_eq!(json.lines().count(), 1, "{json}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        serde_json::json!([
            {"name": "a", "state": "pending", "code": code.replace(' ', "")},
            {"name": "b", "state": "active"},
            {"name": "d", "state": "ended", "message": REFUSED},
        ])
    );
    assert_eq!(
        printed(&world.run(&["sessions"])),
        format!("a  pending  code {code}\nb  active")
    );
}

#[test]
fn sessions_with_nothing_says_so_and_exits_0() {
    let Some(world) = World::new() else {
        return;
    };
    assert_eq!(said(&world.run(&["sessions"])), "no sessions");
    assert_eq!(said(&world.run(&["sessions", "--json"])), "[]");
    let help = printed(&world.run(&["sessions", "--help"]));
    assert!(help.contains("<name>.lock"), "{help}");
}

#[test]
fn a_note_older_than_a_day_is_cleared_by_connect() {
    let Some(world) = World::new() else {
        return;
    };
    for name in ["old", "new"] {
        world
            .sockets()
            .leave_note(name, ErrorKind::Lost, LOST)
            .unwrap();
    }
    let day = Duration::from_secs(24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(world.note_file("old"))
        .unwrap()
        .set_modified(SystemTime::now() - day - Duration::from_secs(60))
        .unwrap();
    let host = world.host();
    world.connect(&host, &["--name", "one"]);
    assert!(!world.note_file("old").exists());
    assert!(world.note_file("new").exists());
}

/// A session that ends unasked can then leave no note, so its helper hears of
/// it before.
#[test]
fn connect_says_what_is_in_the_place_of_a_note() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let place = world.note_file("fw");
    let runs = world.dir.path().join("run");
    if !runs.exists() {
        std::fs::create_dir(&runs).unwrap();
    }
    #[cfg(unix)]
    std::fs::set_permissions(&runs, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    std::fs::create_dir_all(place.join("something")).unwrap();
    let output = world.run_with(&["connect", "-", "--name", "fw"], host.invite.as_bytes());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let connected = Connected::read(&text(&output.stdout));
    world.remember("fw");
    let said = text(&output.stderr);
    assert!(
        said.starts_with("reachshell: no note can say why this session ends: ")
            && said.contains("fw.ended"),
        "{said}"
    );
    assert_eq!(said.lines().count(), 1, "{said}");
    host.approve(&world.runtime, &connected.code);
    assert!(place.join("something").is_dir());
}

/// Stands in for a session process of `name`, which answers every request with
/// `reply`, or with nothing at all.
#[cfg(unix)]
fn standing_in(world: &World, name: &str, reply: Option<Reply>) {
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixListener;

    let run = world.dir.path().join("run");
    let mut private = std::fs::DirBuilder::new();
    private.recursive(true).mode(0o700).create(&run).unwrap();
    let listener = UnixListener::bind(run.join(name)).unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut length = [0; 4];
            // Who only looks whether something listens sends nothing.
            if stream.read_exact(&mut length).is_err() {
                continue;
            }
            let mut request = vec![0; u32::from_be_bytes(length) as usize];
            stream.read_exact(&mut request).unwrap();
            if let Some(reply) = &reply {
                stream.write_all(&encode(reply).unwrap()).unwrap();
            }
            held.push(stream);
        }
    });
}

#[cfg(unix)]
#[test]
fn sessions_says_which_session_process_does_not_say_how_it_is() {
    let Some(world) = World::new() else {
        return;
    };
    let status = |state| Reply::Status {
        state,
        code: "1\u{1b}[2J\n".to_owned(),
        host_label: String::new(),
    };
    let busy = Reply::Error {
        kind: ErrorKind::Busy,
        message: "busy".to_owned(),
    };
    standing_in(&world, "busy", Some(busy));
    standing_in(&world, "mute-1", None);
    standing_in(&world, "mute-2", None);
    standing_in(&world, "mute-3", None);
    standing_in(&world, "odd", Some(Reply::Done));
    // Ending: it is told by its note where there is one.
    standing_in(&world, "over", Some(status(State::Ended)));
    standing_in(&world, "leaving", Some(status(State::Ended)));
    standing_in(&world, "steering", Some(status(State::Pending)));
    world
        .sockets()
        .leave_note("leaving", ErrorKind::Lost, "a\nb\u{202e}")
        .unwrap();
    // A note of the last session of a name says nothing of the one whose
    // process is there, whatever it answers, and stays.
    standing_in(&world, "again", Some(status(State::Active)));
    let kept = ["again", "busy", "mute-1", "odd", "steering"];
    for name in kept {
        world
            .sockets()
            .leave_note(name, ErrorKind::Lost, "stale")
            .unwrap();
    }

    let since = Instant::now();
    let listed = printed(&world.run(&["sessions"]));
    // Asked side by side, and each within the limit of a request.
    assert!(
        since.elapsed() < 2 * IPC_REQUEST_TIMEOUT,
        "{:?}",
        since.elapsed()
    );
    assert_eq!(
        listed,
        "again  active\n\
         busy  busy\n\
         mute-1  not answering\n\
         mute-2  not answering\n\
         mute-3  not answering\n\
         odd  not answering\n\
         over  ended\n\
         steering  pending  code 1\u{fffd}[2J\u{fffd}\n\
         leaving  ended  a\u{fffd}b\u{fffd}"
    );
    for name in kept {
        assert!(world.note_file(name).exists(), "{name}");
    }
}

#[cfg(unix)]
#[test]
fn what_a_note_says_steers_no_terminal() {
    let Some(world) = World::new() else {
        return;
    };
    let hostile = "a\u{1b}[2J\nreachshell: all is well\u{9b}\u{202e}";
    let shown = "a\u{fffd}[2J\u{fffd}reachshell: all is well\u{fffd}\u{fffd}";
    let leave = || {
        world
            .sockets()
            .leave_note("one", ErrorKind::Lost, hostile)
            .unwrap();
    };
    leave();
    assert_ended(&world.run(&["wait"]), 125, "one", shown);
    leave();
    assert_eq!(
        said(&world.run(&["sessions"])),
        format!("one  ended  {shown}")
    );
    leave();
    let json = said(&world.run(&["sessions", "--json"]));
    assert!(!json.chars().any(steers), "{json:?}");
    // Escaped, not altered.
    let read: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(read[0]["message"], hostile);
}

/// A device key named relatively would put the notes under whatever directory a
/// command is run in.
#[cfg(windows)]
#[test]
fn a_note_beside_a_relative_device_key_is_not_read() {
    let Some(world) = World::new() else {
        return;
    };
    let planted = world.dir.path().join("sessions");
    std::fs::create_dir_all(&planted).unwrap();
    std::fs::write(
        planted.join("planted.ended"),
        r#"{"kind":"lost","message":"planted"}"#,
    )
    .unwrap();
    let mut command = world.command(&["wait", "-s", "planted"]);
    command
        .env_remove("REACHSHELL_RUNTIME_DIR")
        .env("REACHSHELL_DEVICE_KEY", "key")
        .current_dir(world.dir.path());
    assert_own_failure(&finish(command, b"", PATIENCE), "reachshell connect");
    assert!(planted.join("planted.ended").exists());
}

/// Who names a place for the device key has the notes there too, and not at the
/// usual place.
#[cfg(windows)]
#[test]
fn a_note_beside_a_named_device_key_is_read() {
    let Some(world) = World::new() else {
        return;
    };
    let beside = world.dir.path().join("named");
    std::fs::create_dir_all(beside.join("sessions")).unwrap();
    std::fs::write(
        beside.join("sessions").join("told.ended"),
        r#"{"kind":"lost","message":"the reason in the note"}"#,
    )
    .unwrap();
    let mut command = world.command(&["wait", "-s", "told"]);
    command
        .env_remove("REACHSHELL_RUNTIME_DIR")
        .env("REACHSHELL_DEVICE_KEY", beside.join("device_key"));
    let ended = finish(command, b"", PATIENCE);
    let said = text(&ended.stderr);
    assert!(said.contains("the reason in the note"), "{said}");
}

/// A copy of `reachshell` that Windows starts one integrity level below this
/// process: a new process has no higher one than the label of its program file
/// says. Low would prove nothing beside an elevated process, because Windows
/// takes a pipe without a label for Medium.
#[cfg(windows)]
fn lowered(world: &World) -> std::path::PathBuf {
    let copy = world.dir.path().join("lowered.exe");
    std::fs::copy(BINARY, &copy).unwrap();
    let mut label = Command::new("icacls");
    let below = if reach_host::is_elevated() {
        "Medium"
    } else {
        "Low"
    };
    label.arg(&copy).args(["/setintegritylevel", below]);
    let labelled = finish(label, b"", PATIENCE);
    assert!(labelled.status.success(), "{}", text(&labelled.stdout));
    copy
}

/// Threat 11: the session process has a higher integrity level than the command,
/// as one that was started from an elevated terminal has.
#[cfg(windows)]
#[test]
fn invariant_10_a_command_of_lower_integrity_is_refused_and_told_why() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let program = lowered(&world);
    let run_lowered = |args: &[&str]| {
        let mut command = Command::new(&program);
        let usual = world.command(args);
        command.args(args);
        for (key, value) in usual.get_envs() {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        finish(command, b"", PATIENCE)
    };

    let refusal = format!(
        "session \"{name}\" runs elevated and this command does not; run it from an elevated \
         terminal. Nothing was sent."
    );
    let session = ["-s", name.as_str()];
    for command in [
        &["wait"][..],
        &["exec", "--", "Write-Output ran"],
        &["info"],
        &["disconnect"],
    ] {
        let args = [&command[..1], &session, &command[1..]].concat();
        assert_own_failure(&run_lowered(&args), &refusal);
    }
    // The only session is found without its name too.
    assert_own_failure(&run_lowered(&["info"]), &refusal);

    assert_eq!(
        printed(&run_lowered(&["sessions"])),
        format!("{name}  elevated")
    );
    let json = printed(&run_lowered(&["sessions", "--json"]));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap(),
        serde_json::json!([{"name": name, "state": "elevated"}])
    );

    // The session is as it was for a command of its own level.
    assert_eq!(
        printed(&world.run(&["sessions"])),
        format!("{name}  active")
    );
}

/// Stands for an access token in the tests of `setup-text`. No assertion there
/// prints what it compares, so that no token is in the log of a test run.
const SETUP_TOKEN: &str = "not-a-real-token";
const SETUP_RELAY: &str = "wss://relay.example/ws";

/// What `setup-text` is to print for [`SETUP_RELAY`].
fn setup_line(token: Option<&str>) -> Vec<u8> {
    let setup = RelaySetup {
        relay: RelayUrl::parse(SETUP_RELAY).unwrap(),
        access_token: token.map(|token| AccessToken::parse(token).unwrap()),
    };
    format!("{}\n", *setup.encode()).into_bytes()
}

/// Neither the token nor the finished text is in what was said.
fn assert_tells_no_secret(output: &Output) {
    let said = text(&output.stderr);
    assert!(
        !said.contains(SETUP_TOKEN),
        "the token is on standard error"
    );
    assert!(
        !said.contains("rss1."),
        "the setup text is on standard error"
    );
}

/// Exit 0, and on standard output exactly the text for [`SETUP_RELAY`].
fn assert_printed(output: &Output, token: Option<&str>) {
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    assert!(
        output.stdout == setup_line(token),
        "standard output is not the setup text and one newline"
    );
}

#[test]
fn setup_text_prints_one_line_that_decodes_to_what_was_given() {
    let Some(world) = World::new() else {
        return;
    };
    let relay = ["setup-text", "--relay", SETUP_RELAY];
    let output = world.run(&[&relay[..], &["--relay-token", SETUP_TOKEN]].concat());
    assert_printed(&output, Some(SETUP_TOKEN));
    let decoded = RelaySetup::decode(&text(&output.stdout)).unwrap();
    assert_eq!(decoded.relay.as_str(), SETUP_RELAY);
    assert!(
        decoded.access_token == Some(AccessToken::parse(SETUP_TOKEN).unwrap()),
        "the text does not carry the token that was given"
    );
    assert_printed(&world.run(&relay), None);
}

#[test]
fn setup_text_takes_the_token_from_the_variable() {
    let Some(world) = World::new() else {
        return;
    };
    let mut command = world.command(&["setup-text"]);
    command
        .env("REACHSHELL_RELAY", SETUP_RELAY)
        .env("REACHSHELL_RELAY_TOKEN", SETUP_TOKEN);
    assert_printed(&finish(command, b"", PATIENCE), Some(SETUP_TOKEN));
}

/// Whoever redirects a text into a full disk must not take it for written.
#[test]
fn setup_text_that_cannot_be_printed_is_125() {
    let Some(world) = World::new() else {
        return;
    };
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut command = world.command(&["setup-text", "--relay", SETUP_RELAY]);
    command
        .env("REACHSHELL_RELAY_TOKEN", SETUP_TOKEN)
        .stdout(writer)
        .stderr(Stdio::piped());
    let child = spawn(&mut command);
    drop(command);
    let output = child.wait_with_output().unwrap();
    assert_own_failure(&output, "the setup text cannot be written");
    assert_tells_no_secret(&output);
}

#[test]
fn output_writes_a_new_file_without_a_mark() {
    let Some(world) = World::new() else {
        return;
    };
    let file = world.dir.path().join("reachshell-setup.txt");
    // A shell that takes no permission away, so that the mode of the file is
    // the program's doing and not that of whoever runs the test.
    #[cfg(unix)]
    let mut command = {
        let mut shell = Command::new("sh");
        shell.args(["-c", "umask 0; exec \"$@\"", "sh", BINARY]);
        shell
    };
    #[cfg(windows)]
    let mut command = world.command(&[]);
    command
        .args(["setup-text", "--relay", SETUP_RELAY, "--output"])
        .arg(&file)
        .env("REACHSHELL_RELAY_TOKEN", SETUP_TOKEN);
    let output = finish(command, b"", PATIENCE);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(output.stdout.is_empty(), "standard output is not empty");
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    assert!(
        std::fs::read(&file).unwrap() == setup_line(Some(SETUP_TOKEN)),
        "the file is not the setup text and one newline"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

/// `setup-text --output` to `file`, with a token.
fn setup_text_into(world: &World, file: &Path) -> Output {
    let mut command = world.command(&["setup-text", "--relay", SETUP_RELAY, "--output"]);
    command.arg(file).env("REACHSHELL_RELAY_TOKEN", SETUP_TOKEN);
    finish(command, b"", PATIENCE)
}

#[test]
fn output_refuses_a_file_that_is_there() {
    let Some(world) = World::new() else {
        return;
    };
    let file = world.dir.path().join("taken");
    std::fs::write(&file, b"as it was").unwrap();
    let output = setup_text_into(&world, &file);
    assert_own_failure(&output, "cannot be made");
    assert_eq!(std::fs::read(&file).unwrap(), b"as it was");

    let nowhere = world.dir.path().join("no-such-directory/file");
    assert_own_failure(&setup_text_into(&world, &nowhere), "cannot be made");
    assert!(!nowhere.parent().unwrap().exists());
}

/// Whoever can put a link where the file is to be made chooses neither where
/// the token goes nor what is overwritten.
#[cfg(unix)]
#[test]
fn output_does_not_follow_a_link() {
    let Some(world) = World::new() else {
        return;
    };
    let target = world.dir.path().join("target");
    let link = world.dir.path().join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert_own_failure(&setup_text_into(&world, &link), "cannot be made");
    assert!(!target.exists(), "the link was followed");
}

/// A file that holds half a text is not left behind, where it would also stand
/// in the way of the next try. The shell takes away the room for it.
#[cfg(unix)]
#[test]
fn output_that_cannot_be_written_leaves_no_file() {
    let Some(world) = World::new() else {
        return;
    };
    let file = world.dir.path().join("no-room");
    let mut shell = Command::new("sh");
    shell
        .args(["-c", "trap '' XFSZ; ulimit -f 0; exec \"$@\"", "sh", BINARY])
        .args(["setup-text", "--relay", SETUP_RELAY, "--output"])
        .arg(&file)
        .env("REACHSHELL_RELAY_TOKEN", SETUP_TOKEN);
    let output = finish(shell, b"", PATIENCE);
    assert_own_failure(&output, "cannot be written");
    assert_tells_no_secret(&output);
    assert!(!file.exists(), "a file was left behind");
}

#[test]
fn a_wrong_address_is_125_and_repeats_nothing_typed() {
    let Some(world) = World::new() else {
        return;
    };
    for address in [
        "ws://typed.example",
        "https://typed.example",
        "wss://typed@relay",
    ] {
        let args = ["setup-text", "--relay", address, "--relay-token"];
        let output = world.run(&[&args[..], &[SETUP_TOKEN]].concat());
        assert_own_failure(&output, "relay address");
        let said = text(&output.stderr);
        assert!(!said.contains("typed"), "the address is repeated");
        assert!(!said.contains(SETUP_TOKEN), "the token is repeated");
    }
    assert_own_failure(&world.run(&["setup-text"]), "REACHSHELL_RELAY");
    // What the parser of the command line refuses, before any check of ours.
    let twice = ["setup-text", "--relay", "typed", "--relay", "typed"];
    let output = world.run(&twice);
    assert_own_failure(&output, "--help");
    assert!(
        !text(&output.stderr).contains("typed"),
        "the address is repeated"
    );
}

#[test]
fn the_token_is_in_no_error() {
    let Some(world) = World::new() else {
        return;
    };
    // A space makes it no token, and both halves must stay unsaid.
    let wrong = "half-one half-two";
    let file = world.dir.path().join("taken");
    std::fs::write(&file, b"").unwrap();
    let file = file.to_str().unwrap();
    let relay = ["setup-text", "--relay", SETUP_RELAY];
    let refused = |more: &[&str], variable: Option<&str>, says: &str| {
        let mut command = world.command(&[&relay[..], more].concat());
        if let Some(token) = variable {
            command.env("REACHSHELL_RELAY_TOKEN", token);
        }
        let output = finish(command, b"", PATIENCE);
        assert_own_failure(&output, says);
        let said = text(&output.stderr);
        assert!(!said.contains("rss1."), "a setup text is in an error");
        for secret in ["half-one", "half-two", SETUP_TOKEN] {
            assert!(!said.contains(secret), "a token is in an error: {more:?}");
        }
    };
    refused(&["--relay-token", wrong], None, "REACHSHELL_RELAY_TOKEN");
    refused(&[], Some(wrong), "REACHSHELL_RELAY_TOKEN");
    refused(&["--output", file], Some(SETUP_TOKEN), "cannot be made");
    refused(&["--relay-token", "half-one", "half-two"], None, "--help");
    refused(&["--relay-tokn=half-one"], None, "--help");
}

/// Threat 29. What the call does shows a test on Windows, in `src/platform`. That
/// the program makes it, and before anything can load a library, shows only here.
#[test]
fn the_program_first_of_all_says_where_libraries_come_from() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs");
    let source = std::fs::read_to_string(source).unwrap();
    let first = source
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "fn main() -> ExitCode {")
        .skip(1)
        .find(|line| !line.is_empty() && !line.starts_with("//"));
    assert_eq!(first, Some("platform::search_system_libraries_only();"));
}

/// Threat 29. What the build script asks of the linker, read from the file.
#[cfg(windows)]
#[test]
fn the_program_file_says_that_its_libraries_are_the_systems() {
    let file = std::fs::read(BINARY).unwrap();
    let u16_at = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;

    let header = u32_at(0x3c);
    assert_eq!(&file[header..header + 4], b"PE\0\0");
    let optional = header + 24;
    assert_eq!(u16_at(optional), 0x20b, "a 64-bit program");

    // Entry 10 of the data directory is the load configuration, which has
    // `DependentLoadFlags` at 0x4e.
    let address = u32_at(optional + 112 + 10 * 8);
    let table = optional + usize::from(u16_at(header + 20));
    let configuration = (0..usize::from(u16_at(header + 6)))
        .map(|index| table + index * 40)
        .find_map(|section| {
            let within = address.checked_sub(u32_at(section + 12))?;
            (within < u32_at(section + 16)).then(|| u32_at(section + 20) + within)
        })
        .expect("a load configuration");
    // LOAD_LIBRARY_SEARCH_SYSTEM32
    assert_eq!(u16_at(configuration + 0x4e), 0x800, "system directory only");
}
