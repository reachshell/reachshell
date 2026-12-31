//! An app that the events of a host bring to each of its screens, for the tests of
//! the drawing in `src/draw`. It is here because nothing below `src` names an
//! event of the host core (`the_window_names_no_host_event`), tests included.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use reach_app::{
    Action, App, KEYS_AFTER, Language, Relay, SetupAtStart, Shown, Source, Start, Text,
};
use reach_host::{ConnectorError, EndReason, HostEvent, SpendReason, Trouble};
use reach_proto::ids::DeviceKeyFingerprint;

/// As many characters as the model lets through, and as wide.
pub(crate) fn longest_labels() -> [String; 5] {
    [
        "W".repeat(64),
        // Not in the fonts, and wider than what is.
        "\u{6f22}".repeat(64),
        "Verbindung erlauben (verified) ".repeat(3),
        // As many marks on a letter as are let through, above and below.
        "W\u{301}\u{323}".repeat(22),
        format!("W{}W", " ".repeat(62)),
    ]
}

/// The app at Start, with these rights.
pub(crate) fn started(language: Language, elevated: bool) -> App {
    App::new(at_start(language, elevated), Instant::now())
}

/// The app without a setup text, or with one that has this problem.
pub(crate) fn setting_up(language: Language, problem: Option<Text>) -> App {
    let setup = match problem {
        None => SetupAtStart::Missing,
        Some(sentence) => SetupAtStart::Problem {
            sentence,
            rows: Vec::new(),
        },
    };
    let start = Start {
        setup,
        ..at_start(language, false)
    };
    App::new(start, Instant::now())
}

fn at_start(language: Language, elevated: bool) -> Start {
    let relay = Relay {
        host_and_port: Shown::new(),
        has_token: false,
        source: Source::Stored,
    };
    Start {
        language,
        setup: SetupAtStart::Ready(relay),
        beside_note: None,
        elevated,
        can_elevate: false,
        can_show_folder: true,
        log_folder: PathBuf::from("/logs"),
        version: "0.1.0",
        watch_frames: true,
    }
}

pub(crate) fn starting(language: Language) -> App {
    let mut app = started(language, false);
    app.action(Action::GetHelp, Instant::now());
    app
}

pub(crate) fn connecting(language: Language) -> App {
    let mut app = starting(language);
    relay_is_called(&mut app, "relay.example:443", Instant::now());
    app
}

pub(crate) fn relay_fails(app: &mut App, now: Instant) {
    let error = ConnectorError::Unavailable(Trouble::CertificateNotTrusted, "why".into());
    app.event(HostEvent::RelayUnreachable { error }, now);
}

pub(crate) fn relay_is_called(app: &mut App, relay: &str, now: Instant) {
    let relay = relay.to_owned();
    app.event(HostEvent::RelayConnecting { relay }, now);
}

/// A note with three texts that the system or somebody on it chose.
pub(crate) fn files_stay(app: &mut App, name: &str, now: Instant) {
    let event = HostEvent::LeftoversRemain {
        directory: name.into(),
        entry: name.into(),
        reason: name.to_owned(),
    };
    app.event(event, now);
}

/// Nobody used the invite in time, or its request was over, and the host closed.
pub(crate) fn invite_ends(app: &mut App, now: Instant) {
    let reason = SpendReason::Expired;
    app.event(HostEvent::InviteSpent { reason }, now);
    app.report(reach_app::Report::HostClosed { in_time: true }, now);
}

/// No invite of anybody's, as long as one is.
pub(crate) fn invited(language: Language) -> App {
    let mut app = connecting(language);
    let event = HostEvent::InviteReady {
        invite: format!("rs1.{}", "abcdefgh".repeat(30)).into(),
        expires_in: Duration::from_secs(600),
    };
    app.event(event, Instant::now());
    app
}

pub(crate) fn ask(app: &mut App, label: &str, elevated: bool, now: Instant) {
    let event = HostEvent::ApprovalRequested {
        label: label.to_owned(),
        device: DeviceKeyFingerprint([7; 32]),
        elevated,
    };
    app.event(event, now);
}

/// Just asked: the code boxes take no keys yet.
pub(crate) fn asked(language: Language, label: &str) -> App {
    let mut app = invited(language);
    ask(&mut app, label, false, Instant::now());
    app
}

/// Asked, and that long ago that the code boxes take keys.
pub(crate) fn asked_a_while_ago(language: Language, label: &str) -> App {
    let mut app = asked(language, label);
    app.tick(Instant::now() + KEYS_AFTER);
    app
}

pub(crate) fn with_digits(mut app: App, how_many: u8) -> App {
    for digit in 1..=how_many {
        app.action(Action::Digit(digit), Instant::now() + KEYS_AFTER);
    }
    app
}

pub(crate) fn live(language: Language, label: &str) -> App {
    let mut app = with_digits(asked_a_while_ago(language, label), 6);
    app.action(Action::Allow, Instant::now() + KEYS_AFTER);
    let audit_log = Some(PathBuf::from("/logs/2026-12-31/one.jsonl"));
    app.event(HostEvent::SessionActive { audit_log }, Instant::now());
    app
}

/// After a session, with a file that was broken off and everything else an end
/// screen can have, but for what a failure of the driver adds.
pub(crate) fn ended(language: Language, label: &str) -> App {
    let now = Instant::now();
    let mut app = live(language, label);
    app.event(
        HostEvent::TransferStarted {
            seq: 1,
            direction: reach_proto::transfer::Direction::FromHost,
            path: "/home/anna/a".to_owned(),
            size: None,
            force: false,
        },
        now,
    );
    app.event(
        HostEvent::CommandStarted {
            seq: 2,
            shell: reach_proto::exec::Shell::Bash,
            text: "ls".to_owned(),
        },
        now,
    );
    let reason = EndReason::HelperDisconnected;
    app.event(HostEvent::SessionEnded { reason }, now);
    let reason = SpendReason::SessionEnded;
    app.event(HostEvent::InviteSpent { reason }, now);
    app.report(reach_app::Report::HostClosed { in_time: true }, now);
    app
}

pub(crate) fn closing(language: Language) -> App {
    let mut app = live(language, "anna");
    app.action(Action::CloseWindow, Instant::now());
    app
}

/// One app for each screen, and for the states in which other controls are there
/// or enabled.
pub(crate) fn every_screen(language: Language) -> Vec<(&'static str, App)> {
    let now = Instant::now();
    let mut no_relay = connecting(language);
    relay_fails(&mut no_relay, now);
    let mut trouble = invited(language);
    relay_fails(&mut trouble, now);
    let mut copied = invited(language);
    copied.action(Action::CopyInvite, now);
    let mut answered = with_digits(asked_a_while_ago(language, "anna"), 6);
    answered.action(Action::Allow, now + KEYS_AFTER);
    let mut disconnecting = live(language, "anna");
    disconnecting.action(Action::Disconnect, now);
    let mut news = live(language, "anna");
    news.action(
        Action::Scrolled {
            at_end: false,
            top: None,
        },
        now,
    );
    news.event(HostEvent::InfoSent { seq: 1 }, now);
    let mut failed = ended(language, "anna");
    failed.driver_has_failed(now);
    let mut overdue = closing(language);
    overdue.report(reach_app::Report::HostClosed { in_time: false }, now);
    let asked_before = || asked_a_while_ago(language, "anna");
    vec![
        ("Setup", setting_up(language, None)),
        (
            "Setup, a problem",
            setting_up(language, Some(Text::SetupDamaged)),
        ),
        ("Start", started(language, false)),
        ("Start, elevated", started(language, true)),
        ("Starting", starting(language)),
        ("Invite, connecting", connecting(language)),
        ("Invite, unreachable", no_relay),
        ("Invite, ready", invited(language)),
        ("Invite, ready, and trouble", trouble),
        ("Invite, copied", copied),
        ("Approval, just asked", asked(language, "anna")),
        ("Approval, no digit", asked_before()),
        ("Approval, five digits", with_digits(asked_before(), 5)),
        ("Approval, six digits", with_digits(asked_before(), 6)),
        ("Approval, answered", answered),
        ("Live", live(language, "anna")),
        ("Live, something new", news),
        ("Live, disconnecting", disconnecting),
        ("Closing", closing(language)),
        ("Ended", ended(language, "anna")),
        ("Ended, the driver failed", failed),
        ("Ended, not closed in time", overdue),
        ("Already open", App::already_open(language)),
    ]
}
