//! The app without its window, over the real host core: its driver and model, a
//! relay, and the real helper. Real processes and real time.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use data_encoding::HEXLOWER;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use reach_app::{
    Action, FRAME_ROWS, Frame, InviteState, Language, LogShown, Margin, Presence, RelayEntry,
    RowText, Screen, SessionName, Text, VIEW_DEADLINE, WorkScreen,
};
use reach_audit::{AuditWriter, Record, Side};
use reach_client::Exit;
use reach_client::ipc::frame::Request;
use reach_e2e::{
    AppWindow, Family, Found, HelperComputer, LABEL, Rig, Secret, SshMessage, everything_in, exec,
    logs, native, only_log, process, read_all, spellings, start_relay, start_relay_at,
    start_relay_to_kill, start_relay_with, within, words,
};
use reach_host::EndReason;
use reach_proto::code::VerificationCode;
use reach_proto::invite::Invite;
use reach_proto::relay::Role;
use reach_relay::Admission;
use reach_text::{shown_line, shown_name};
use tokio::time::sleep;

const LIMIT: Duration = Duration::from_secs(30);

/// How much later than [`VIEW_DEADLINE`] a hung window's session may be over and
/// its processes gone: two ticks, and one second for the machine.
const LATE: Duration = Duration::from_secs(3);

fn hello() -> &'static str {
    native("echo hello", "[Console]::Out.Write(\"hello`n\")")
}

/// The foreign rows, with the margin that says what they are of.
fn foreign(frame: &Frame) -> Vec<(Margin, String)> {
    let rows = frame.rows.iter();
    rows.filter_map(|row| match &row.text {
        RowText::Foreign(text) => Some((row.of, text.as_str().to_owned())),
        RowText::Program(_) => None,
    })
    .collect()
}

fn says(frame: &Frame, sentence: Text) -> bool {
    let mut rows = frame.rows.iter();
    rows.any(|row| matches!(&row.text, RowText::Program((text, _)) if *text == sentence))
}

/// Everything in a copy that a window could show, except what is typed. The time
/// that is left is taken out: its fractions of a second are digits.
fn everything_on(mut frame: Frame) -> String {
    if let Screen::Approval(approval) = &mut frame.screen {
        approval.left = Duration::ZERO;
    }
    format!("{frame:?}\n{}", words(&frame).join("\n"))
}

#[tokio::test]
async fn a_whole_session_is_in_the_model() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = window.session(&invite).await;
    let both = native(
        "printf out; printf err >&2; exit 3",
        "[Console]::Out.Write('out'); [Console]::Error.Write('err'); exit 3",
    );
    assert_eq!(exec(&session, both, LIMIT).await.ended, Ok(Exit::Code(3)));
    let place = |name: &str| window.dir.path().join(name);
    let (local, there, back) = (place("local"), place("there"), place("back"));
    std::fs::write(&local, "content").unwrap();
    let on_host = there.to_str().unwrap();
    within("the push", session.push(&local, on_host, false))
        .await
        .unwrap();
    within("the pull", session.pull(on_host, &back, false))
        .await
        .unwrap();
    within("the question", session.info()).await.unwrap();

    let frame = window
        .until("the last row", |frame| says(frame, Text::InfoAsked))
        .await;
    let Screen::Live(live) = &frame.screen else {
        panic!("{:?}", frame.screen);
    };
    assert_eq!((live.commands, live.files), (1, 2));
    assert_eq!(live.label.as_str(), LABEL);
    assert_eq!(frame.title, Text::TitleSession);
    assert_eq!(frame.rows.len(), frame.total_rows);
    let rows = foreign(&frame);
    for (margin, text) in [
        (Margin::Text, both),
        (Margin::Output, "out"),
        (Margin::Error, "err"),
        (Margin::Text, on_host),
    ] {
        let row = (margin, text.to_owned());
        assert!(rows.contains(&row), "{row:?} is not in {rows:?}");
    }
    for sentence in [Text::CommandHead, Text::CommandEnded, Text::FileSent] {
        assert!(says(&frame, sentence), "{sentence:?}");
    }

    within("disconnect", session.disconnect()).await;
    let summary = window.over().await.summary.expect("there was a session");
    assert_eq!((summary.commands, summary.stopped), (1, 0));
    assert_eq!((summary.sent, summary.received), (1, 1));
    assert_eq!(summary.broken_off, 0);
    only_log(&window.host_logs());
    let log = std::fs::read_dir(window.host_logs()).unwrap().next();
    let log = log.unwrap().unwrap().path();
    assert_eq!(summary.audit_log, Some(shown_name(log.to_str().unwrap())));
}

#[tokio::test]
async fn the_helper_ends_it() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = window.session(&invite).await;
    within("disconnect", session.disconnect()).await;
    let end = window.over().await;
    assert_eq!(end.sentence, Text::EndHelperEnded);
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
}

#[tokio::test]
async fn the_app_ends_it() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = window.session(&invite).await;
    window.driver.act(Action::Disconnect);
    let end = window.over().await;
    assert_eq!(end.sentence, Text::EndYouDisconnected);
    assert_eq!(end.access, Some(Text::NobodyHasAccess));
    within("the helper to notice", session.closed()).await;
}

#[tokio::test]
async fn a_wrong_code_says_so() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let pending = window.helper(&invite).await;
    let wrong = if pending.code().to_string() == "000000" {
        "000001"
    } else {
        "000000"
    };
    window.types(wrong);
    window.driver.act(Action::Allow);
    let end = window.over().await;
    assert_eq!(end.sentence, Text::SpentWrongCode);
    assert!(end.summary.is_none());
    let approved = within("the refusal", pending.approved(&window.helper_logs())).await;
    assert!(approved.is_err());
}

#[tokio::test]
async fn deny_says_so() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let pending = window.helper(&invite).await;
    // Without it nobody would learn of the request.
    assert_eq!(window.raised().await, 1);
    window.driver.act(Action::Deny);
    let end = window.over().await;
    assert_eq!(end.sentence, Text::SpentYouRefused);
    assert_eq!(end.access, Some(Text::NobodyHadAccess));
    let approved = within("the refusal", pending.approved(&window.helper_logs())).await;
    assert!(approved.is_err());
}

#[tokio::test]
async fn a_relay_that_refuses_the_token_says_so() {
    let relay = start_relay(Some("the-right-token")).await;
    let window = AppWindow::new(&relay, Some("another-token"));
    window.driver.act(Action::GetHelp);
    let end = window.over().await;
    assert_eq!(end.sentence, Text::RelayRefusedAccess);
    assert!(end.offers_settings);
}

/// Before the invite, and after it: the same invite is good once the relay is
/// back.
#[tokio::test]
async fn a_relay_that_is_away_and_comes_back() {
    let (url, relay) = start_relay_to_kill(None).await;
    let address = url.strip_prefix("ws://").unwrap();
    relay.abort();
    within("the relay to be gone", async {
        while !relay.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let window = AppWindow::new(&url, None);
    window.driver.act(Action::GetHelp);
    window
        .until("that there is no relay", |frame| {
            matches!(&frame.screen, Screen::Invite(screen)
                if matches!(screen.state, InviteState::Unreachable(_)))
        })
        .await;

    let (_, relay) = start_relay_at(address, None).await;
    let invite = window.invite().await;
    let trouble = |frame: &Frame| match &frame.screen {
        Screen::Invite(screen) => match screen.state {
            InviteState::Ready { relay_trouble, .. } => relay_trouble,
            _ => None,
        },
        _ => None,
    };
    relay.abort();
    window
        .until("that the relay is gone", |frame| trouble(frame).is_some())
        .await;
    let _relay = start_relay_at(address, None).await;
    window
        .until("that the relay is back", |frame| trouble(frame).is_none())
        .await;
    let session = window.session(&invite).await;
    let said = exec(&session, hello(), LIMIT).await;
    assert_eq!(said.ended, Ok(Exit::Code(0)));
}

/// The hosts the app starts for real, and not those of this rig. They keep the
/// files of commands in a place of the user, which only the environment moves, so
/// the test runs itself again as a program of its own. Those of an elevated app on
/// Windows nothing moves (invariant 11), and no test makes files in a real profile.
#[tokio::test]
async fn the_hosts_of_the_app_itself_hold_a_session() {
    const PLACE: &str = "REACH_E2E_PLACE_OF_ITS_OWN";
    if cfg!(windows) && reach_host::is_elevated() {
        eprintln!("SKIPPED: this process is elevated");
        return;
    }
    if std::env::var_os(PLACE).is_none() {
        // On Windows it has to be inside the profile.
        let place = match std::env::var_os("USERPROFILE") {
            Some(profile) if cfg!(windows) => tempfile::tempdir_in(profile),
            _ => tempfile::tempdir(),
        }
        .unwrap();
        let mut again = tokio::process::Command::new(std::env::current_exe().unwrap());
        again
            .args(["--exact", "the_hosts_of_the_app_itself_hold_a_session"])
            .env(PLACE, "")
            .env("XDG_RUNTIME_DIR", place.path())
            .env("LOCALAPPDATA", place.path())
            .kill_on_drop(true);
        let output = within("the program", again.output()).await.unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        let made = place.path().join("reachshell");
        assert!(made.is_dir(), "not in its place");
        return;
    }
    let relay = start_relay(None).await;
    let window = AppWindow::with_its_own_hosts(&relay);
    window.driver.act(Action::GetHelp);
    let invite = window.invite().await;
    let session = window.session(&invite).await;
    let said = exec(&session, hello(), LIMIT).await;
    assert_eq!(said.stdout, b"hello\n");
    window.driver.act(Action::Disconnect);
    window.over().await;
    only_log(&window.host_logs());
}

const CODE: &str = "483921";

/// What a person can do on the approval screen, and what is not offered there.
/// "New invite" is left out, since it would be about another host. Closing the
/// window can come at any place: whatever the person does after it, or instead of
/// the end it brings, must not approve either.
fn action() -> impl Strategy<Value = Action> {
    let digit = || (0..10_u8).prop_map(Action::Digit);
    prop_oneof![
        8 => digit(),
        1 => Just(Action::EraseDigit),
        1 => "[0-9]{6}".prop_map(Action::PasteCode),
        // Nearly right, and right.
        1 => Just(Action::PasteCode("483922".into())),
        2 => Just(Action::PasteCode(CODE.into())),
        1 => Just(Action::PasteCode(format!("{CODE}0"))),
        1 => Just(Action::ClickInWindow),
        4 => Just(Action::Allow),
        1 => Just(Action::Deny),
        1 => Just(Action::Disconnect),
        1 => Just(Action::CloseWindow),
        1 => Just(Action::Close),
        1 => Just(Action::ShowLogFolder),
        1 => Just(Action::GetHelp),
        1 => Just(Action::CopyInvite),
        1 => Just(Action::CopyPath),
        1 => Just(Action::FollowEnd),
        1 => Just(Action::Scrolled { at_end: true, top: None }),
        1 => Just(Action::Window(Presence::Away)),
        1 => Just(Action::Window(Presence::Asked)),
        1 => Just(Action::SetLanguage(Language::De)),
    ]
}

fn is_open(said: &SshMessage) -> bool {
    matches!(said, SshMessage::Opened { .. })
}

/// The helper has asked for a channel, which the host opens only once a session is
/// active.
async fn never_approves(relay: &str, actions: Vec<Action>) -> Result<(), TestCaseError> {
    let (window, invite) = AppWindow::invited(relay, None).await;
    let code: VerificationCode = CODE.parse().unwrap();
    let mut raw = window.raw_helper(&invite, code).await;
    raw.open_session(0).await.unwrap();
    window.driver.act(Action::ClickInWindow);
    for action in actions {
        let typed_it = matches!(&window.driver.frame(0..0).screen, Screen::Approval(approval)
            if approval.digits.iter().map(u8::to_string).collect::<String>() == CODE);
        // The one thing that approves.
        if typed_it && matches!(action, Action::Allow) {
            continue;
        }
        window.driver.act(action);
        tokio::task::yield_now().await;
    }
    // Whatever was asked of the host by now is answered before it is told to end.
    // It may have ended the connection already.
    if raw.ping().await.is_ok() {
        loop {
            match within("an answer", raw.message()).await {
                SshMessage::Pong | SshMessage::Gone => break,
                said => prop_assert!(!is_open(&said), "the channel opened"),
            }
        }
    }
    // Once refuses, twice disconnects, and the last ends a session that must not be.
    window.driver.act(Action::Deny);
    window.driver.act(Action::Deny);
    window.driver.act(Action::Disconnect);
    if let Some(end) = window.over_or_exited().await {
        prop_assert!(end.summary.is_none(), "a session became active");
    }
    loop {
        match within("the end of the connection", raw.message()).await {
            SshMessage::Gone => break,
            said => prop_assert!(!is_open(&said), "the channel opened"),
        }
    }
    let logged = std::fs::read_dir(window.host_logs()).unwrap().count();
    prop_assert_eq!(logged, 0, "a session was recorded");
    Ok(())
}

#[test]
fn invariant_1_the_app_cannot_approve_without_the_typed_code() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let relay = runtime.block_on(start_relay(None));
    // Each case is a whole sign-in over the relay.
    let config = Config {
        cases: 16,
        max_shrink_iters: 64,
        failure_persistence: None,
        ..Config::default()
    };
    TestRunner::new(config)
        .run(&proptest::collection::vec(action(), 0..40), |actions| {
            runtime.block_on(never_approves(&relay, actions))
        })
        .unwrap();
    // What none of them did opens the channel, so the search was for the right thing.
    runtime.block_on(async {
        let (window, invite) = AppWindow::invited(&relay, None).await;
        let mut raw = window.raw_helper(&invite, CODE.parse().unwrap()).await;
        window.types(CODE);
        window.driver.act(Action::Allow);
        window
            .until("the live view", |frame| {
                matches!(frame.screen, Screen::Live(_))
            })
            .await;
        raw.open_session(0).await.unwrap();
        loop {
            match within("the channel", raw.message()).await {
                said if is_open(&said) => break,
                SshMessage::Gone => panic!("the connection ended"),
                _ => {}
            }
        }
        window.driver.act(Action::Disconnect);
        window.over().await;
    });
}

/// The model is not told the code, so the person has to be.
#[tokio::test]
async fn invariant_1_the_code_is_not_on_the_screen_before_it_is_typed() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let pending = window.helper(&invite).await;
    let code = pending.code().to_string();
    let digits = |frame: &Frame| match &frame.screen {
        Screen::Approval(approval) => {
            let typed = approval.digits.iter().map(u8::to_string);
            typed.collect::<String>()
        }
        _ => panic!("no approval"),
    };
    let before = window.driver.frame(0..usize::MAX);
    assert!(digits(&before).is_empty(), "digits nobody typed");
    assert!(!everything_on(before).contains(&code), "the code is shown");
    window.types(&code);
    let after = window.driver.frame(0..usize::MAX);
    assert!(digits(&after) == code, "other digits than were typed");
    assert!(!everything_on(after).contains(&code), "also elsewhere");
}

/// What the app shows is what its log has. Any key, and the drawn screen, are in the
/// test of the same name in `reach-gui`.
#[tokio::test]
async fn invariant_12_no_shown_fingerprint_has_a_digit() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let pending = window.helper(&invite).await;
    let Screen::Approval(approval) = window.driver.frame(0..usize::MAX).screen else {
        panic!("no approval");
    };
    let shown = approval.device.clone();
    assert!(!shown.contains(char::is_numeric), "{shown}");
    window.types(&pending.code().to_string());
    window.driver.act(Action::Allow);
    let session = within("approval", pending.approved(&window.helper_logs())).await;
    within("disconnect", session.unwrap().disconnect()).await;
    window.over().await;
    let log = only_log(&window.host_logs());
    let Record::SessionOpened { device_key, .. } = &log.records[0].1 else {
        panic!("a log starts with the opening");
    };
    assert_eq!(*device_key, shown);
}

#[tokio::test]
async fn invariant_5_a_window_that_draws_nothing_ends_the_session() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = Arc::new(window.session(&invite).await);
    let family = Family::start(&session, Duration::from_secs(300)).await;
    window.stops_drawing();
    let began = Instant::now();
    let end = window.over().await;
    let over = began.elapsed();
    process::assert_gone(&family.pids).await;
    let gone = began.elapsed();
    assert!(gone <= VIEW_DEADLINE + LATE, "over {over:?}, gone {gone:?}");
    assert_eq!(end.sentence, Text::EndWindowCouldNotShow);
}

#[tokio::test]
async fn invariant_5_a_window_the_system_does_not_ask_to_draw_keeps_its_session() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = window.session(&invite).await;
    window.stops_drawing();
    window.driver.act(Action::Window(Presence::Away));
    // There is no event for a time in which nothing happens.
    tokio::time::sleep(VIEW_DEADLINE + LATE).await;
    let said = exec(&session, hello(), LIMIT).await;
    assert_eq!(said.ended, Ok(Exit::Code(0)));
    assert_eq!(said.stdout, b"hello\n");
}

#[tokio::test]
async fn invariant_6_closing_the_window_ends_every_process() {
    let relay = start_relay(None).await;
    let (window, invite) = AppWindow::invited(&relay, None).await;
    let session = Arc::new(window.session(&invite).await);
    let family = Family::start(&session, Duration::from_secs(300)).await;
    window.driver.act(Action::CloseWindow);
    process::assert_gone(&family.pids).await;
    window.exited().await;
    assert!(!window.driver.has_host());
    let log = only_log(&window.host_logs());
    let Some((_, Record::SessionClosed { reason })) = log.records.last() else {
        panic!("the log is not closed: {:?}", log.records.last());
    };
    assert_eq!(reason, "host disconnected");
}

#[tokio::test]
async fn invariant_7_the_access_token_is_on_no_screen_and_in_no_log() {
    const TOKEN: &str = "app-invariant-seven-access-token";
    logs::capture();
    let relay = start_relay(Some(TOKEN)).await;
    let (window, invite) = AppWindow::invited(&relay, Some(TOKEN)).await;
    let session = window.session(&invite).await;
    let said = exec(&session, hello(), LIMIT).await;
    assert_eq!(said.ended, Ok(Exit::Code(0)));
    within("disconnect", session.disconnect()).await;
    window.over().await;

    let token = Secret {
        name: "the access token",
        spellings: spellings(TOKEN.as_bytes()),
    };
    // No message shows the text that was searched, which is a log then too.
    let seen = window.seen();
    for (name, wanted) in [
        ("the start", "Start("),
        ("the invite", "Ready {"),
        ("the request", "ApprovalScreen {"),
        ("the live view", "LiveScreen {"),
        ("the end", "EndedScreen {"),
    ] {
        let passed = seen.iter().any(|text| text.contains(wanted));
        assert!(passed, "{name} was not drawn");
    }
    for text in &seen {
        assert!(!token.found_in(text), "{} is on a screen", token.name);
    }
    let lines = logs::lines();
    assert!(
        lines
            .iter()
            .any(|line| line.is_ours() && line.text.contains("session ended")),
        "nothing was captured"
    );
    for line in &lines {
        // As in `invariant_7_no_secret_in_any_log`: the request itself, at trace
        // level, which no role writes anywhere (threat 25).
        let the_request = line.target == "tungstenite::handshake::client"
            && line.level == "TRACE"
            && line.text.starts_with("TRACE Request: ");
        assert!(
            the_request || !token.found_in(&line.text),
            "{} is in a line of {}",
            token.name,
            line.target
        );
    }
    let mut audit = read_all(&window.host_logs());
    audit.append(&mut read_all(&window.helper_logs()));
    assert_eq!(audit.len(), 2);
    for log in &audit {
        assert!(log.contains("hello"), "no command");
        assert!(!token.found_in(log), "{} is in an audit log", token.name);
    }
}

/// Writes a log that fits in all that the app knows of this session, and is not the one
/// its process writes.
fn plants(dir: &Path, name: &str, invite: &Invite, code: VerificationCode) {
    reach_audit::prepare_directory(dir).unwrap();
    let mut log = AuditWriter::create(&dir.join(format!("{name}-helper.jsonl"))).unwrap();
    let opened = Record::SessionOpened {
        side: Side::Helper,
        session_id: invite.session_id.to_string(),
        host_key: invite.host_key.to_string(),
        device_key: "made up".to_owned(),
        helper_label: LABEL.to_owned(),
        verification_code: code.to_string(),
        relay: invite.relay.as_str().to_owned(),
        elevated: None,
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    for record in [opened, planted()] {
        log.append(now_ms(), &record).unwrap();
    }
}

fn now_ms() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    since.as_millis().try_into().unwrap()
}

const PLANTED: &str = "echo planted";

fn planted() -> Record {
    Record::CommandStarted {
        seq: 9,
        shell: "sh".to_owned(),
        text: PLANTED.to_owned(),
        text_sha256: String::new(),
    }
}

/// Changes a log while its session process has it open. Windows lets nobody do that.
fn changes(log: &Path, change: impl FnOnce(&mut Vec<u8>)) -> bool {
    let mut lines = std::fs::read(log).unwrap();
    let opened = OpenOptions::new().write(true).open(log);
    if cfg!(windows) {
        assert!(opened.is_err(), "the log is open to others");
        return false;
    }
    change(&mut lines);
    opened.unwrap().write_all(&lines).unwrap();
    true
}

/// Adds a row behind the last one of a log, which verifies with all before it.
fn adds_a_row(log: &Path) -> bool {
    let prev = HEXLOWER.encode(&reach_audit::verify(log).unwrap().last_hash);
    let added = changes(log, |lines| {
        let (time, record) = (now_ms(), serde_json::to_string(&planted()).unwrap());
        writeln!(
            lines,
            r#"{{"prev":"{prev}","time":{time},"record":{record}}}"#
        )
        .unwrap();
    });
    reach_audit::verify(log).expect("what was added verifies");
    added
}

/// Writes a log anew from its second line on, with another command in the place of `text`:
/// it verifies, begins as it did and has as many records and bytes.
fn forges(log: &Path, text: &str, other: &str) -> bool {
    assert_eq!(text.len(), other.len());
    let dir = tempfile::tempdir().unwrap();
    let forged = dir.path().join("forged");
    let mut chain = AuditWriter::create(&forged).unwrap();
    let was = reach_audit::verify(log).unwrap();
    for (time, mut record) in was.records {
        if let Record::CommandStarted { text: command, .. } = &mut record {
            *command = command.replace(text, other);
        }
        chain.append(time, &record).unwrap();
    }
    let altered = changes(log, |lines| {
        let forged = std::fs::read(forged).unwrap();
        assert_eq!(lines.len(), forged.len());
        assert_ne!(*lines, forged);
        *lines = forged;
    });
    let is = reach_audit::verify(log).expect("what was forged verifies");
    assert_eq!(is.last_hash != was.last_hash, altered);
    altered
}

/// What the work view shows of commands.
fn commands(frame: &Frame) -> Vec<String> {
    let rows = foreign(frame).into_iter();
    let texts = rows.map(|(_, text)| text);
    texts.filter(|text| text.contains("echo ")).collect()
}

/// The person opens this session from the list, and waits for its rows or the lack of them.
async fn views(window: &AppWindow, name: SessionName) -> Frame {
    window.driver.act(Action::LeaveSettings);
    window.shows(name).await;
    let frame = window.until("the work view", |frame| {
        matches!(&frame.screen, Screen::Work(work)
            if work.name == name && work.log != LogShown::Looking)
    });
    frame.await
}

/// The agent of the helper runs a command that goes well, and gets what it wrote.
async fn runs(computer: &HelperComputer, name: SessionName, text: &str) -> String {
    let args = ["exec", "-s", name.as_str(), "--", text];
    let output = computer.reachshell(&args).await;
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{said}");
    String::from_utf8(output.stdout).unwrap()
}

fn has_end(log: &Path) -> bool {
    let log = reach_audit::verify(log).expect("the chain holds");
    matches!(log.records.last(), Some((_, Record::SessionClosed { .. })))
}

#[tokio::test]
async fn a_helpers_session_from_the_invite_to_the_disconnect() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("Jörg M.", &host.invite_text).await;
    assert!(name.as_str().starts_with("joerg-m-"), "{}", name.as_str());
    let process = computer.session_process(name.as_str());
    host.approve(code).await;
    let frame = window.until("the work view", |frame| work(frame).is_some());
    let frame = frame.await;
    let sentence = work(&frame).unwrap().sentence.clone().unwrap();
    for wanted in [name.as_str(), computer.program.to_str().unwrap()] {
        assert!(sentence.contains(wanted), "{wanted} is not in {sentence}");
    }

    assert_eq!(runs(&computer, name, hello()).await, "hello\n");
    let frame = window.until("the command and its end", |frame| {
        says(frame, Text::CommandEnded)
    });
    let rows = foreign(&frame.await);
    for row in [(Margin::Text, hello()), (Margin::Output, "hello")] {
        let row = (row.0, row.1.to_owned());
        assert!(rows.contains(&row), "{row:?} is not in {rows:?}");
    }

    let still_runs = native("sleep 300", "Start-Sleep 300");
    let args = ["exec", "-s", name.as_str(), "--", still_runs];
    let agent = computer.reachshell(&args);
    let person = async {
        let running = window.until("the running command", |frame| {
            says(frame, Text::CommandRunning)
        });
        running.await;
        let log = computer.log_of(name.as_str()).await;
        window.driver.act(Action::Disconnect);
        log
    };
    let (output, log) = tokio::join!(agent, person);
    assert_ne!(output.status.code(), Some(0), "a command that was stopped");

    let ended = window.help_ended().await;
    assert_eq!(ended.why.0, Text::HelpEndedHere);
    let counts = ended.summary.expect("the log was read");
    assert_eq!((counts.commands, counts.stopped), (2, 1));
    assert_eq!((counts.files_to_other, counts.files_from_other), (0, 0));
    process.over().await;
    assert!(has_end(&log), "the log is not closed");
    let (_, reason, _) = host.spent().await;
    assert_eq!(reason, Some(EndReason::HelperDisconnected));
}

/// A promise about mistakes and late files: a program of the same user can do more.
///
/// Windows lets nobody write to a log that its session process has open. There this shows
/// that it does not, and that the log of each session is found among those with the same
/// data; what comes of a log that was altered is for Unix alone to show.
#[tokio::test]
async fn invariant_13_the_work_view_is_of_this_session_and_verified() {
    /// Longer than it takes until a log is read again. That nothing comes of it is no event.
    const A_WHILE: Duration = Duration::from_millis(2500);

    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let logs = computer.logs();
    let (mut host_one, mut host_two) = (Rig::at(&relay, None).await, Rig::at(&relay, None).await);
    let mut host_three = Rig::at(&relay, None).await;
    let (one, code) = window.connects("one", &host_one.invite_text).await;
    window.driver.act(Action::LeaveSettings);
    let (two, other_code) = window.connects("two", &host_two.invite_text).await;
    // Neither is in view when it is approved.
    window.driver.act(Action::LeaveSettings);

    plants(&logs, "00-before", &host_one.invite, code);
    host_one.approve(code).await;
    host_two.approve(other_code).await;
    for name in [one, two] {
        computer.ask(name.as_str(), Request::Wait).await;
    }
    runs(&computer, one, "echo one").await;
    runs(&computer, two, "echo two").await;
    // Between approval and look, and newer than the real one.
    plants(&logs, "99-between", &host_one.invite, code);
    let log_one = computer.log_of(one.as_str()).await;
    let log_two = computer.log_of(two.as_str()).await;
    let is_open = adds_a_row(&log_two);

    views(&window, one).await;
    window
        .until("its command", |frame| commands(frame) == ["echo one"])
        .await;
    plants(&logs, "99-after", &host_one.invite, code);
    runs(&computer, one, "echo later").await;
    let both = ["echo one", "echo later"];
    window
        .until("its next command", |frame| commands(frame) == both)
        .await;

    // What its process did not write is not shown, before the look and after it.
    views(&window, two).await;
    let frame = window
        .until("a command of the other", |frame| {
            !commands(frame).is_empty()
        })
        .await;
    assert_eq!(commands(&frame), ["echo two"]);
    if is_open {
        adds_a_row(&log_two);
    }
    sleep(A_WHILE).await;
    let frame = window.driver.frame(0..FRAME_ROWS);
    assert_eq!(commands(&frame), ["echo two"]);
    assert!(!says(&frame, Text::LogDamaged));

    // One line is altered in its length, which its process does not notice.
    runs(&computer, one, "echo third").await;
    let altered = changes(&log_one, |lines| {
        let text = String::from_utf8(std::mem::take(lines)).unwrap();
        *lines = text.replace("echo third", "echo worse").into_bytes();
    });
    runs(&computer, one, "echo fourth").await;
    views(&window, one).await;
    let frame = window
        .until("the end of the log", |frame| {
            says(frame, Text::LogDamaged) || commands(frame).len() == 4
        })
        .await;
    if altered {
        assert_eq!(commands(&frame), both);
        sleep(A_WHILE).await;
        assert_eq!(commands(&window.driver.frame(0..FRAME_ROWS)), both);
    } else {
        assert_eq!(commands(&frame)[2..], ["echo third", "echo fourth"]);
    }

    // Only the hash that its process names tells a log that was forged as a whole.
    window.driver.act(Action::LeaveSettings);
    let (three, code) = window.connects("three", &host_three.invite_text).await;
    window.driver.act(Action::LeaveSettings);
    host_three.approve(code).await;
    computer.ask(three.as_str(), Request::Wait).await;
    runs(&computer, three, "echo three").await;
    let log_three = computer.log_of(three.as_str()).await;
    let altered = forges(&log_three, "echo three", "echo wrong");
    let frame = views(&window, three).await;
    if altered {
        sleep(A_WHILE).await;
        shows_no_log(&window.driver.frame(0..FRAME_ROWS));
    } else {
        window
            .until("the command", |frame| commands(frame) == ["echo three"])
            .await;
        assert!(!says(&frame, Text::LogDamaged));
    }

    // An app that has not seen these sessions begin, and a log in the place of the true one.
    window.gone();
    let window = AppWindow::of_a_helper(&computer);
    views(&window, two).await;
    let frame = window
        .until("a command of the other", |frame| {
            !commands(frame).is_empty()
        })
        .await;
    assert_eq!(commands(&frame), ["echo two"]);
    if is_open {
        // Of the altered log it shows none of what its process did not name as it is.
        let frame = views(&window, one).await;
        let shown = commands(&frame);
        assert!(
            shown.iter().all(|text| both.contains(&text.as_str())),
            "{shown:?}"
        );
        plants(&logs, "replaces", &host_three.invite, code);
        std::fs::rename(logs.join("replaces-helper.jsonl"), &log_three).unwrap();
        views(&window, three).await;
        sleep(A_WHILE).await;
        shows_no_log(&window.driver.frame(0..FRAME_ROWS));
    }
    // Each ends as the person wants it to, whatever its log looks like.
    for name in [one, two, three] {
        let process = computer.session_process(name.as_str());
        computer.ask(name.as_str(), Request::Disconnect).await;
        process.over().await;
    }
}

fn shows_no_log(frame: &Frame) {
    assert_eq!(commands(frame), [""; 0]);
    let log = work(frame).map(|work| work.log);
    assert_eq!(log, Some(LogShown::NotFound), "{:?}", frame.screen);
}

fn work(frame: &Frame) -> Option<&WorkScreen> {
    match &frame.screen {
        Screen::Work(work) => Some(work),
        _ => None,
    }
}

/// What a relay was given by helpers, and lets everybody in.
#[derive(Clone, Default)]
struct Records(Arc<Mutex<Vec<Option<String>>>>);

impl Admission for Records {
    fn admit(&self, presented_token: Option<&str>, role: Role) -> bool {
        if role == Role::Helper {
            let token = presented_token.map(str::to_owned);
            self.0.lock().unwrap().push(token);
        }
        true
    }
}

impl Records {
    /// What came since the last look.
    fn take(&self) -> Vec<Option<String>> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// The token is for whom the helper invites, not for the relay of somebody else.
#[tokio::test]
async fn an_invite_without_a_token_gets_none_although_one_is_stored() {
    const TOKEN: &str = "made-up-stored-access-token";
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let given = Records::default();
    let (relay, _) = start_relay_with("127.0.0.1:0", Arc::new(given.clone())).await;
    // The same relay as in the invite, so that it is nothing but the invite that decides.
    computer.has_relay(&relay, Some(TOKEN));
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    let tokens = given.take();
    assert!(!tokens.is_empty(), "no helper came to the relay");
    assert!(tokens.iter().all(Option::is_none), "a token was given away");

    // The relay does hear of one that is in the invite.
    window.driver.act(Action::Disconnect);
    window.help_ended().await;
    let mut host = Rig::at(&relay, Some(TOKEN)).await;
    window.driver.act(Action::NewSession);
    let (other, code) = window.connects_from_prepare("two", &host.invite_text).await;
    host.approve(code).await;
    let tokens = given.take();
    let is_it = |token: &Option<String>| token.as_deref() == Some(TOKEN);
    assert!(
        !tokens.is_empty() && tokens.iter().all(is_it),
        "the token of the invite was not given"
    );
    assert_ne!(name, other);
}

/// Enters a relay and a token, and gives what came of the check.
async fn enters(window: &AppWindow, relay: &str, token: &str) -> Frame {
    window.driver.act(Action::ContinueRelay {
        address: relay.to_owned(),
        token: token.to_owned().into(),
    });
    let checked = window.until("the answer of the relay", |frame| match &frame.screen {
        Screen::HelperRelay(screen) => !matches!(
            screen.state,
            RelayEntry::Checking | RelayEntry::Entering { wrong: None }
        ),
        Screen::Prepare(_) => true,
        _ => false,
    });
    checked.await
}

#[tokio::test]
async fn a_check_with_a_right_and_a_wrong_token_and_then_a_session_over_the_same_relay() {
    const TOKEN: &str = "made-up-right-access-token";
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(Some(TOKEN)).await;
    let window = AppWindow::of_a_helper(&computer);
    window.driver.act(Action::GiveHelp);
    let frame = enters(&window, &relay, "made-up-wrong-access-token").await;
    let Screen::HelperRelay(screen) = &frame.screen else {
        panic!("a relay that refuses is taken");
    };
    let refused = RelayEntry::Refused(Text::CheckTokenRefused);
    assert!(screen.state == refused, "{:?}", screen.state);
    let stored = computer.store().find().into_setup();
    assert!(stored.is_none(), "what was refused is stored");

    let frame = enters(&window, &relay, TOKEN).await;
    let Screen::Prepare(screen) = &frame.screen else {
        panic!("{:?}", frame.screen);
    };
    assert_eq!(screen.checked, Some(true));
    let stored = computer.store().find().into_setup().expect("a setup text");
    let token = stored.access_token.as_ref().map(|token| token.expose());
    assert!(token == Some(TOKEN), "another token is stored");

    let mut host = Rig::at(&relay, Some(TOKEN)).await;
    let (name, code) = window.connects_from_prepare("one", &host.invite_text).await;
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    assert_eq!(runs(&computer, name, hello()).await, "hello\n");
}

#[tokio::test]
async fn the_app_gone_and_started_again_finds_the_session_and_its_log() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    runs(&computer, name, "echo before").await;
    let process = computer.session_process(name.as_str());
    window.gone();
    runs(&computer, name, "echo without").await;

    let window = AppWindow::of_a_helper(&computer);
    views(&window, name).await;
    runs(&computer, name, "echo after").await;
    let all = ["echo before", "echo without", "echo after"];
    let frame = window.until("every command", |frame| commands(frame) == all);
    let frame = frame.await;
    let counts = work(&frame).and_then(|work| work.counts.clone());
    assert_eq!(counts.map(|counts| counts.commands), Some(3));

    let log = computer.log_of(name.as_str()).await;
    // This one and the closing record come right before the end, and the end says both.
    runs(&computer, name, "echo last").await;
    window.driver.act(Action::Disconnect);
    let ended = window.help_ended().await;
    assert_eq!(ended.why.0, Text::HelpEndedHere);
    let counts = ended.summary.expect("the log was read");
    assert_eq!((counts.commands, counts.stopped), (4, 0));
    process.over().await;
    assert!(has_end(&log), "the log is not closed");
}

/// What the line under the field promises is what the other person reads.
#[tokio::test]
async fn the_name_a_helper_typed_is_what_the_hosts_approval_shows() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let long = "ä\u{301}€🦀 ".repeat(60);
    let names = [
        "",
        "Jörg <b>\"'& \u{202e}evil\u{7}  two\tspaces ",
        "--name=other",
        &long,
    ];
    window.driver.act(Action::GiveHelp);
    for typed in names {
        let (host, invite) = AppWindow::invited(&relay, None).await;
        window.driver.act(Action::OwnNameIs(typed.to_owned()));
        let frame = window.driver.frame(0..0);
        let Screen::Prepare(screen) = &frame.screen else {
            panic!("{:?}", frame.screen);
        };
        let promised = screen.other_sees.clone();
        let invite = invite.encode().to_string();
        window.connects_from_prepare("one", &invite).await;
        let frame = host.until("the request", |frame| {
            matches!(frame.screen, Screen::Approval(_))
        });
        let Screen::Approval(approval) = frame.await.screen else {
            unreachable!()
        };
        // One that was left empty is this computer's own, which no message quotes.
        assert!(approval.label == promised, "another label for {typed:?}");
        assert!(!promised.as_str().is_empty());
        host.driver.act(Action::Deny);
        let ended = window.help_ended().await;
        assert_eq!(ended.why.0, Text::HelpEndedNoApproval);
        assert_eq!(ended.summary, None);
        window.driver.act(Action::NewSession);
    }
}

/// A helper's side of `invariant_7_the_access_token_is_on_no_screen_and_in_no_log`. What is
/// drawn, and the accessibility tree of that, belong to the test of the same name in
/// `reach-gui`, where the helper's screens are drawn.
#[tokio::test]
async fn invariant_7_the_token_and_the_invite_are_on_no_helper_screen_and_in_no_log() {
    const TOKEN: &str = "helper-invariant-seven-access-token";
    const WRONG: &str = "helper-invariant-seven-wrong-token";
    logs::capture();
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(Some(TOKEN)).await;
    let window = AppWindow::of_a_helper(&computer);
    window.driver.act(Action::GiveHelp);
    window.until_drawn("HelperRelayScreen {").await;
    enters(&window, &relay, WRONG).await;
    window.until_drawn("Refused(").await;
    enters(&window, &relay, TOKEN).await;
    window.until_drawn("PrepareScreen {").await;
    let mut host = Rig::at(&relay, Some(TOKEN)).await;
    let (name, code) = window.connects_from_prepare("one", &host.invite_text).await;
    let process = computer.session_process(name.as_str());
    window.until_drawn("CodeScreen {").await;
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    runs(&computer, name, hello()).await;
    window
        .until("the end of the command", |frame| {
            says(frame, Text::CommandEnded)
        })
        .await;
    window.until_drawn("WorkScreen {").await;
    window.driver.act(Action::CopyAgentSentence);
    let sentence = window.copied().await;
    assert!(sentence.contains(name.as_str()), "no sentence for an agent");
    // By the other person, of which the session process leaves a note.
    host.handle.disconnect().await;
    window.help_ended().await;
    window.until_drawn("HelperEndedScreen {").await;
    process.over().await;

    let invite = host.invite_text.trim_start_matches("rs1.");
    let mut of_the_secret = spellings(&host.secret());
    of_the_secret.push(invite.to_owned());
    of_the_secret.extend(spellings(invite.as_bytes()));
    let secrets = [
        ("the access token", spellings(TOKEN.as_bytes())),
        ("the token that was refused", spellings(WRONG.as_bytes())),
        ("the invite", of_the_secret),
    ]
    .map(|(name, spellings)| Secret { name, spellings });
    let lacks = |place: &str, text: &str| {
        for secret in &secrets {
            assert!(!secret.found_in(text), "{} is in {place}", secret.name);
        }
    };

    let seen = window.seen();
    for text in &seen {
        lacks("a frame", text);
    }
    lacks("the sentence for the agent", &sentence);
    for argument in process.arguments.iter().chain(&process.environment) {
        lacks(
            "what starts the session process",
            &argument.to_string_lossy(),
        );
    }
    let mut audit = read_all(&host.host_logs());
    audit.append(&mut read_all(&computer.logs()));
    assert_eq!(audit.len(), 2);
    for log in &audit {
        assert!(log.contains("hello"), "no command");
        lacks("an audit log", log);
    }
    // The notes of ended sessions, and whatever else lies beside the sockets.
    for found in everything_in(&computer.run_dir()).values() {
        if let Found::File(content) = found {
            lacks(
                "a file beside the sockets",
                &String::from_utf8_lossy(content),
            );
        }
    }
    let lines = logs::lines();
    let is_ours = |line: &logs::Line| line.is_ours() && line.text.contains("session ended");
    assert!(lines.iter().any(is_ours), "nothing was captured");
    for line in &lines {
        // As in `invariant_7_no_secret_in_any_log`: the request itself, at trace level.
        let the_request = line.target == "tungstenite::handshake::client"
            && line.level == "TRACE"
            && line.text.starts_with("TRACE Request: ");
        if !the_request {
            lacks(&format!("a line of {}", line.target), &line.text);
        }
    }
}

/// Everything that a log can say of commands and files, of a real one. What comes from the
/// host is on a row of foreign text, which is made for a screen.
#[tokio::test]
async fn the_work_view_says_of_each_command_and_file_what_came_of_it() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    let agent = async |args: &[&str]| {
        let mut all = vec![args[0], "-s", name.as_str()];
        all.extend(&args[1..]);
        computer.reachshell(&all).await.status.code()
    };
    let shows = async |what: &str, wanted: Text| {
        window.until(what, |frame| says(frame, wanted)).await;
    };

    // Two at once, of which one is stopped by its time.
    let sleeps = native("sleep 300", "Start-Sleep 300");
    let (long, short) = (
        ["exec", "--timeout", "3", "--", sleeps],
        ["exec", "--", hello()],
    );
    let ended = tokio::join!(agent(&long), agent(&short));
    assert_eq!(ended, (Some(124), Some(0)));
    shows("a command out of time", Text::CommandTimedOut).await;
    if cfg!(unix) {
        agent(&["exec", "--", "kill -9 $$"]).await;
        shows("a command that was killed", Text::CommandStopped).await;
    }
    let much = native(
        "head -c 3000000 /dev/zero | tr '\\0' x",
        "[Console]::Out.Write('x' * 3000000)",
    );
    assert_eq!(agent(&["exec", "--", much]).await, Some(0));
    shows("output that the log lacks", Text::LogLacksOutput).await;
    let hostile = native(
        "printf 'a\\377b\\033[31mred\\n'",
        "$o=[Console]::OpenStandardOutput(); $o.Write([byte[]](97,255,98,27,91,51,49,109,114,101,100,10),0,12)",
    );
    assert_eq!(agent(&["exec", "--", hostile]).await, Some(0));
    let lines = "echo line-one\necho 'zwei \u{1b}[2J ü\u{202e}'";
    assert_eq!(agent(&["exec", "--", lines]).await, Some(0));
    let nothing = Request::Exec {
        shell: None,
        text: String::new(),
        timeout_secs: 30,
    };
    computer.ask(name.as_str(), nothing).await;

    // Files, one of them empty and one with a name that is not ASCII.
    let place = |name: &str| host.dir.path().join(name).to_str().unwrap().to_owned();
    let (empty, full) = (place("empty"), place("full"));
    let (there, back) = (place("größe ✓"), place("back"));
    std::fs::write(&empty, "").unwrap();
    std::fs::write(&full, "content").unwrap();
    assert_eq!(agent(&["push", &empty, &there]).await, Some(0));
    shows("a file", Text::FileTransferred).await;
    assert_ne!(agent(&["push", &full, &there]).await, Some(0));
    assert_eq!(agent(&["push", "--force", &full, &there]).await, Some(0));
    shows("a file in the place of another", Text::FileReplaced).await;
    assert_eq!(agent(&["pull", &there, &back]).await, Some(0));
    assert_eq!(agent(&["pull", "--force", &there, &back]).await, Some(0));
    assert_ne!(agent(&["pull", &place("missing"), &back]).await, Some(0));
    assert_eq!(agent(&["info"]).await, Some(0));
    shows("the question for the computer", Text::AgentAskedInfo).await;

    let frame = window.driver.frame(0..FRAME_ROWS);
    for sentence in [
        Text::CommandEnded,
        Text::FileToOtherComputer,
        Text::FileFromOtherComputer,
    ] {
        assert!(says(&frame, sentence), "{sentence:?}");
    }
    assert!(!says(&frame, Text::LogDamaged));
    let rows = foreign(&frame);
    let texts: Vec<&str> = rows.iter().map(|(_, text)| text.as_str()).collect();
    for wanted in ["echo line-one", &there, sleeps] {
        assert!(texts.contains(&wanted), "{wanted:?} has no row");
    }
    for text in &texts {
        assert_eq!(shown_line(text).as_str(), *text, "a row shows it otherwise");
    }
    // Nothing is held of an output but its beginning.
    assert!(frame.total_rows < FRAME_ROWS, "{} rows", frame.total_rows);

    // Of the pushes one did not end well, and of the pulls one.
    let commands = if cfg!(unix) { 7 } else { 6 };
    host.handle.disconnect().await;
    let ended = window.help_ended().await;
    assert_eq!(ended.why.0, Text::HelpEndedThere);
    let counts = ended.summary.expect("the log was read");
    assert_eq!(counts.commands, commands);
    assert_eq!((counts.files_to_other, counts.files_from_other), (2, 2));
}

#[tokio::test]
async fn a_session_that_loses_its_connection_says_so_and_stops_what_ran() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let (relay, relay_task) = start_relay_to_kill(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    let process = computer.session_process(name.as_str());
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    let sleeps = native("sleep 300", "Start-Sleep 300");
    let args = ["exec", "-s", name.as_str(), "--", sleeps];
    let agent = computer.reachshell(&args);
    let cut = async {
        let running = window.until("the running command", |frame| {
            says(frame, Text::CommandRunning)
        });
        running.await;
        relay_task.abort();
    };
    tokio::join!(agent, cut);
    let ended = window.help_ended().await;
    assert_eq!(ended.why.0, Text::HelpEndedConnectionLost);
    let counts = ended.summary.expect("the log was read");
    assert_eq!((counts.commands, counts.stopped), (1, 1));
    process.over().await;
}

/// A process that does not answer is no ended session, and one that is gone without a word
/// is not said to have ended well. Windows has no such stop of a whole process.
#[cfg(unix)]
#[tokio::test]
async fn a_session_process_that_is_stopped_stays_listed_and_one_that_is_killed_ends() {
    use reach_app::SessionState;

    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    let process = computer.session_process(name.as_str());
    host.approve(code).await;
    window
        .until("the work view", |frame| work(frame).is_some())
        .await;
    runs(&computer, name, "echo one").await;
    window
        .until("its command", |frame| commands(frame) == ["echo one"])
        .await;
    window.driver.act(Action::LeaveSettings);
    let state_is = |wanted: SessionState| {
        move |frame: &Frame| match &frame.screen {
            Screen::Start(start) => {
                let mut sessions = start.sessions.iter();
                sessions.any(|one| one.name == name && one.state == wanted)
            }
            _ => false,
        }
    };
    let active = state_is(SessionState::Active);
    window.until("the session as active", &active).await;
    process.stop();
    let silent = state_is(SessionState::Silent);
    window
        .until("the session that does not answer", silent)
        .await;
    process.goes_on();
    window.until("the session as active again", &active).await;

    views(&window, name).await;
    let frame = window.until("its command", |frame| commands(frame) == ["echo one"]);
    frame.await;
    let log = computer.log_of(name.as_str()).await;
    process.kill();
    let frame = window.until("the end", |frame| {
        matches!(frame.screen, Screen::HelperEnded(_))
    });
    let Screen::HelperEnded(ended) = frame.await.screen else {
        unreachable!()
    };
    assert_eq!(ended.why.0, Text::HelpEndedUnknown);
    let counts = ended.summary.expect("the log was read");
    assert_eq!((counts.commands, counts.stopped), (1, 0));
    process.over().await;
    assert!(
        !has_end(&log),
        "a log of a process that was killed has an end"
    );
}

/// Whoever is approved and sent away at once has no work view to look at.
#[tokio::test]
async fn a_session_that_ends_right_after_its_approval_ends_with_the_reason() {
    let Some(computer) = HelperComputer::new() else {
        return;
    };
    let relay = start_relay(None).await;
    computer.has_relay(&relay, None);
    let window = AppWindow::of_a_helper(&computer);
    let mut host = Rig::at(&relay, None).await;
    let (name, code) = window.connects("one", &host.invite_text).await;
    let process = computer.session_process(name.as_str());
    host.approve(code).await;
    host.handle.disconnect().await;
    let ended = window.help_ended().await;
    assert_eq!(ended.why.0, Text::HelpEndedThere);
    process.over().await;
}
