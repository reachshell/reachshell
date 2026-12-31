//! The front end at work, with a real host core, a real helper and in-memory
//! streams for the terminal.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

use std::io;
use std::time::Duration;

use bytes::Bytes;
use reach_audit::TransferResult;
use reach_client::{Chunk, DeviceKey, PendingSession, open};
use reach_host::{Connector, ConnectorError, Host, HostConfig, HostEvent, HostEvents, HostHandle};
use reach_proto::exec::Shell;
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_TRANSFER_PATH_LEN};
use reach_proto::setup::RelaySetup;
use reach_proto::transfer::Direction;
use reach_term::{CLOSE_TIMEOUT, Events, TERMINAL_STALL_TIMEOUT, VIEW_DEADLINE, run};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

const PATIENCE: Duration = Duration::from_secs(600);
const PROMPT: &str = "Type the six-digit code your helper tells you, or 'deny':";
const REPROMPT: &str = "That was not understood.";

struct Streams(mpsc::Receiver<DuplexStream>);

impl Connector for Streams {
    type Stream = DuplexStream;

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        self.0.recv().await.ok_or(ConnectorError::Closed)
    }
}

/// The host's events, handing on the invite.
struct Tapped {
    events: HostEvents,
    invite: Option<oneshot::Sender<Invite>>,
}

impl Events for Tapped {
    async fn next_event(&mut self) -> Option<HostEvent> {
        let event = self.events.recv().await?;
        if let HostEvent::InviteReady { invite, .. } = &event {
            let told = self.invite.take().unwrap();
            told.send(Invite::decode(invite).unwrap()).ok().unwrap();
        }
        Some(event)
    }
}

/// A host with its terminal front end running, and the person at it.
struct Rig {
    handle: HostHandle,
    keyboard: DuplexStream,
    screen: DuplexStream,
    shown: Vec<u8>,
    interrupt: Option<oneshot::Sender<()>>,
    front_end: JoinHandle<io::Result<()>>,
    connector: mpsc::Sender<DuplexStream>,
    invite: oneshot::Receiver<Invite>,
    dir: TempDir,
}

impl Rig {
    async fn new() -> Self {
        Self::with_screen(64 * 1024).await
    }

    /// `screen` is what the terminal takes before somebody reads it.
    async fn with_screen(screen: usize) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            audit_dir: dir.path().join("host"),
            command_files: Some(dir.path().join("command_files")),
        };
        let (connector, streams) = mpsc::channel(4);
        let (handle, events) = Host::start_with(config, Streams(streams)).await.unwrap();
        let (told, invite) = oneshot::channel();
        let events = Tapped {
            events,
            invite: Some(told),
        };
        let (keyboard, input) = tokio::io::duplex(64 * 1024);
        let (output, screen) = tokio::io::duplex(screen);
        let (interrupt, interrupted) = oneshot::channel::<()>();
        let front_end = tokio::spawn(run(
            handle.clone(),
            events,
            BufReader::new(input),
            output,
            async {
                if interrupted.await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
        ));
        Self {
            handle,
            keyboard,
            screen,
            shown: Vec::new(),
            interrupt: Some(interrupt),
            front_end,
            connector,
            invite,
            dir,
        }
    }

    /// A helper signs in; its session waits for the approval.
    async fn helper(&mut self) -> PendingSession {
        let invite = timeout(PATIENCE, &mut self.invite).await.unwrap().unwrap();
        let (near, far) = tokio::io::duplex(64 * 1024);
        self.connector.send(far).await.unwrap();
        let key = DeviceKey::load_or_create(&self.dir.path().join("device_key")).unwrap();
        timeout(PATIENCE, open(near, &invite, &key, "anna@laptop"))
            .await
            .unwrap()
            .unwrap()
    }

    fn text(&self) -> String {
        plain(&self.shown)
    }

    /// Reads the screen until it shows `wanted` that many times.
    async fn shows(&mut self, wanted: &str, times: usize) {
        while self.text().matches(wanted).count() < times {
            let mut buffer = [0; 4096];
            let read = timeout(PATIENCE, self.screen.read(&mut buffer))
                .await
                .unwrap_or_else(|_| panic!("no {wanted:?} in {:?}", quiet(&self.text())))
                .unwrap();
            assert!(read > 0, "no {wanted:?} in {:?}", quiet(&self.text()));
            self.shown.extend_from_slice(&buffer[..read]);
        }
    }

    async fn types(&mut self, line: &str) {
        self.keyboard
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }

    /// The front end has returned and the host is closed.
    async fn finished(mut self) -> (io::Result<()>, String) {
        let result = timeout(PATIENCE, &mut self.front_end)
            .await
            .expect("the front end returns")
            .unwrap();
        timeout(Duration::from_millis(1), self.handle.closed())
            .await
            .expect("the host is closed when the front end returns");
        let mut rest = Vec::new();
        timeout(PATIENCE, self.screen.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
        self.shown.extend(rest);
        let text = plain(&self.shown);
        (result, text)
    }
}

/// What the screen says, without the isolates around untrusted text.
fn plain(shown: &[u8]) -> String {
    String::from_utf8_lossy(shown).replace(['\u{2068}', '\u{2069}'], "")
}

/// What was on a screen, for the message of a failed test, which is a log too:
/// an invite, a setup text, a token of these tests and a code are each only
/// named. After an invite or a setup text that is not whole nothing is shown.
fn quiet(screen: &str) -> String {
    let mut quiet = String::new();
    for word in screen.split_inclusive(char::is_whitespace) {
        let end = word.trim_end().len();
        let (said, blank) = word.split_at(end);
        // `rss1.` holds no `rs1.`.
        let secret = ["rs1.", "rss1."].iter().find_map(|start| said.find(start));
        if let Some(at) = secret {
            quiet.push_str(&said[..at]);
            quiet.push_str("<an invite or setup text>");
            // Broken by the end of a line, most likely: what follows is of it too,
            // and how far nobody can tell.
            let text = &said[at..];
            if Invite::decode(text).is_err() && RelaySetup::decode(text).is_err() {
                quiet.push_str(" <and the rest, as it was not whole>");
                break;
            }
        } else if said
            .split(|c: char| !c.is_ascii_digit())
            .any(|digits| digits.len() == 6)
        {
            quiet.push_str("<a code>");
        } else {
            quiet.push_str(said);
        }
        quiet.push_str(blank);
    }
    quiet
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
            "It works once:\n {invite}\n\"{setup}\" 48392 483921 1234567 end"
        )),
        "It works once:\n <an invite or setup text>\n\"<an invite or setup text> 48392 \
         <a code> 1234567 end"
    );
    // Ordinary text stays as it is, sizes and short numbers too.
    let ordinary = "Connected to rs1 at 10.0.0.1:443,\n  12345 of 1234567 bytes\n";
    assert_eq!(quiet(ordinary), ordinary);
}

/// A narrow screen, or one that was not read to the end, shows a part of one.
#[test]
fn a_failed_test_shows_nothing_after_a_secret_that_is_not_whole() {
    for whole in pasted() {
        for at in ["rss1.".len(), whole.len() / 2, whole.len() - 1] {
            let (first, rest) = whole.split_at(at);
            for between in ["\n", "\n  ", " "] {
                assert_eq!(
                    quiet(&format!("Give this:\n{first}{between}{rest}\nend")),
                    "Give this:\n<an invite or setup text> <and the rest, as it was not whole>"
                );
            }
        }
    }
}

async fn refused(pending: PendingSession, rig: &Rig) {
    let approved = timeout(PATIENCE, pending.approved(&rig.dir.path().join("helper")))
        .await
        .unwrap();
    assert!(approved.is_err());
}

#[tokio::test(start_paused = true)]
async fn warning_precedes_invite() {
    let mut rig = Rig::new().await;
    rig.shows("15 minutes", 1).await;
    let shown = rig.text();
    let warning = shown
        .find("Only continue if you know the person helping you and asked for this help yourself.")
        .unwrap();
    let invite = shown
        .lines()
        .find(|line| Invite::decode(line).is_ok())
        .expect("a line that is the invite");
    assert!(warning < shown.find(invite).unwrap());
    rig.handle.disconnect().await;
    rig.finished().await.0.unwrap();
}

/// The executable hands over the events of the host as they are.
#[tokio::test(start_paused = true)]
async fn the_events_of_a_host_reach_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let config = HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        audit_dir: dir.path().join("host"),
        command_files: Some(dir.path().join("command_files")),
    };
    let (_connector, streams) = mpsc::channel(1);
    let (handle, events) = Host::start_with(config, Streams(streams)).await.unwrap();
    let (_keyboard, input) = tokio::io::duplex(64);
    let (output, mut screen) = tokio::io::duplex(64 * 1024);
    let front_end = tokio::spawn(run(
        handle.clone(),
        events,
        BufReader::new(input),
        output,
        std::future::pending(),
    ));
    let mut shown = Vec::new();
    while !plain(&shown).contains("15 minutes") {
        let got = timeout(PATIENCE, screen.read_buf(&mut shown))
            .await
            .unwrap()
            .unwrap();
        assert!(got > 0, "the screen ended without an invite");
    }
    handle.disconnect().await;
    timeout(PATIENCE, front_end)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn the_typed_code_approves_and_deny_or_a_wrong_code_refuses() {
    let mut rig = Rig::new().await;
    let pending = rig.helper().await;
    let code = pending.code().to_string();
    rig.shows(PROMPT, 1).await;
    rig.types(&format!(" {code} ")).await;
    let session = timeout(PATIENCE, pending.approved(&rig.dir.path().join("helper")))
        .await
        .unwrap()
        .unwrap();
    rig.shows("Session active.", 1).await;

    let (out, mut taken) = mpsc::channel::<Chunk>(64);
    let run = session.exec(None, "echo hello", Duration::from_secs(60), out);
    let drain = async { while taken.recv().await.is_some() {} };
    let (exit, ()) = tokio::join!(run, drain);
    exit.unwrap();
    rig.shows("(command 1 ended with exit code 0)", 1).await;
    assert!(
        rig.text().contains("\n> echo hello\n"),
        "{}",
        quiet(&rig.text())
    );
    assert!(
        rig.text().contains("\n    hello\n"),
        "{}",
        quiet(&rig.text())
    );

    // What is typed during the session decides and disconnects nothing.
    rig.types("deny").await;
    session.disconnect().await;
    let (result, shown) = rig.finished().await;
    result.unwrap();
    assert!(
        shown.contains("The helper ended the session."),
        "{}",
        quiet(&shown)
    );

    let mut rig = Rig::new().await;
    let pending = rig.helper().await;
    rig.shows(PROMPT, 1).await;
    rig.types("deny").await;
    refused(pending, &rig).await;
    let (result, shown) = rig.finished().await;
    result.unwrap();
    assert!(
        shown.contains("You refused the helper."),
        "{}",
        quiet(&shown)
    );

    let mut rig = Rig::new().await;
    let pending = rig.helper().await;
    let wrong = if pending.code().to_string() == "000000" {
        "000001"
    } else {
        "000000"
    };
    rig.shows(PROMPT, 1).await;
    rig.types(wrong).await;
    refused(pending, &rig).await;
    let (result, shown) = rig.finished().await;
    result.unwrap();
    assert!(
        shown.contains("The code did not match."),
        "{}",
        quiet(&shown)
    );
}

#[tokio::test]
async fn garbage_input_reprompts_without_deciding() {
    let mut rig = Rig::new().await;
    // Typed before anybody asked: answers nothing.
    rig.types("deny").await;
    let pending = rig.helper().await;
    let code = pending.code().to_string();
    rig.shows(PROMPT, 1).await;
    let long = "7".repeat(10_000);
    let garbage = ["", "yes", "12345", "1234567", "\x1b[2J", &long];
    for (count, line) in garbage.iter().enumerate() {
        rig.types(line).await;
        rig.shows(REPROMPT, count + 1).await;
    }
    rig.keyboard.write_all(b"\xff\xfe\n").await.unwrap();
    rig.shows(REPROMPT, garbage.len() + 1).await;
    assert!(!rig.text().contains("77777") && !rig.text().contains("12345"));
    // Nobody has typed the code yet, so it is nowhere on the screen.
    assert!(!rig.text().contains(&code), "the code is on the screen");
    // Still pending: the right code approves.
    rig.types(&code).await;
    let session = timeout(PATIENCE, pending.approved(&rig.dir.path().join("helper")))
        .await
        .unwrap()
        .unwrap();
    session.disconnect().await;
    rig.finished().await.0.unwrap();
}

#[tokio::test]
async fn interrupt_disconnects() {
    let mut rig = Rig::new().await;
    let pending = rig.helper().await;
    let code = pending.code().to_string();
    rig.shows(PROMPT, 1).await;
    rig.types(&code).await;
    let session = timeout(PATIENCE, pending.approved(&rig.dir.path().join("helper")))
        .await
        .unwrap()
        .unwrap();
    rig.shows("Session active.", 1).await;
    rig.interrupt.take().unwrap().send(()).unwrap();
    timeout(PATIENCE, session.closed()).await.unwrap();
    let (result, shown) = rig.finished().await;
    result.unwrap();
    assert!(
        shown.contains("This computer ended the session."),
        "{}",
        quiet(&shown)
    );
}

#[tokio::test(start_paused = true)]
async fn invariant_5_end_of_input_disconnects() {
    let mut rig = Rig::new().await;
    let pending = rig.helper().await;
    rig.shows(PROMPT, 1).await;
    // Half a line, then nothing more ever.
    rig.keyboard.write_all(b"483").await.unwrap();
    rig.keyboard.shutdown().await.unwrap();
    refused(pending, &rig).await;
    rig.finished().await.0.unwrap();
}

#[tokio::test(start_paused = true)]
async fn invariant_5_a_terminal_that_takes_nothing_ends_the_session() {
    let rig = Rig::with_screen(16).await;
    let began = Instant::now();
    timeout(PATIENCE, rig.handle.closed()).await.unwrap();
    assert!(began.elapsed() >= TERMINAL_STALL_TIMEOUT);
    assert!(began.elapsed() <= TERMINAL_STALL_TIMEOUT + CLOSE_TIMEOUT);
    let (result, _) = rig.finished().await;
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

#[tokio::test(start_paused = true)]
async fn a_terminal_that_is_gone_ends_the_session() {
    let mut rig = Rig::new().await;
    let (_nobody, gone) = tokio::io::duplex(1);
    drop(std::mem::replace(&mut rig.screen, gone));
    timeout(PATIENCE, rig.handle.closed()).await.unwrap();
    let result = timeout(PATIENCE, rig.front_end).await.unwrap().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}

/// A host core that only has its invite: the events come from the test.
struct Synthetic {
    handle: HostHandle,
    _events: HostEvents,
    _dir: TempDir,
}

impl Synthetic {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = HostConfig {
            relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
            access_token: None,
            audit_dir: dir.path().join("host"),
            command_files: Some(dir.path().join("command_files")),
        };
        let (connector, streams) = mpsc::channel(1);
        let (handle, events) = Host::start_with(config, Streams(streams)).await.unwrap();
        std::mem::forget(connector);
        Self {
            handle,
            _events: events,
            _dir: dir,
        }
    }
}

fn output(bytes: &'static [u8]) -> HostEvent {
    HostEvent::CommandOutput {
        seq: 1,
        stderr: false,
        bytes: Bytes::from_static(bytes),
    }
}

/// With the screen paused, the person can still stop everything at once.
#[tokio::test(start_paused = true)]
async fn a_blocked_screen_does_not_hold_back_the_interrupt() {
    let host = Synthetic::new().await;
    let (send, events) = mpsc::channel(4);
    let (_keyboard, input) = tokio::io::duplex(64);
    let (screen, _paused) = tokio::io::duplex(16);
    let (interrupt, interrupted) = oneshot::channel::<()>();
    // Far more than waits anywhere on the way to the screen. Finite, and the
    // events stay open afterwards: an endless one would stop the paused clock.
    let flood = tokio::spawn(async move {
        for _ in 0..1000 {
            send.send(output(b"flood\n")).await.unwrap();
        }
        send.closed().await;
    });
    let front_end = tokio::spawn(run(
        host.handle.clone(),
        events,
        BufReader::new(input),
        screen,
        async {
            let _ = interrupted.await;
        },
    ));
    let began = Instant::now();
    interrupt.send(()).unwrap();
    timeout(PATIENCE, host.handle.closed()).await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
    let result = timeout(PATIENCE, front_end).await.unwrap().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(began.elapsed() <= CLOSE_TIMEOUT);
    timeout(PATIENCE, flood).await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn closing_is_bounded_when_the_events_never_end() {
    let host = Synthetic::new().await;
    let (_send, events) = mpsc::channel::<HostEvent>(4);
    let (_keyboard, input) = tokio::io::duplex(64);
    let began = Instant::now();
    timeout(
        PATIENCE,
        run(
            host.handle.clone(),
            events,
            BufReader::new(input),
            tokio::io::sink(),
            std::future::ready(()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(began.elapsed(), CLOSE_TIMEOUT);
}

/// A terminal a little behind is waited for, and loses nothing.
#[tokio::test(start_paused = true)]
async fn a_screen_a_little_behind_loses_nothing() {
    let host = Synthetic::new().await;
    let (send, events) = mpsc::channel(4);
    let (_keyboard, input) = tokio::io::duplex(64);
    let (screen, mut read) = tokio::io::duplex(64);
    let front_end = tokio::spawn(run(
        host.handle.clone(),
        events,
        BufReader::new(input),
        screen,
        std::future::pending(),
    ));
    tokio::spawn(async move {
        for _ in 0..50 {
            send.send(output(b"line\n")).await.unwrap();
        }
    });
    let mut shown = Vec::new();
    let mut buffer = [0; 32];
    loop {
        tokio::time::sleep(TERMINAL_STALL_TIMEOUT / 100).await;
        let got = read.read(&mut buffer).await.unwrap();
        if got == 0 {
            break;
        }
        shown.extend_from_slice(&buffer[..got]);
    }
    timeout(PATIENCE, front_end)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        String::from_utf8(shown).unwrap().matches("line").count(),
        50
    );
}

/// Disconnecting in the middle of a command: the notice starts a line of its
/// own, and what the command still says counts against the same cap.
#[tokio::test(start_paused = true)]
async fn disconnecting_keeps_what_is_known_of_a_command() {
    let host = Synthetic::new().await;
    let (send, events) = mpsc::channel(4);
    let (_keyboard, input) = tokio::io::duplex(64);
    let (screen, mut read) = tokio::io::duplex(512 * 1024);
    let (interrupt, interrupted) = oneshot::channel::<()>();
    let front_end = tokio::spawn(run(
        host.handle.clone(),
        events,
        BufReader::new(input),
        screen,
        async {
            let _ = interrupted.await;
        },
    ));
    let big = |byte: u8| HostEvent::CommandOutput {
        seq: 1,
        stderr: false,
        bytes: Bytes::from(vec![byte; 60 * 1024]),
    };
    send.send(big(b'q')).await.unwrap();
    send.send(output(b"half a line")).await.unwrap();
    let mut shown = Vec::new();
    while !String::from_utf8_lossy(&shown).ends_with("half a line") {
        assert!(read.read_buf(&mut shown).await.unwrap() > 0);
    }
    interrupt.send(()).unwrap();
    while !String::from_utf8_lossy(&shown).contains("Disconnecting.") {
        assert!(read.read_buf(&mut shown).await.unwrap() > 0);
    }
    send.send(big(b'z')).await.unwrap();
    drop(send);
    read.read_to_end(&mut shown).await.unwrap();
    timeout(PATIENCE, front_end)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let shown = plain(&shown);
    assert!(
        shown.contains("half a line\nDisconnecting.\n"),
        "cap or line lost"
    );
    assert!(shown.matches('z').count() < 5 * 1024);
}

fn started(seq: u64, text: &str) -> HostEvent {
    HostEvent::CommandStarted {
        seq,
        shell: Shell::Sh,
        text: text.to_owned(),
    }
}

/// Reads at most `piece` bytes every `pause` until `wanted` is on the screen.
async fn slowly_until(
    screen: &mut DuplexStream,
    shown: &mut Vec<u8>,
    piece: usize,
    pause: Duration,
    wanted: &str,
) {
    let mut buffer = vec![0; piece];
    // Only what is new is searched, or a long screen takes for ever.
    let mut searched = 0;
    loop {
        if plain(&shown[searched..]).contains(wanted) {
            break;
        }
        searched = shown.len().saturating_sub(2 * wanted.len());
        tokio::time::sleep(pause).await;
        let got = timeout(PATIENCE, screen.read(&mut buffer))
            .await
            .unwrap()
            .unwrap();
        assert!(got > 0, "the screen ended without {wanted:?}");
        shown.extend_from_slice(&buffer[..got]);
    }
}

/// A flood must not put the screen so far behind that what the helper does next
/// is done unseen.
#[tokio::test(start_paused = true)]
async fn invariant_5_a_flood_does_not_delay_the_next_command() {
    let host = Synthetic::new().await;
    let (send, events) = mpsc::channel(1024);
    let (_keyboard, input) = tokio::io::duplex(64);
    let (screen, mut read) = tokio::io::duplex(4096);
    let front_end = tokio::spawn(run(
        host.handle.clone(),
        events,
        BufReader::new(input),
        screen,
        std::future::pending(),
    ));
    let began = Instant::now();
    let flood = tokio::spawn(async move {
        for seq in 1..=100 {
            send.send(started(seq, "yes ''")).await.unwrap();
            for _ in 0..2 {
                let output = HostEvent::CommandOutput {
                    seq,
                    stderr: false,
                    bytes: Bytes::from(vec![b'\n'; 32 * 1024]),
                };
                send.send(output).await.unwrap();
            }
            let finished = HostEvent::CommandFinished {
                seq,
                exit: reach_audit::Exit::Code(0),
                output_skipped: 0,
            };
            send.send(finished).await.unwrap();
        }
        send.send(started(101, "the-next-command")).await.unwrap();
        send
    });
    let mut shown = Vec::new();
    slowly_until(
        &mut read,
        &mut shown,
        4096,
        Duration::from_millis(100),
        "the-next-command",
    )
    .await;
    assert!(began.elapsed() <= VIEW_DEADLINE, "{:?}", began.elapsed());
    let text = plain(&shown);
    assert!(text.contains("bytes of output were not shown because the screen was too slow"));
    // Every command and its end is there.
    for seq in 1..=100 {
        assert!(text.contains(&format!("Command {seq} (sh):")));
        assert!(text.contains(&format!("(command {seq} ended with exit code 0)")));
    }
    // The session goes on.
    assert!(timeout(Duration::ZERO, host.handle.closed()).await.is_err());
    drop(flood.await.unwrap());
    read.read_to_end(&mut shown).await.unwrap();
    timeout(PATIENCE, front_end)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// When the reason is how much there is, the last line says that and does not
/// blame the screen for being slow.
#[tokio::test(start_paused = true)]
async fn invariant_5_more_than_the_screen_keeps_waiting_is_named_as_volume() {
    let dir = tempfile::tempdir().unwrap();
    let config = HostConfig {
        relay: RelayUrl::parse("ws://127.0.0.1:1").unwrap(),
        access_token: None,
        audit_dir: dir.path().join("host"),
        command_files: Some(dir.path().join("command_files")),
    };
    let (_connector, streams) = mpsc::channel(1);
    let (handle, _events) = Host::start_with(config, Streams(streams)).await.unwrap();
    let (events, shown_events) = mpsc::channel(1);
    let (_keyboard, input) = tokio::io::duplex(64);
    let (output, mut screen) = tokio::io::duplex(16);
    let front_end = tokio::spawn(run(
        handle,
        shown_events,
        BufReader::new(input),
        output,
        std::future::pending(),
    ));
    // Nobody reads the screen meanwhile. Sending fails once the front end has
    // had enough.
    let text = "x".repeat(MAX_COMMAND_LEN);
    for seq in 1..=3 * MAX_CONCURRENT_COMMANDS as u64 {
        let event = HostEvent::CommandStarted {
            seq,
            shell: Shell::Sh,
            text: text.clone(),
        };
        if events.send(event).await.is_err() {
            break;
        }
    }
    drop(events);
    let mut shown = Vec::new();
    timeout(PATIENCE, screen.read_to_end(&mut shown))
        .await
        .unwrap()
        .unwrap();
    let result = timeout(PATIENCE, front_end).await.unwrap().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    let shown = plain(&shown);
    let last = shown.lines().last().unwrap_or_default();
    assert_eq!(
        last,
        "The session was ended: more arrived than this program keeps waiting for the screen."
    );
}

/// A screen that cannot show a command in time means no live view.
///
/// The test moves the paused clock itself: a running child process stops it on
/// some systems and not on others, and a blocking task stops it on all.
#[tokio::test(start_paused = true)]
async fn invariant_5_a_command_the_screen_cannot_show_in_time_ends_the_session() {
    let mut rig = Rig::with_screen(1024).await;
    let pending = rig.helper().await;
    let code = pending.code().to_string();
    rig.shows(PROMPT, 1).await;
    rig.types(&code).await;
    let session = timeout(PATIENCE, pending.approved(&rig.dir.path().join("helper")))
        .await
        .unwrap()
        .unwrap();
    rig.shows("Session active.", 1).await;
    let (release, held) = std::sync::mpsc::channel::<()>();
    let clock_held = tokio::task::spawn_blocking(move || held.recv());

    let sleeper = if cfg!(windows) {
        "[Console]::Out.WriteLine('up'); Start-Sleep 60"
    } else {
        "echo up; exec sleep 60"
    };
    let text = format!("#{}\n{sleeper}", "x".repeat(64 * 1024));
    let (out, mut taken) = mpsc::channel::<Chunk>(64);
    let command = session.exec(None, &text, Duration::from_secs(3600), out);
    let person = async {
        let up = taken.recv().await;
        assert!(up.is_some(), "the command runs");
        // Progress all the time, but far too little of it for this command.
        let began = Instant::now();
        let mut buffer = [0; 1024];
        let wanted = "could not show what happens fast enough";
        while !plain(&rig.shown).contains(wanted) {
            tokio::time::advance(Duration::from_secs(1)).await;
            let got = rig.screen.read(&mut buffer).await.unwrap();
            assert!(got > 0, "the screen ended without {wanted:?}");
            rig.shown.extend_from_slice(&buffer[..got]);
        }
        let waited = began.elapsed();
        drop(release);
        while taken.recv().await.is_some() {}
        waited
    };
    let (exit, waited) = tokio::join!(command, person);
    assert!(clock_held.await.unwrap().is_err());
    // Not before the deadline; the rest is what the last line took to read.
    assert!(
        waited >= VIEW_DEADLINE - Duration::from_secs(1),
        "{waited:?}"
    );
    assert!(waited <= VIEW_DEADLINE + CLOSE_TIMEOUT, "{waited:?}");
    // Killed, or the connection was gone before its end could be told.
    assert!(!matches!(exit, Ok(reach_audit::Exit::Code(_))), "{exit:?}");
    let log = std::fs::read_dir(rig.dir.path().join("host"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .unwrap();
    // The log is in the folder that goes with the rig.
    let kept = rig.handle.clone();
    timeout(PATIENCE, kept.closed()).await.unwrap();
    let log = std::fs::read_to_string(log).unwrap();
    let end = log.lines().rev().take(2).collect::<Vec<_>>();
    assert!(log.contains("\"killed\""), "{end:?}");
    let (result, _) = rig.finished().await;
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

/// Takes a kilobyte a second, which is progress all the time, and gets these
/// events, more than it can show within the deadline.
async fn too_many_for_a_slow_screen(events: Vec<HostEvent>) {
    let host = Synthetic::new().await;
    let (send, shown_events) = mpsc::channel(events.len());
    let (_keyboard, input) = tokio::io::duplex(64);
    let (screen, mut read) = tokio::io::duplex(1024);
    let began = Instant::now();
    let front_end = tokio::spawn(run(
        host.handle.clone(),
        shown_events,
        BufReader::new(input),
        screen,
        std::future::pending(),
    ));
    for event in events {
        send.send(event).await.unwrap();
    }
    let mut shown = Vec::new();
    slowly_until(
        &mut read,
        &mut shown,
        1024,
        Duration::from_secs(1),
        "could not show what happens fast enough",
    )
    .await;
    // Not before the deadline; the rest is what the last line took to read.
    let waited = began.elapsed();
    assert!(waited >= VIEW_DEADLINE, "{waited:?}");
    assert!(waited <= VIEW_DEADLINE + CLOSE_TIMEOUT, "{waited:?}");
    timeout(PATIENCE, host.handle.closed()).await.unwrap();
    drop(send);
    let result = timeout(PATIENCE, front_end).await.unwrap().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

/// The start of a transfer, its end and a request for information are never left
/// out, so a screen that cannot show them in time is no live view.
#[tokio::test(start_paused = true)]
async fn a_transfer_that_cannot_be_shown_within_ten_seconds_ends_the_session() {
    let started = |seq| HostEvent::TransferStarted {
        seq,
        direction: Direction::FromHost,
        path: format!("/{}", "x".repeat(MAX_TRANSFER_PATH_LEN - 1)),
        size: None,
        force: false,
    };
    let finished = |seq| HostEvent::TransferFinished {
        seq,
        result: TransferResult::Done,
        size: 1,
        sha256: "a".repeat(64),
    };
    too_many_for_a_slow_screen((1..=8).map(started).collect()).await;
    too_many_for_a_slow_screen((1..=400).map(finished).collect()).await;
    too_many_for_a_slow_screen((1..=1000).map(|seq| HostEvent::InfoSent { seq }).collect()).await;
}
