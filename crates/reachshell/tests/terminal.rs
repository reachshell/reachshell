//! Terminal mode of the built executable on a real pseudo-terminal, and the
//! signals that reach a host and a session process.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use std::fs::{File, OpenOptions};
use std::io::ErrorKind::NotFound;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::{Connected, PATIENCE, World, quiet, spawn, text};
use reach_proto::ids::{AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use reach_relay::{Relay, RelayLimits, TokenAdmission};
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A program on a terminal, and the person's end of it.
struct Terminal {
    program: Child,
    keyboard: Option<File>,
    output: mpsc::Receiver<Vec<u8>>,
    shown: Vec<u8>,
}

impl Terminal {
    fn start(world: &World, args: &[&str], columns: u16) -> Self {
        Self::start_with(world, args, columns, &[])
    }

    fn start_with(world: &World, args: &[&str], columns: u16, env: &[(&str, &str)]) -> Self {
        Self::start_lagging(world, args, columns, env, Duration::ZERO)
    }

    /// `lag` holds each piece of output back, as a busy machine may.
    fn start_lagging(
        world: &World,
        args: &[&str],
        columns: u16,
        env: &[(&str, &str)],
        lag: Duration,
    ) -> Self {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let path = ptsname(&master, Vec::new()).unwrap();
        let noctty = i32::try_from(rustix::fs::OFlags::NOCTTY.bits()).unwrap();
        let terminal = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(noctty)
            .open(path.to_str().unwrap())
            .unwrap();
        let size = Winsize {
            ws_row: 40,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        tcsetwinsize(&terminal, size).unwrap();

        let mut command = world.command(args);
        command.envs(env.iter().copied());
        command
            .stdin(Stdio::from(terminal.try_clone().unwrap()))
            .stdout(Stdio::from(terminal.try_clone().unwrap()))
            .stderr(Stdio::from(terminal));
        let program = spawn(&mut command);
        // Holds the terminal end until it is gone.
        drop(command);

        let master = File::from(master);
        let mut reading = master.try_clone().unwrap();
        let (read, output) = mpsc::channel();
        thread::spawn(move || {
            let mut piece = [0; 1024];
            while let Ok(length @ 1..) = reading.read(&mut piece) {
                thread::sleep(lag);
                if read.send(piece[..length].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            program,
            keyboard: Some(master),
            output,
            shown: Vec::new(),
        }
    }

    /// The screen, for the message of a failed test.
    fn quiet(&self) -> String {
        quiet(&text(&self.shown))
    }

    fn until(&mut self, wanted: &str) {
        let by = Instant::now() + PATIENCE;
        while !text(&self.shown).contains(wanted) {
            let left = by.saturating_duration_since(Instant::now());
            let Ok(piece) = self.output.recv_timeout(left) else {
                panic!("no {wanted:?} on the screen: {}", self.quiet());
            };
            self.shown.extend(piece);
        }
    }

    fn invite(&mut self) -> String {
        self.until("It works once");
        text(&self.shown)
            .split_whitespace()
            .find(|word| Invite::decode(word).is_ok())
            .unwrap()
            .to_owned()
    }

    fn signal(&self, signal: Signal) {
        let pid = Pid::from_child(&self.program);
        kill_process(pid, signal).unwrap();
    }

    /// Waits for the program to end and takes all it wrote, up to the end of
    /// the terminal's output.
    fn end(&mut self) -> ExitStatus {
        let by = Instant::now() + PATIENCE;
        let status = loop {
            // Taking the output lets a program that writes go on.
            while let Ok(piece) = self.output.try_recv() {
                self.shown.extend(piece);
            }
            if let Some(status) = self.program.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < by, "the program did not end");
            thread::sleep(Duration::from_millis(20));
        };
        loop {
            let left = by.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(piece) => self.shown.extend(piece),
                // The reader has seen the end and is gone.
                Err(mpsc::RecvTimeoutError::Disconnected) => return status,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("something still holds the terminal: {}", self.quiet())
                }
            }
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

fn host(world: &World, columns: u16) -> Terminal {
    host_with(world, columns, &[])
}

fn host_with(world: &World, columns: u16, env: &[(&str, &str)]) -> Terminal {
    let logs = world.host_logs();
    let args = ["host", "--no-gui", "--relay", &world.relay, "--audit-dir"];
    let args: Vec<&str> = args.into_iter().chain(logs.to_str()).collect();
    Terminal::start_with(world, &args, columns, env)
}

/// An invite and a setup text, whole.
fn pasted() -> [String; 2] {
    let relay = RelayUrl::parse("ws://127.0.0.1:1").unwrap();
    let invite = Invite {
        relay: relay.clone(),
        access_token: None,
        session_id: SessionId::from_bytes([1; 16]),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([3; 32]),
    };
    let setup = RelaySetup {
        relay,
        access_token: None,
    };
    [invite.encode().to_string(), setup.encode().to_string()]
}

#[test]
fn a_failed_test_shows_no_secret_of_the_screen() {
    let [invite, setup] = pasted();
    assert_eq!(
        quiet(&format!(
            "It works once:\r\n {invite}\r\n\"{setup}\" 48392 483921\r\nTOKEN=a-wrong-token 1234567 end"
        )),
        "It works once:\r\n <an invite or setup text>\r\n\"<an invite or setup text> 48392 \
         <a code>\r\n<a token> 1234567 end"
    );
    // Ordinary text stays as it is, sizes and short numbers too.
    let ordinary = "Connected to rs1 at 10.0.0.1:443,\r\n  12345 of 1234567 bytes\r\n";
    assert_eq!(quiet(ordinary), ordinary);
}

/// A narrow screen, or one that was not read to the end, shows a part of one.
#[test]
fn a_failed_test_shows_nothing_after_a_secret_that_is_not_whole() {
    for whole in pasted() {
        for at in ["rss1.".len(), whole.len() / 2, whole.len() - 1] {
            let (first, rest) = whole.split_at(at);
            for between in ["\r\n", "\r\n  ", " "] {
                assert_eq!(
                    quiet(&format!("Give this:\r\n{first}{between}{rest}\r\nend")),
                    "Give this:\r\n<an invite or setup text> <and the rest, as it was not whole>"
                );
            }
        }
    }
}

#[test]
fn host_in_a_narrow_terminal_refuses() {
    let Some(world) = World::new() else {
        return;
    };
    let mut terminal = host(&world, 79);
    assert_eq!(terminal.end().code(), Some(2));
    terminal.until("80 columns");
    assert!(!text(&terminal.shown).contains("invite"));
    assert!(!world.host_logs().exists(), "no host was started");
}

#[test]
fn host_without_a_usable_relay_refuses() {
    let Some(world) = World::new() else {
        return;
    };
    let mut terminal = Terminal::start(&world, &["host", "--no-gui"], 80);
    assert_eq!(terminal.end().code(), Some(2));
    terminal.until("REACHSHELL_RELAY");
    let args = ["host", "--no-gui", "--relay", "ws://relay.example"];
    let mut terminal = Terminal::start(&world, &args, 80);
    assert_eq!(terminal.end().code(), Some(2));
    terminal.until("only allowed for this computer");
}

/// Where another user can write, or aim a link, they decide what the log of a
/// session is. The host names the directory and the reason, and shows no invite,
/// whether the place was named on its command line, by the variable, or is the
/// usual one.
#[test]
fn host_refuses_an_audit_directory_that_is_not_the_users_alone() {
    let Some(world) = World::new() else {
        return;
    };
    let unused = world.dir.path().join("unused");
    let refused = |directory: &Path, args: &[&str], variable: &str, state: &Path, says: &str| {
        let mut all = vec!["host", "--no-gui", "--relay", &world.relay];
        all.extend(args);
        let env = [
            ("REACHSHELL_AUDIT_DIR", variable),
            ("XDG_STATE_HOME", state.to_str().unwrap()),
        ];
        let mut terminal = Terminal::start_with(&world, &all, 200, &env);
        assert!(!terminal.end().success(), "{}", terminal.quiet());
        let screen = text(&terminal.shown);
        let wanted = format!("{}: {says}", directory.display());
        assert!(
            screen.contains(&wanted),
            "no {wanted:?}: {}",
            terminal.quiet()
        );
        assert!(!screen.contains("invite"), "{}", terminal.quiet());
    };
    for (n, (unfit, says)) in common::UNFIT.into_iter().enumerate() {
        let named = world.dir.path().join(format!("named-{n}"));
        unfit.put(&named);
        let path = named.to_str().unwrap();
        let elsewhere = unused.to_str().unwrap();
        refused(&named, &["--audit-dir", path], elsewhere, &unused, says);
        refused(&named, &[], path, &unused, says);
        // An empty variable counts as none.
        let state = world.dir.path().join(format!("state-{n}"));
        let usual = state.join("reachshell/audit");
        unfit.put(&usual);
        refused(&usual, &[], "", &state, says);
    }
    let owner = "it belongs to user 0";
    refused(Path::new("/"), &["--audit-dir", "/"], "", &unused, owner);
    refused(Path::new("/"), &[], "/", &unused, owner);
    assert!(!unused.exists());
}

/// What an earlier command planted can make the clean-up at the start take
/// long. The host still ends when it is told to.
#[test]
fn a_signal_ends_a_host_that_is_still_clearing_away() {
    const PLANTED: usize = 60_000;
    let Some(world) = World::new() else {
        return;
    };
    let parent = world.dir.path().join("reachshell/command_files");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&parent)
        .unwrap();
    for n in 0..PLANTED {
        std::fs::File::create(parent.join(format!("run-{n:016}.lock"))).unwrap();
    }
    // Only what was planted: the host adds entries of its own, which would
    // change a count of all of them before anything is cleared away.
    let left = || {
        std::fs::read_dir(&parent)
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with("run-00000000000")
            })
            .count()
    };

    let mut terminal = host(&world, 80);
    let by = Instant::now() + PATIENCE;
    while left() == PLANTED {
        assert!(Instant::now() < by, "nothing was cleared away");
        thread::sleep(Duration::from_millis(5));
    }
    terminal.signal(Signal::INT);
    assert_eq!(terminal.end().code(), Some(2), "{}", terminal.quiet());
    assert!(left() > 0, "the signal waited for the clean-up to finish");
    assert!(!text(&terminal.shown).contains("Connecting"));
}

/// A host at a relay that nothing listens for.
#[test]
fn host_without_a_reachable_relay_says_so_and_shows_no_invite() {
    let Some(world) = World::new() else {
        return;
    };
    // A port that was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let url = format!("ws://127.0.0.1:{port}");
    let began = Instant::now();
    let mut terminal = Terminal::start(&world, &["host", "--no-gui", "--relay", &url], 80);
    terminal.until(&format!("Connecting to the relay 127.0.0.1:{port}"));
    terminal.until("could not connect");
    assert!(began.elapsed() < Duration::from_secs(20));
    terminal.signal(Signal::INT);
    assert_eq!(terminal.end().code(), Some(2), "{}", terminal.quiet());
    let screen = text(&terminal.shown);
    assert!(!screen.contains("It works once"), "{}", terminal.quiet());
    assert!(!screen.contains("rs1."), "{}", terminal.quiet());
    assert_eq!(
        screen.matches("could not connect").count(),
        1,
        "{}",
        terminal.quiet()
    );
}

#[test]
fn host_that_the_relay_refuses_shows_no_invite_and_fails() {
    let Some(world) = World::new() else {
        return;
    };
    let url = world.runtime.block_on(async {
        let token = AccessToken::parse("the-right-token").unwrap();
        let relay = Relay::bind(
            "127.0.0.1:0".parse().unwrap(),
            Arc::new(TokenAdmission(token)),
            RelayLimits::default(),
        )
        .await
        .unwrap();
        let url = format!("ws://{}", relay.local_addr());
        tokio::spawn(relay.run(std::future::pending()));
        url
    });
    let args = ["host", "--no-gui", "--relay", &url];
    let env = [("REACHSHELL_RELAY_TOKEN", "a-wrong-token")];
    let mut terminal = Terminal::start_with(&world, &args, 80, &env);
    terminal.until("the access token is missing or wrong");
    assert_eq!(terminal.end().code(), Some(2), "{}", terminal.quiet());
    let screen = text(&terminal.shown);
    assert!(!screen.contains("a-wrong-token"), "the token is shown");
    assert!(!screen.contains("rs1."), "an invite is shown");
    assert!(!screen.contains("It works once"), "{}", terminal.quiet());
}

/// Assertions that something is not on the screen need all of the screen.
#[test]
fn what_ends_has_all_it_wrote() {
    let Some(world) = World::new() else {
        return;
    };
    let whole = world.run(&["--help"]).stdout;
    let lag = Duration::from_millis(200);
    let mut terminal = Terminal::start_lagging(&world, &["--help"], 200, &[], lag);
    assert_eq!(terminal.end().code(), Some(0));
    let last = text(&whole);
    let last = last.trim_end().lines().last().unwrap();
    assert!(text(&terminal.shown).contains(last), "{}", terminal.quiet());
}

/// A terminal is where a text is read off and copied, so the person is told
/// there who may have it.
#[test]
fn setup_text_on_a_terminal_says_who_may_have_it() {
    const SAYS: &str = "whoever gets this text can use the relay";
    let Some(world) = World::new() else {
        return;
    };
    let args = ["setup-text", "--relay", "wss://relay.example"];
    let env = [("REACHSHELL_RELAY_TOKEN", "not-a-real-token")];
    let mut terminal = Terminal::start_with(&world, &args, 80, &env);
    assert_eq!(terminal.end().code(), Some(0));
    assert!(text(&terminal.shown).contains(SAYS), "no warning");
    let mut terminal = Terminal::start(&world, &args, 80);
    assert_eq!(terminal.end().code(), Some(0));
    assert!(
        !text(&terminal.shown).contains(SAYS),
        "a warning without a token"
    );
}

/// A process that is running, as long as it is not yet reaped.
fn alive(pid: Pid) -> bool {
    test_kill_process(pid).is_ok()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let by = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < by, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// Connects a helper to the host of `terminal` and approves it there.
fn approved_session(world: &World, terminal: &mut Terminal) {
    let invite = terminal.invite();
    let output = world.run_with(&["connect", "-"], invite.as_bytes());
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let connected = Connected::read(&text(&output.stdout));
    world.remember(&connected.name);
    terminal.until("Type the six-digit code");
    let keyboard = terminal.keyboard.as_mut().unwrap();
    writeln!(keyboard, "{}", connected.code).unwrap();
    terminal.until("Session active.");
    let waited = world.run(&["wait"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited.stderr));
}

/// A host on a terminal with a session and a command that is still running;
/// `end` must end the host, the command and the audit log.
fn a_running_command_dies_with_the_host(end: impl FnOnce(&mut Terminal)) {
    let Some(world) = World::new() else {
        return;
    };
    let mut terminal = host(&world, 80);
    approved_session(&world, &mut terminal);
    let marker = world.dir.path().join("pid");
    // The command's own child, which only ending its kill group reaches.
    let script = format!("sleep 600 & echo $! > '{}'; wait", marker.display());
    let mut command = world.command(&["exec", "--timeout", "900", "--", &script]);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let running = spawn(&mut command);
    let mut pid = None;
    wait_until("the command did not start", || {
        let said = std::fs::read_to_string(&marker).unwrap_or_default();
        pid = said.strip_suffix('\n').and_then(|line| line.parse().ok());
        pid.is_some()
    });
    let pid = Pid::from_raw(pid.unwrap()).unwrap();
    assert!(alive(pid));

    end(&mut terminal);
    let status = terminal.end();
    assert_eq!(status.code(), Some(0), "it ended by itself: {status:?}");
    wait_until("the command outlived its host", || !alive(pid));
    let output = running.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(125), "{}", text(&output.stderr));
    let log = std::fs::read_dir(world.host_logs())
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let verified = reach_audit::verify(&log).unwrap();
    assert!(verified.closed, "the host closed its log before it exited");
    assert_no_command_files(&world);
}

/// The directory of the command files and its lock go with the host.
fn assert_no_command_files(world: &World) {
    let parent = world.dir.path().join("reachshell/command_files");
    let left = std::fs::read_dir(parent).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn an_ordinary_end_leaves_no_directory_of_command_files() {
    let Some(world) = World::new() else {
        return;
    };
    let mut terminal = host(&world, 80);
    let _ = terminal.invite();
    terminal.signal(Signal::INT);
    assert_eq!(terminal.end().code(), Some(0), "{}", terminal.quiet());
    assert_no_command_files(&world);
}

#[test]
fn invariant_6_sigint_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| terminal.signal(Signal::INT));
}

#[test]
fn invariant_6_sigterm_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| terminal.signal(Signal::TERM));
}

#[test]
fn invariant_6_sighup_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| terminal.signal(Signal::HUP));
}

#[test]
fn invariant_6_sigquit_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| terminal.signal(Signal::QUIT));
}

#[test]
fn invariant_6_end_of_input_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| {
        // Ctrl-D on the person's terminal.
        terminal.keyboard.as_mut().unwrap().write_all(&[4]).unwrap();
    });
}

/// Somebody who presses Ctrl-C again, or a system that asks twice, does not cut
/// the end short: a host that just went would leave its commands running.
#[test]
fn invariant_6_more_signals_do_not_keep_the_host_from_ending_its_commands() {
    a_running_command_dies_with_the_host(|terminal| {
        for signal in [Signal::INT, Signal::INT, Signal::TERM, Signal::HUP] {
            terminal.signal(signal);
            thread::sleep(Duration::from_millis(1));
        }
    });
}

/// A suspended host would have its commands run on with no live view.
#[test]
fn invariant_6_the_stop_signal_ends_the_host_and_its_commands() {
    a_running_command_dies_with_the_host(|terminal| terminal.signal(Signal::TSTP));
}

/// The host person's screen is the live view and nothing else: no diagnostic
/// line of this program or of a library, whatever the environment asks for.
/// Both outputs of the program are the terminal.
#[test]
fn invariant_7_the_host_writes_no_diagnostic_log() {
    let Some(world) = World::new() else {
        return;
    };
    let mut terminal = host_with(&world, 80, &[("RUST_LOG", "trace")]);
    approved_session(&world, &mut terminal);
    let ran = world.run(&["exec", "--", "echo", "done"]);
    assert_eq!(ran.status.code(), Some(0), "{}", text(&ran.stderr));
    terminal.signal(Signal::INT);
    assert_eq!(terminal.end().code(), Some(0));
    let screen = text(&terminal.shown);
    for sign in [
        "TRACE",
        "DEBUG",
        "tungstenite",
        "russh",
        "reach_",
        // What the host core tells its diagnostic log.
        "helper authenticated",
        "Request: ",
    ] {
        assert!(
            !screen.contains(sign),
            "{sign:?} is on the screen: {}",
            terminal.quiet()
        );
    }
}

fn daemon(name: &str) -> Pid {
    let mut system = System::new().unwrap();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    let name = format!("--name={name}");
    let found = system
        .processes()
        .iter()
        // Linux lists threads too.
        .filter(|(_, process)| process.thread_kind().is_none())
        .find(|(_, process)| process.cmd().iter().any(|arg| *arg == *name))
        .map(|(pid, _)| pid.as_u32())
        .unwrap();
    Pid::from_raw(i32::try_from(found).unwrap()).unwrap()
}

#[test]
fn a_session_process_outlives_a_hangup_and_ends_in_order_on_sigterm() {
    let Some(world) = World::new() else {
        return;
    };
    let mut host = world.host();
    let name = world.session(&mut host);
    let pid = daemon(&name);
    kill_process(pid, Signal::HUP).unwrap();
    let output = world.run(&["exec", "--", "true"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));

    kill_process(pid, Signal::TERM).unwrap();
    host.until(|event| matches!(event, reach_host::HostEvent::SessionEnded { .. }).then_some(()));
    wait_until("the helper's log was not closed", || {
        let log = std::fs::read_dir(world.helper_logs())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        reach_audit::verify(&log).is_ok_and(|log| log.closed)
    });
    wait_until("the name was not given up", || {
        world.run(&["exec", "--", "true"]).status.code() == Some(125)
    });
}

/// The person set the token in the environment, as the help recommends.
#[test]
fn the_relay_token_of_the_host_reaches_no_command() {
    let Some(world) = World::new() else {
        return;
    };
    let env = [
        ("REACHSHELL_RELAY_TOKEN", "sekret-relay-token"),
        ("REACHSHELL_TEST_MARKER", "the-rest-is-inherited"),
    ];
    let mut terminal = host_with(&world, 80, &env);
    approved_session(&world, &mut terminal);
    let output = world.run(&["exec", "--", "env"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let said = text(&output.stdout);
    assert!(!said.contains("sekret-relay-token"), "the token is there");
    assert!(!said.contains("REACHSHELL_RELAY_TOKEN"), "{}", quiet(&said));
    assert!(said.contains("the-rest-is-inherited"), "{}", quiet(&said));
}

/// A session process with a session, and its socket file.
fn session_process(world: &World) -> (common::Hosted, Pid, PathBuf) {
    let mut host = world.host();
    let name = world.session(&mut host);
    let pid = daemon(&name);
    let socket = world.dir.path().join("run").join(&name);
    assert!(socket.exists());
    (host, pid, socket)
}

fn assert_ends(host: &mut common::Hosted, pid: Pid) {
    let reason = host.until(|event| match event {
        reach_host::HostEvent::SessionEnded { reason } => Some(*reason),
        _ => None,
    });
    assert_eq!(reason, reach_host::EndReason::HelperDisconnected);
    wait_until("the session process is still there", || !alive(pid));
}

#[test]
fn a_session_process_without_its_socket_ends_on_sigterm() {
    let Some(world) = World::new() else {
        return;
    };
    let (mut host, pid, socket) = session_process(&world);
    std::fs::remove_file(socket).unwrap();
    kill_process(pid, Signal::TERM).unwrap();
    assert_ends(&mut host, pid);
}

/// Nobody can reach it any more, so it must not stay.
#[test]
fn a_session_process_whose_socket_is_gone_ends_by_itself() {
    let Some(world) = World::new() else {
        return;
    };
    let (mut host, pid, socket) = session_process(&world);
    std::fs::remove_file(socket).unwrap();
    assert_ends(&mut host, pid);
}

#[test]
fn a_session_process_whose_socket_was_replaced_ends_and_leaves_the_other_file() {
    let Some(world) = World::new() else {
        return;
    };
    let (mut host, pid, socket) = session_process(&world);
    std::fs::remove_file(&socket).unwrap();
    std::fs::write(&socket, "not ours").unwrap();
    assert_ends(&mut host, pid);
    assert_eq!(std::fs::read_to_string(socket).unwrap(), "not ours");
}

/// The variable that asks for the test that needs real root, and removes the
/// directories of the system when it is done. CI sets it.
const ASKED_FOR_ROOT: &str = "REQUIRE_ROOT_TESTS";

/// Whether that test is to run.
fn root_test_runs(asked: bool, root: bool) -> bool {
    // Where the step that is meant to run it did not get root.
    assert!(
        root || !asked,
        "{ASKED_FOR_ROOT} is set, and this is not root"
    );
    asked
}

/// Anything at all under that name, a link to nothing as well; and what cannot
/// be looked at is not taken to be absent.
fn is_there(path: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == NotFound)
}

/// Removes each of `places`, and says what of it could not be.
fn remove_places(places: &[&Path]) -> Vec<String> {
    places
        .iter()
        .filter_map(|place| match std::fs::remove_dir_all(place) {
            Err(error) if error.kind() != NotFound => Some(format!("{}: {error}", place.display())),
            _ => None,
        })
        .collect()
}

#[test]
fn the_root_test_runs_only_where_it_is_asked_for() {
    assert!(!root_test_runs(false, false));
    assert!(!root_test_runs(false, true));
    assert!(root_test_runs(true, true));
}

#[test]
fn a_link_to_nothing_counts_as_there() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("gone"), &link).unwrap();
    assert!(is_there(&link));
    assert!(is_there(dir.path()));
    assert!(!is_there(&dir.path().join("never")));
}

#[test]
fn what_cannot_be_removed_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let made = dir.path().join("made");
    std::fs::create_dir(&made).unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "").unwrap();
    let never = dir.path().join("never");
    let failed = remove_places(&[&made, &never, &file.join("below-a-file")]);
    assert!(!is_there(&made));
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(failed[0].contains("below-a-file"), "{failed:?}");
}

/// What only real root can show: that the executable takes the places of the
/// system, whatever the caller left in the environment. Everything else about
/// those places is tested with a user of no privilege standing in.
#[cfg(target_os = "linux")]
mod root {
    use super::*;
    use common::finish;

    /// Stands for the person who called `sudo`.
    const PERSON: u32 = 65534;

    const SYSTEM: [&str; 2] = ["/var/lib/reachshell", "/run/reachshell"];

    /// The directories of the system for the test, removed after it.
    struct SystemPlaces;

    impl SystemPlaces {
        fn claim() -> Self {
            for place in SYSTEM {
                assert!(
                    !is_there(Path::new(place)),
                    "{place} is there: this test would remove it"
                );
            }
            Self
        }
    }

    impl Drop for SystemPlaces {
        fn drop(&mut self) {
            let failed = remove_places(&SYSTEM.map(Path::new));
            if failed.is_empty() {
                return;
            }
            let said = format!("left behind: {}", failed.join("; "));
            // A second panic would hide what the test found.
            assert!(thread::panicking(), "{said}");
            let _ = writeln!(std::io::stderr(), "{said}");
        }
    }

    fn entries(directory: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    #[test]
    fn as_root_the_host_and_helper_take_no_place_from_the_caller() {
        let asked = std::env::var_os(ASKED_FOR_ROOT).is_some();
        if !root_test_runs(asked, rustix::process::geteuid().is_root()) {
            let _ = writeln!(
                std::io::stderr(),
                "skipped: it removes /var/lib/reachshell and /run/reachshell. To run it where \
                 neither is there, as root: {ASKED_FOR_ROOT}=1 cargo test -p reachshell --test \
                 terminal as_root_"
            );
            return;
        }
        let _places = SystemPlaces::claim();
        let world = World::open();
        // Not under /tmp, which anyone can write in.
        let home = tempfile::tempdir_in("/var/lib").unwrap();
        std::os::unix::fs::chown(home.path(), Some(PERSON), Some(PERSON)).unwrap();
        // What `sudo -E` keeps, all of it pointing into that home.
        let kept: Vec<(&str, String)> = [
            ("HOME", ""),
            ("XDG_RUNTIME_DIR", "runtime"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CONFIG_HOME", "config"),
            ("REACHSHELL_RUNTIME_DIR", "run"),
            ("REACHSHELL_DEVICE_KEY", "key/device_key"),
            ("REACHSHELL_AUDIT_DIR", "audit"),
        ]
        .into_iter()
        .map(|(name, below)| (name, home.path().join(below).display().to_string()))
        .collect();
        let env: Vec<(&str, &str)> = kept
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let helper = |args: &[&str], input: &[u8]| {
            let mut command = world.command(args);
            command.envs(env.iter().copied());
            let output = finish(command, input, PATIENCE);
            assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
            output
        };

        let args = ["host", "--no-gui", "--relay", &world.relay];
        let mut terminal = Terminal::start_with(&world, &args, 200, &env);
        let invite = terminal.invite();
        let screen = text(&terminal.shown);
        for said in [
            "does not read REACHSHELL_RUNTIME_DIR, REACHSHELL_DEVICE_KEY, REACHSHELL_AUDIT_DIR",
            "The audit log of this host is kept in /var/lib/reachshell/audit.",
        ] {
            assert!(screen.contains(said), "{}", terminal.quiet());
        }
        let output = helper(&["connect", "-"], invite.as_bytes());
        assert!(text(&output.stderr).contains("does not read REACHSHELL_"));
        let connected = Connected::read(&text(&output.stdout));
        world.remember(&connected.name);
        terminal.until("Type the six-digit code");
        // The host person is to know what they approve.
        let screen = text(&terminal.shown);
        assert!(
            screen.contains("This program has administrator rights"),
            "{}",
            terminal.quiet()
        );
        let keyboard = terminal.keyboard.as_mut().unwrap();
        writeln!(keyboard, "{}", connected.code).unwrap();
        terminal.until("Session active.");
        helper(&["wait"], b"");
        helper(&["exec", "--", "true"], b"");

        let [state, run] = SYSTEM.map(Path::new);
        assert!(state.join("keys/device_key").is_file());
        // The host's log and the helper's.
        assert_eq!(entries(&state.join("audit")).len(), 2);
        let lock = format!("{}.lock", connected.name);
        assert!(run.join("sessions").join(lock).is_file());
        assert!(!entries(&run.join("command_files")).is_empty());

        helper(&["disconnect"], b"");
        assert_eq!(terminal.end().code(), Some(0));
        assert_eq!(entries(home.path()), Vec::<PathBuf>::new());

        // A place named on the command line has to be root's all the way.
        for (named, refused) in [
            (home.path().join("logs"), "belongs to user 65534"),
            (world.dir.path().join("logs"), "/tmp: others have access"),
        ] {
            let mut terminal = Terminal::start_with(
                &world,
                &[
                    "host",
                    "--no-gui",
                    "--relay",
                    &world.relay,
                    "--audit-dir",
                    named.to_str().unwrap(),
                ],
                200,
                &env,
            );
            assert_eq!(terminal.end().code(), Some(2));
            let screen = text(&terminal.shown);
            assert!(screen.contains(refused), "{}", terminal.quiet());
            assert!(!named.exists());
        }
        // For the step that asks: a test that skipped itself counts as passed.
        let _ = writeln!(std::io::stderr(), "as root: checked");
    }
}
