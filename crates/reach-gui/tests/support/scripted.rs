//! An app that the events of a host bring to each of its screens, for the tests of
//! the drawing in `src/draw`. It is here because nothing below `src` names an
//! event of the host core (`the_window_names_no_host_event`), tests included.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reach_app::{
    Action, App, Beside, Checked, CommandLine, DISK_ANSWERS_WITHIN, Effect, Elevation, EndFailed,
    Events, Found, HelperOrder, HelperReport, Hosts, KEYS_AFTER, Language, Listed, Removed, Report,
    SearchPath, SessionName, SessionState, SetUp, SetupAtStart, Shipped, Source, Start, Text,
    Unusable, Waited, relay_of,
};
use reach_host::{
    Connector, ConnectorError, EndReason, Host, HostConfig, HostError, HostEvent, HostEvents,
    HostHandle, SpendReason, Trouble,
};
use reach_proto::exec::Shell;
use reach_proto::ids::{
    AccessToken, DeviceKeyFingerprint, HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId,
};
use reach_proto::invite::Invite;
use reach_proto::setup::{RelaySetup, SetupError};
use reach_proto::transfer::Direction;
use tempfile::TempDir;
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, oneshot};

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

/// The app at Start, where it can be restarted as administrator.
pub(crate) fn can_restart(language: Language) -> App {
    let start = Start {
        can_elevate: true,
        ..at_start(language, false)
    };
    App::new(start, Instant::now())
}

/// The system was asked for that.
pub(crate) fn restarting(language: Language) -> App {
    let mut app = can_restart(language);
    app.action(Action::RestartElevated, Instant::now());
    app
}

/// And could not, for this reason.
pub(crate) fn not_restarted(language: Language, why: &str) -> App {
    let mut app = restarting(language);
    let failed = Elevation::Failed(why.to_owned());
    app.report(Report::Elevation(failed), Instant::now());
    app
}

/// The app at Start without a setup text.
pub(crate) fn without_a_relay(language: Language) -> App {
    let beside = Beside::Absent;
    with_found(language, &Found::Nothing { beside })
}

/// The app at Start with a stored file that it cannot read.
pub(crate) fn with_an_unusable_file(language: Language) -> App {
    let why = Unusable::Io(std::io::ErrorKind::PermissionDenied);
    let file = UNUSABLE_FILE.into();
    with_found(language, &Found::StoredUnusable { file, why })
}

/// That file.
pub(crate) const UNUSABLE_FILE: &str = "/config/reachshell/relay_setup";

/// At Setup, which "Get help" leads to there.
pub(crate) fn setting_up(language: Language) -> App {
    asked_for_help(without_a_relay(language))
}

fn asked_for_help(mut app: App) -> App {
    app.action(Action::GetHelp, Instant::now());
    app
}

/// These sessions were found.
pub(crate) fn finds(app: &mut App, sessions: &[(&str, SessionState)], now: Instant) {
    let listed = sessions.iter().map(|&(name, state)| Listed {
        name: SessionName::parse(name).unwrap(),
        state,
    });
    app.helper(HelperReport::Listed(listed.collect()), now);
}

/// Start with these on its list.
pub(crate) fn with_sessions(
    language: Language,
    elevated: bool,
    sessions: &[(&str, SessionState)],
) -> App {
    let mut app = started(language, elevated);
    finds(&mut app, sessions, Instant::now());
    app
}

/// A session with a name of the length that most have.
pub(crate) const SESSION: &str = "anna-3fa9";

/// At the helper's relay, which "Give help" leads to without one.
pub(crate) fn at_the_helpers_relay(language: Language) -> App {
    let mut app = without_a_relay(language);
    app.action(Action::GiveHelp, Instant::now());
    app
}

/// "Continue" with [`OWN_RELAY`] and this token.
pub(crate) fn asks_the_relay(app: &mut App, token: &str, now: Instant) -> Option<u64> {
    let entered = Action::ContinueRelay {
        address: OWN_RELAY.to_owned(),
        token: token.to_owned().into(),
    };
    let [Effect::Helper(HelperOrder::Check { number, .. })] = app.action(entered, now)[..] else {
        return None;
    };
    Some(number)
}

/// What came of that.
pub(crate) fn the_relay_says(app: &mut App, number: u64, outcome: Checked, now: Instant) {
    app.helper(HelperReport::Checked { number, outcome }, now);
}

/// Of nobody's.
pub(crate) const OWN_RELAY: &str = "wss://own.example";

/// Nothing answered there.
pub(crate) const NOT_ASKED: Checked = Checked::NotAsked(Trouble::NoConnection);

fn the_helpers_relay(language: Language) -> Vec<(&'static str, App)> {
    let now = Instant::now();
    let answered = |outcome| {
        let mut app = at_the_helpers_relay(language);
        let number = asks_the_relay(&mut app, TOKEN, now).unwrap();
        the_relay_says(&mut app, number, outcome, now);
        app
    };
    let not_asked = || answered(NOT_ASKED);
    let mut wrong = at_the_helpers_relay(language);
    asks_the_relay(&mut wrong, "two words", now);
    let mut asked = at_the_helpers_relay(language);
    asks_the_relay(&mut asked, TOKEN, now);
    let mut storing = not_asked();
    storing.action(Action::StoreAnyway, now);
    let mut not_stored = answered(Checked::Registered);
    not_stored.report(Report::SetupStored(Err(DENIED.to_owned())), now);
    let mut prepare = started(language, false);
    prepare.action(Action::GiveHelp, now);
    vec![
        ("Your relay", at_the_helpers_relay(language)),
        ("Your relay, not a token", wrong),
        ("Your relay, being asked", asked),
        ("Your relay, refused", answered(Checked::Unauthorized)),
        ("Your relay, not asked", not_asked()),
        ("Your relay, stored all the same", storing),
        ("Your relay, being stored", answered(Checked::Registered)),
        ("Your relay, not stored", not_stored),
        ("Prepare", preparing(language)),
        ("Prepare, without its program", prepare),
    ]
}

/// At Prepare, with the program that "Connect" needs.
pub(crate) fn preparing(language: Language) -> App {
    preparing_with(language, PathBuf::from(SHIPPED))
}

fn preparing_with(language: Language, program: PathBuf) -> App {
    let start = Start {
        program: Shipped::At(program),
        ..at_start(language, false)
    };
    let mut app = App::new(start, Instant::now());
    app.action(Action::GiveHelp, Instant::now());
    app
}

/// Made up, and nobody's.
pub(crate) fn an_invite() -> Invite {
    Invite {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: Some(AccessToken::parse(TOKEN).unwrap()),
        session_id: SessionId::from_bytes([1; 16]),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([3; 32]),
    }
}

/// At work, with a program whose path is whole on every system.
pub(crate) fn at_work(language: Language, program: PathBuf) -> App {
    let mut app = preparing_with(language, program);
    goes_to_work(&mut app);
    app
}

/// From Prepare to an approved session.
pub(crate) fn goes_to_work(app: &mut App) {
    let now = Instant::now();
    let name = SessionName::parse(SESSION).unwrap();
    let invite = an_invite().encode();
    let effects = app.action(Action::Connect { invite }, now);
    let [Effect::Helper(HelperOrder::Start { number, .. })] = effects[..] else {
        panic!("no start: {effects:?}");
    };
    let result = Ok((name, [1, 2, 3, 4, 5, 6]));
    app.helper(HelperReport::Started { number, result }, now);
    let outcome = Waited::Approved;
    app.helper(HelperReport::Waited { name, outcome }, now);
}

/// From "Connect" to the end of it.
fn a_session_of_the_helper(language: Language) -> Vec<(&'static str, App)> {
    let now = Instant::now();
    let name = SessionName::parse(SESSION).unwrap();
    let connecting = || {
        let mut app = preparing(language);
        let invite = an_invite().encode();
        let effects = app.action(Action::Connect { invite }, now);
        let [Effect::Helper(HelperOrder::Start { number, .. })] = effects[..] else {
            panic!("no start: {effects:?}");
        };
        (app, number)
    };
    let code = || {
        let (mut app, number) = connecting();
        let result = Ok((name, [1, 2, 3, 4, 5, 6]));
        app.helper(HelperReport::Started { number, result }, now);
        app
    };
    let waited = |outcome| {
        let mut app = code();
        app.helper(HelperReport::Waited { name, outcome }, now);
        app
    };
    let mut hidden = code();
    hidden.action(Action::HideCode(true), now);
    let at_work = || waited(Waited::Approved);
    let does = |action| {
        let mut app = at_work();
        app.action(action, now);
        app
    };
    let mut not_ended = does(Action::Disconnect);
    let result = Err(EndFailed::NoAnswer);
    not_ended.helper(HelperReport::EndAnswered { name, result }, now);
    vec![
        ("Connecting", connecting().0),
        ("Code", code()),
        ("Code, hidden", hidden),
        ("Work", at_work()),
        ("A helper's session is over", waited(Waited::NotApproved)),
        ("A session being ended", does(Action::Disconnect)),
        ("A session that did not end", not_ended),
        ("The question at closing", does(Action::CloseWindow)),
    ]
}

fn with_a_session_in_each_state(language: Language) -> Vec<(&'static str, App)> {
    let with = |elevated, state| with_sessions(language, elevated, &[(SESSION, state)]);
    let mut ending = with(false, SessionState::Active);
    let name = SessionName::parse(SESSION).unwrap();
    ending.action(Action::EndSession(name), Instant::now() + KEYS_AFTER);
    vec![
        ("Start, a session", with(false, SessionState::Active)),
        (
            "Start, a session that waits",
            with(false, SessionState::Pending),
        ),
        ("Start, a silent session", with(false, SessionState::Silent)),
        (
            "Start, an elevated session",
            with(false, SessionState::Elevated),
        ),
        ("Start, a session being ended", ending),
        (
            "Start, elevated, a session",
            with(true, SessionState::Active),
        ),
    ]
}

/// The app that found this.
fn with_found(language: Language, found: &Found) -> App {
    let (setup, beside) = found.at_start();
    let start = Start {
        setup,
        beside,
        ..at_start(language, false)
    };
    App::new(start, Instant::now())
}

/// Of nobody's.
pub(crate) const TOKEN: &str = "a-token-that-nobody-has";

/// For a relay that nobody has, with [`TOKEN`] or without one.
pub(crate) fn setup_for(relay: &str, has_token: bool) -> RelaySetup {
    let token = has_token.then(|| AccessToken::parse(TOKEN).unwrap());
    RelaySetup {
        relay: RelayUrl::parse(&format!("wss://{relay}")).unwrap(),
        access_token: token,
    }
}

/// The app at Start with this relay from there.
pub(crate) fn started_with(
    language: Language,
    elevated: bool,
    setup: &RelaySetup,
    source: Source,
) -> App {
    let start = Start {
        setup: SetupAtStart::Ready(relay_of(setup, source)),
        ..at_start(language, elevated)
    };
    App::new(start, Instant::now())
}

/// The answer of a disk that has this setup text now.
pub(crate) fn is_stored(app: &mut App, setup: &RelaySetup, now: Instant) {
    let relay = relay_of(setup, Source::Stored);
    app.report(Report::SetupStored(Ok(relay)), now);
}

/// The settings of this app.
pub(crate) fn at_settings(mut app: App) -> App {
    app.action(Action::OpenSettings, Instant::now());
    app
}

/// Setup with a way back.
pub(crate) fn replacing(language: Language) -> App {
    let mut app = at_settings(started(language, false));
    app.action(Action::ReplaceSetup, Instant::now());
    app
}

/// What each refused text says when it is pasted. The codec makes no text with a
/// relay that is not allowed.
pub(crate) fn refused() -> [(String, SetupError); 5] {
    [
        ("rs1.AAAA".to_owned(), SetupError::AnInvite),
        ("hello".to_owned(), SetupError::NotASetupText),
        ("rss1.AAAA".to_owned(), SetupError::Damaged),
        ("rss9.AAAA".to_owned(), SetupError::UnsupportedVersion(9)),
        ("a".repeat(2000), SetupError::TooLong),
    ]
}

/// What a system said of a failure.
pub(crate) const DENIED: &str = "Permission denied (os error 13)";

/// Setup with each problem it can have: of a text that was pasted, of the disk, and
/// of a file in this place.
pub(crate) fn setup_with_each_problem(language: Language, file: &str) -> Vec<App> {
    let now = Instant::now();
    let mut apps = Vec::new();
    for (text, _) in refused() {
        let mut app = setting_up(language);
        app.action(Action::PasteSetup(text.into()), now);
        apps.push(app);
    }
    let mut not_stored = replacing(language);
    not_stored.action(Action::PasteSetup(setup().encode()), now);
    not_stored.report(Report::SetupStored(Err(DENIED.to_owned())), now);
    apps.push(not_stored);
    let whys = || {
        let bad_relay = RelayUrl::parse("ws://relay.example").unwrap_err();
        [
            Unusable::NotYours,
            Unusable::OpenToOthers,
            Unusable::NotAFile,
            Unusable::TooLong,
            Unusable::Utf16,
            Unusable::NotText,
            Unusable::Setup(SetupError::BadRelay(bad_relay)),
            Unusable::Io(std::io::ErrorKind::PermissionDenied),
        ]
    };
    for why in whys() {
        let file = file.into();
        let found = Found::StoredUnusable { file, why };
        apps.push(asked_for_help(with_found(language, &found)));
    }
    for why in whys() {
        let beside = Beside::Unusable(why);
        let found = Found::Nothing { beside };
        apps.push(asked_for_help(with_found(language, &found)));
    }
    apps
}

/// The settings with each problem they can have, and with all at once.
pub(crate) fn settings_with_each_problem(language: Language) -> Vec<App> {
    let now = Instant::now();
    let used = |source, beside| Found::Setup {
        setup: setup_for("relay.example.org", true),
        source,
        beside,
    };
    let open = || Beside::OpenToOthers {
        read: true,
        write: true,
    };
    let damaged = || Beside::Unusable(Unusable::Setup(SetupError::Damaged));
    let mut apps: Vec<App> = [
        used(Source::Stored, open()),
        used(Source::BesideProgram, open()),
        used(Source::Stored, damaged()),
    ]
    .iter()
    .map(|found| at_settings(with_found(language, found)))
    .collect();
    let mut no_folder = at_settings(started(language, false));
    folder_not_shown(&mut no_folder, now);
    apps.push(no_folder);
    let mut all = App::new(
        Start {
            watch_frames: false,
            ..at_start(language, false)
        },
        now,
    );
    all.action(Action::OpenSettings, now);
    all.action(Action::ForgetSetup, now);
    let (setup, beside) = used(Source::Stored, damaged()).at_start();
    let failed = Some(DENIED.to_owned());
    let report = Report::SetupForgotten {
        failed,
        setup,
        beside,
    };
    all.report(report, now);
    folder_not_shown(&mut all, now);
    apps.push(all);
    apps
}

fn folder_not_shown(app: &mut App, now: Instant) {
    app.report(Report::FolderShown(Err(DENIED.to_owned())), now);
}

/// The longest name a relay can have, with a port.
pub(crate) fn longest_relay() -> String {
    let label = "w".repeat(63);
    format!("{label}.{label}.{label}.{}:65535", "w".repeat(61))
}

/// Start, the settings and Setup with the longest relay, with this for the folder of
/// the logs, and with this as what the system said.
pub(crate) fn without_a_host_and_long(language: Language, long: &str) -> [App; 3] {
    let now = Instant::now();
    let relay = setup_for(&longest_relay(), true);
    let fails_to_forget = || {
        let start = Start {
            setup: SetupAtStart::Ready(relay_of(&relay, Source::Stored)),
            log_folder: long.into(),
            ..at_start(language, false)
        };
        let mut app = at_settings(App::new(start, now));
        app.action(Action::ForgetSetup, now);
        let report = Report::SetupForgotten {
            failed: Some(long.to_owned()),
            setup: SetupAtStart::Ready(relay_of(&relay, Source::Stored)),
            beside: Vec::new(),
        };
        (app, report)
    };
    let (mut start, report) = fails_to_forget();
    start.tick(now + DISK_ANSWERS_WITHIN);
    start.action(Action::LeaveSettings, now + DISK_ANSWERS_WITHIN);
    start.report(report, now + DISK_ANSWERS_WITHIN);
    let (mut settings, report) = fails_to_forget();
    settings.report(report, now);
    let mut setup = replacing(language);
    setup.action(Action::PasteSetup(relay.encode()), now);
    setup.report(Report::SetupStored(Err(long.to_owned())), now);
    [start, settings, setup]
}

/// The host ended because the relay refused its token, and is closed.
pub(crate) fn refused_by_the_relay(language: Language) -> App {
    let now = Instant::now();
    let mut app = connecting(language);
    let error = ConnectorError::Unauthorized;
    app.event(HostEvent::RelayFailed { error }, now);
    app.report(Report::HostClosed { in_time: true }, now);
    app
}

/// The line of the tests, which is none of the app's.
pub(crate) const LINE: &str = "export PATH=\"$PATH:/of/a/test\"";

const BY_HAND: SearchPath = SearchPath::ByHand {
    line: LINE,
    note: Text::CommandLineAddLineMac,
};

pub(crate) const SHIPPED: &str = "/app/reachshell";
pub(crate) const TARGET: &str = "/home/anna/.local/bin/reachshell";

fn offered(is_there: bool) -> CommandLine {
    let (shipped, target) = (Path::new(SHIPPED), Path::new(TARGET));
    CommandLine::offered(shipped, target, is_there, is_there)
}

/// The settings of an app that found this, where the person adds [`LINE`].
pub(crate) fn settings_that_found(language: Language, command_line: CommandLine) -> App {
    settings_with(language, command_line, BY_HAND)
}

fn settings_with(language: Language, command_line: CommandLine, search_path: SearchPath) -> App {
    let start = Start {
        command_line,
        search_path,
        ..at_start(language, false)
    };
    at_settings(App::new(start, Instant::now()))
}

/// Somebody else's file came to the target after "Set up" was pressed.
pub(crate) fn a_file_came(app: &mut App, now: Instant) {
    app.report(Report::CommandLineIs(offered(true)), now);
    app.report(Report::CommandLineSetUp(Ok(SetUp::FileCame)), now);
}

/// The settings with each state of the command line that is no panel, and every panel.
pub(crate) fn command_line(language: Language) -> Vec<(&'static str, App)> {
    let now = Instant::now();
    let asking = |is_there, search_path| {
        let mut app = settings_with(language, offered(is_there), search_path);
        app.action(Action::SetUpCommandLine, now);
        app
    };
    let set_up = |search_path, done: Result<SetUp, &str>| {
        let mut app = asking(false, search_path);
        app.action(Action::ConfirmSetUp, now);
        let done = done.map_err(ToOwned::to_owned);
        app.report(Report::CommandLineSetUp(done), now);
        app
    };
    let there = || settings_with(language, offered(true), BY_HAND);
    let removed = |removed: Result<Removed, &str>| {
        let mut app = there();
        app.action(Action::RemoveCommandLine, now);
        let removed = removed.map_err(ToOwned::to_owned);
        app.report(Report::CommandLineRemoved(removed), now);
        app
    };
    let mut copied = set_up(BY_HAND, Ok(SetUp::Done));
    copied.action(Action::CopyLine, now);
    let mut is_asked = asking(true, BY_HAND);
    is_asked.action(Action::ConfirmSetUp, now);
    let mut is_late = asking(true, BY_HAND);
    is_late.action(Action::ConfirmSetUp, now);
    is_late.tick(now + DISK_ANSWERS_WITHIN);
    vec![
        (
            "Command line, not shipped",
            settings_with(language, CommandLine::NotShipped, BY_HAND),
        ),
        ("Command line, there", there()),
        ("Command line, asking", asking(false, BY_HAND)),
        ("Command line, replacing", asking(true, SearchPath::Changed)),
        ("Command line, the disk is asked", is_asked),
        ("Command line, the disk is late", is_late),
        ("Command line, done", set_up(BY_HAND, Ok(SetUp::Done))),
        ("Command line, copy pressed", copied),
        (
            "Command line, done on Windows",
            set_up(SearchPath::Changed, Ok(SetUp::Done)),
        ),
        (
            "Command line, was there",
            set_up(BY_HAND, Ok(SetUp::WasThere)),
        ),
        (
            "Command line, was there on Windows",
            set_up(SearchPath::Changed, Ok(SetUp::WasThere)),
        ),
        ("Command line, failed", set_up(BY_HAND, Err(DENIED))),
        ("Command line, other", removed(Ok(Removed::OtherContent))),
        ("Command line, removed", removed(Ok(Removed::Gone))),
        ("Command line, not removed", removed(Err(DENIED))),
    ]
}

fn at_start(language: Language, elevated: bool) -> Start {
    let setup = setup_for("relay.example.org", true);
    Start {
        language,
        setup: SetupAtStart::Ready(relay_of(&setup, Source::Stored)),
        beside: Vec::new(),
        elevated,
        can_elevate: false,
        shows_folder: reach_app::ShowsFolder::Yes,
        log_folder: PathBuf::from("/logs"),
        command_line: offered(false),
        search_path: BY_HAND,
        version: "0.1.0",
        watch_frames: true,
        helper_name: None,
        program: Shipped::Missing,
        runtime_dir: None,
        default_label: "me@computer".to_owned(),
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

pub(crate) fn ask(app: &mut App, label: &str, elevated: bool, now: Instant) -> Vec<Effect> {
    let event = HostEvent::ApprovalRequested {
        label: label.to_owned(),
        device: DeviceKeyFingerprint([7; 32]),
        elevated,
    };
    app.event(event, now)
}

/// Just asked, by the helper that has this key.
pub(crate) fn asked_with_key(language: Language, device: DeviceKeyFingerprint) -> App {
    let mut app = invited(language);
    let event = HostEvent::ApprovalRequested {
        label: "anna".to_owned(),
        device,
        elevated: false,
    };
    app.event(event, Instant::now());
    app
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
    session_begins(&mut app);
    app
}

pub(crate) fn session_begins(app: &mut App) {
    let audit_log = Some(PathBuf::from("/logs/2026-12-31/one.jsonl"));
    app.event(HostEvent::SessionActive { audit_log }, Instant::now());
}

pub(crate) fn command(app: &mut App, seq: u64, text: &str) {
    let event = HostEvent::CommandStarted {
        seq,
        shell: Shell::Bash,
        text: text.to_owned(),
    };
    app.event(event, Instant::now());
}

pub(crate) fn output(app: &mut App, seq: u64, stderr: bool, text: &str) {
    let bytes = text.as_bytes().to_vec().into();
    let event = HostEvent::CommandOutput { seq, stderr, bytes };
    app.event(event, Instant::now());
}

/// A file that is sent from this computer.
pub(crate) fn sending(app: &mut App, seq: u64, path: &str) {
    let event = HostEvent::TransferStarted {
        seq,
        direction: Direction::FromHost,
        path: path.to_owned(),
        size: None,
        force: false,
    };
    app.event(event, Instant::now());
}

/// The session is over, and with it whatever ran. The live view is there until the
/// host core has said its last.
pub(crate) fn session_ends(app: &mut App) {
    session_ends_at(app, Instant::now());
}

pub(crate) fn session_ends_at(app: &mut App, now: Instant) {
    let reason = EndReason::HelperDisconnected;
    app.event(HostEvent::SessionEnded { reason }, now);
}

/// A command with every kind of row, and a transfer that was cut off.
pub(crate) fn with_rows(language: Language) -> App {
    let mut app = live(language, "anna");
    command(&mut app, 1, "ls -l\rx");
    output(&mut app, 1, false, "one\n");
    output(&mut app, 1, true, "no such file\rtwo\n");
    sending(&mut app, 2, "/home/anna/a");
    session_ends(&mut app);
    app
}

/// An older command wrote where nobody sees it.
pub(crate) fn output_above(language: Language) -> App {
    let mut app = live(language, "anna");
    command(&mut app, 1, "older");
    command(&mut app, 2, "newer");
    output(&mut app, 2, false, &"x\n".repeat(200));
    output(&mut app, 1, false, "above\n");
    app
}

/// After a session, with a file that was broken off and everything else an end
/// screen can have, but for what a failure of the driver adds.
pub(crate) fn ended(language: Language, label: &str) -> App {
    let now = Instant::now();
    let mut app = live(language, label);
    sending(&mut app, 1, "/home/anna/a");
    host_is_over(&mut app, now);
    app
}

/// A command, and after it the end of the session and of its host.
fn host_is_over(app: &mut App, now: Instant) {
    command(app, 2, "ls");
    session_ends(app);
    let reason = SpendReason::SessionEnded;
    app.event(HostEvent::InviteSpent { reason }, now);
    app.report(reach_app::Report::HostClosed { in_time: true }, now);
}

/// A session of an app that runs elevated on Windows, with its logs in this folder.
pub(crate) fn live_elevated(language: Language, log_folder: &str) -> App {
    live_from(Start {
        shows_folder: reach_app::ShowsFolder::Elevated,
        log_folder: PathBuf::from(log_folder),
        ..at_start(language, true)
    })
}

/// A session with its logs in this folder, which the app can show.
pub(crate) fn live_with_logs_in(language: Language, log_folder: PathBuf) -> App {
    live_from(Start {
        log_folder,
        ..at_start(language, false)
    })
}

fn live_from(start: Start) -> App {
    let now = Instant::now();
    let elevated = start.elevated;
    let mut app = App::new(start, now);
    app.action(Action::GetHelp, now);
    ask(&mut app, "anna", elevated, now);
    app.tick(now + KEYS_AFTER);
    let mut app = with_digits(app, 6);
    app.action(Action::Allow, now + KEYS_AFTER);
    session_begins(&mut app);
    app
}

/// The same after its end, with what [`ended`] has.
pub(crate) fn ended_elevated(language: Language, log_folder: &str) -> App {
    let mut app = live_elevated(language, log_folder);
    sending(&mut app, 1, "/home/anna/a");
    host_is_over(&mut app, Instant::now());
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
    let mut storing = replacing(language);
    storing.action(Action::PasteSetup(setup().encode()), now);
    let mut storing_late = replacing(language);
    storing_late.action(Action::PasteSetup(setup().encode()), now);
    storing_late.tick(now + DISK_ANSWERS_WITHIN);
    let mut forgetting = at_settings(started(language, false));
    forgetting.action(Action::ForgetSetup, now);
    let late = || {
        let mut late = at_settings(started(language, false));
        late.action(Action::ForgetSetup, now);
        late.tick(now + DISK_ANSWERS_WITHIN);
        late
    };
    let mut late_at_start = late();
    late_at_start.action(Action::LeaveSettings, now);
    let relay = setup_for("relay.example.org:8443", false);
    let beside = started_with(language, false, &relay, Source::BesideProgram);
    let not_watched = Start {
        watch_frames: false,
        ..at_start(language, false)
    };
    let mut screens = vec![
        ("Setup", setting_up(language)),
        ("Setup, replacing", replacing(language)),
        ("Setup, the disk is asked", storing),
        ("Setup, the disk is late", storing_late),
        ("Settings", at_settings(started(language, false))),
        ("Settings, beside", at_settings(beside)),
        ("Settings, the disk is asked", forgetting),
        ("Settings, the disk is late", late()),
        (
            "Settings, frames not watched",
            at_settings(App::new(not_watched, now)),
        ),
        ("Start", started(language, false)),
        ("Start, the disk is late", late_at_start),
        ("Start, no relay", without_a_relay(language)),
        ("Start, an unusable file", with_an_unusable_file(language)),
        ("Start, elevated", started(language, true)),
        ("Start, can be restarted", can_restart(language)),
        ("Start, being restarted", restarting(language)),
        ("Start, not restarted", not_restarted(language, DENIED)),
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
        ("Live, with rows", with_rows(language)),
        ("Live, something new", news),
        ("Live, output above", output_above(language)),
        ("Live, disconnecting", disconnecting),
        ("Live, elevated", live_elevated(language, "/logs")),
        ("Closing", closing(language)),
        ("Ended", ended(language, "anna")),
        ("Ended, elevated", ended_elevated(language, "/logs")),
        ("Ended, the driver failed", failed),
        ("Ended, not closed in time", overdue),
        ("Ended, the relay refused", refused_by_the_relay(language)),
        ("Already open", App::already_open(language)),
    ];
    screens.extend(with_a_session_in_each_state(language));
    screens.extend(the_helpers_relay(language));
    screens.extend(a_session_of_the_helper(language));
    screens.extend(command_line(language));
    screens
}

/// For a relay that nobody calls.
pub(crate) fn setup() -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse("wss://relay.example").unwrap(),
        access_token: None,
    }
}

/// Hosts whose start goes on until the test ends it, and that never come to be.
pub(crate) struct NeverStarted(pub(crate) oneshot::Receiver<()>);

/// What such a host would say.
pub(crate) struct Silence;

impl Events for Silence {
    async fn next_event(&mut self) -> Option<HostEvent> {
        None
    }
}

impl Hosts for NeverStarted {
    type Events = Silence;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, Silence), HostError> {
        let _ = (&mut self.0).await;
        Err(HostError::Randomness)
    }
}

/// A host of the host core to which no helper ever comes, and what the test has it
/// say. Its own events are taken and not passed on.
pub(crate) struct Script {
    says: mpsc::UnboundedSender<Option<HostEvent>>,
    started: oneshot::Receiver<HostHandle>,
    _files: TempDir,
}

impl Script {
    /// The host, once it is started.
    pub(crate) async fn host(&mut self) -> HostHandle {
        (&mut self.started).await.expect("a host is started")
    }

    /// A helper asks to be let in.
    pub(crate) fn asks(&self) {
        self.says(HostEvent::ApprovalRequested {
            label: "anna".to_owned(),
            device: DeviceKeyFingerprint([7; 32]),
            elevated: false,
        });
    }

    /// A session in which the helper has a command run.
    pub(crate) fn runs_a_command(&self) {
        self.asks();
        self.says(HostEvent::SessionActive { audit_log: None });
        self.says(HostEvent::CommandStarted {
            seq: 1,
            shell: Shell::Sh,
            text: "ls".to_owned(),
        });
    }

    /// The task of the driver panics over what the host says next, without a word on
    /// the output of the test.
    pub(crate) fn fails_the_driver(&self) {
        assert!(self.says.send(None).is_ok(), "the host is over");
    }

    fn says(&self, event: HostEvent) {
        assert!(self.says.send(Some(event)).is_ok(), "the host is over");
    }
}

/// Starts the host of a [`Script`], once.
pub(crate) struct Scripted {
    config: HostConfig,
    said: Option<mpsc::UnboundedReceiver<Option<HostEvent>>>,
    started: Option<oneshot::Sender<HostHandle>>,
}

pub(crate) fn scripted_host() -> (Script, Scripted) {
    let files = tempfile::tempdir().unwrap();
    let (says, said) = mpsc::unbounded_channel();
    let (starts, started) = oneshot::channel();
    let config = HostConfig {
        relay: setup().relay,
        access_token: None,
        audit_dir: files.path().join("logs"),
        command_files: Some(files.path().join("command_files")),
    };
    let script = Script {
        says,
        started,
        _files: files,
    };
    let hosts = Scripted {
        config,
        said: Some(said),
        started: Some(starts),
    };
    (script, hosts)
}

struct NobodyComes;

impl Connector for NobodyComes {
    type Stream = DuplexStream;

    async fn next(&mut self) -> Result<DuplexStream, ConnectorError> {
        std::future::pending().await
    }
}

/// Over once the host is closed and the test has dropped its [`Script`].
pub(crate) struct ScriptedEvents {
    /// None is a panic.
    said: mpsc::UnboundedReceiver<Option<HostEvent>>,
    host: HostEvents,
    host_is_closed: bool,
}

impl Events for ScriptedEvents {
    async fn next_event(&mut self) -> Option<HostEvent> {
        loop {
            tokio::select! {
                biased;
                Some(event) = self.said.recv() => match event {
                    Some(event) => return Some(event),
                    None => std::panic::resume_unwind(Box::new("in a test")),
                },
                event = self.host.recv(), if !self.host_is_closed => {
                    self.host_is_closed = event.is_none();
                }
                else => return None,
            }
        }
    }
}

impl Hosts for Scripted {
    type Events = ScriptedEvents;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, ScriptedEvents), HostError> {
        let (said, started) = (self.said.take().unwrap(), self.started.take().unwrap());
        let config = HostConfig {
            relay: self.config.relay.clone(),
            access_token: None,
            audit_dir: self.config.audit_dir.clone(),
            command_files: self.config.command_files.clone(),
        };
        let (handle, host) = Host::start_with(config, NobodyComes).await?;
        let _ = started.send(handle.clone());
        let events = ScriptedEvents {
            said,
            host,
            host_is_closed: false,
        };
        Ok((handle, events))
    }
}
