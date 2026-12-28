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
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{BINARY, Connected, PATIENCE, World, finish, first_line, spawn, text};
use reach_host::{EndReason, HostEvent};
use reach_proto::ids::{AccessToken, RelayUrl, SessionId};
use reach_proto::limits::MAX_IPC_CONNECTIONS;
use reach_proto::relay::Role;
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
fn host_without_no_gui_explains_and_exits_2() {
    let Some(world) = World::new() else {
        return;
    };
    let output = world.run(&["host", "--relay", "wss://relay.example"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr).trim_end(),
        "The windowed host arrives in a later version; use --no-gui."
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
    assert_eq!(code.len(), 7, "{}", connected.code);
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
        assert!(!said.contains("sekret-token-value"), "{said}");
        // Wrapped or not.
        said.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let top = help(&["--help"]);
    assert!(!top.contains("session-daemon"), "{top}");
    for (command, flag) in [("host", "--relay-token"), ("relay", "--token")] {
        let said = help(&[command, "--help"]);
        assert!(said.contains(flag), "{said}");
        assert!(said.contains("process list"), "{said}");
        assert!(said.contains("REACHSHELL_RELAY_TOKEN"), "{said}");
    }
    let relay = help(&["relay", "--help"]);
    assert!(relay.contains("--max-connections") && relay.contains("reverse proxy"));
    let connect = help(&["connect", "--help"]);
    assert!(connect.contains("process list") && connect.contains("history"));
    assert!(connect.contains("standard input"));
    let exec = help(&["exec", "--help"]);
    for says in ["124", "125", "quoting", "byte for byte"] {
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
    let since = Instant::now();
    let output = world.run_with(&["connect", "-"], invite.as_bytes());
    assert_own_failure(&output, "no host is waiting");
    assert!(since.elapsed() < PATIENCE);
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
    let mut command = verbose(&["session-daemon", "--name=quiet", "--label=test"]);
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
        // Its own events, `info` and above, and the warnings of the program.
        assert!(
            ["INFO ", "WARN ", "ERROR ", "reachshell: "]
                .iter()
                .any(|start| line.starts_with(start)),
            "the relay wrote: {line}"
        );
        assert!(!line.contains(TOKEN) && !line.contains("Bearer"), "{line}");
    }
}
