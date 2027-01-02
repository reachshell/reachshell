//! The setup text and the settings: what the model takes, what it keeps of it, and
//! that a relay never changes under a host.

use std::time::{Duration, Instant};

use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::setup::RelaySetup;

use super::tests::{
    at_end, at_start, invite_ready, nothing, offer, on_every_screen, opens_settings, start,
};
use super::*;
use crate::screen::{Problem, SettingsFile, SettingsScreen, Source, relay_of};

const TOKEN: &str = "a-token-of-a-test";

fn setup(host: &str) -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse(&format!("wss://{host}/path")).unwrap(),
        access_token: Some(AccessToken::parse(TOKEN).unwrap()),
    }
}

fn text() -> String {
    setup("new.example").encode().to_string()
}

fn pasted(text: &str) -> Action {
    Action::PasteSetup(text.to_owned().into())
}

fn stored() -> Report {
    Report::SetupStored(Ok(relay_of(&setup("new.example"), Source::Stored)))
}

fn app_with(setup: SetupAtStart, now: Instant) -> App {
    App::new(Start { setup, ..start() }, now)
}

/// At Setup, by way of Start, which "Get help" leads to with this.
fn at_setup(setup: SetupAtStart, now: Instant) -> App {
    let mut app = app_with(setup, now);
    nothing(&app.action(Action::GetHelp, now));
    assert!(is_setup(&app));
    app
}

fn without_one(now: Instant) -> App {
    at_setup(SetupAtStart::Missing, now)
}

fn relay_from(source: Source) -> SetupAtStart {
    SetupAtStart::Ready(relay_of(&setup("relay.example"), source))
}

fn at_settings(now: Instant) -> App {
    let mut app = at_start(now);
    opens_settings(&mut app, now);
    app
}

fn replacing(now: Instant) -> App {
    let mut app = at_settings(now);
    nothing(&app.action(Action::ReplaceSetup, now));
    app
}

#[track_caller]
fn settings(app: &App) -> &SettingsScreen {
    match app.screen() {
        Screen::Settings(settings) => settings,
        other => panic!("not the settings: {other:?}"),
    }
}

/// A problem as it stands on a screen: the file above it, the sentence, the rows.
type Said<'a> = (Option<&'a str>, Text, Vec<&'a str>);

const BESIDE: &str = "the file beside";

/// The problems that Setup, the settings or Start names.
#[track_caller]
fn problems(app: &App) -> Vec<Said<'_>> {
    let problems = match app.screen() {
        Screen::Setup(setup) => &setup.problems,
        Screen::Settings(settings) => &settings.problems,
        Screen::Start(start) => &start.problems,
        other => panic!("none of those: {other:?}"),
    };
    problems.iter().map(said).collect()
}

fn said(problem: &Problem) -> Said<'_> {
    let file = problem.of.as_ref().map(|file| match file {
        SettingsFile::Stored(path) => path.as_str(),
        SettingsFile::BesideProgram => BESIDE,
    });
    let rows = problem.rows.iter().map(Shown::as_str).collect();
    (file, problem.sentence, rows)
}

/// The relay that Start names.
#[track_caller]
fn relay_on_start(app: &App) -> &Relay {
    match app.screen() {
        Screen::Start(StartScreen {
            relay: RelayAtStart::Ready(relay),
            ..
        }) => relay,
        other => panic!("no relay on Start: {other:?}"),
    }
}

/// Whether Start says that there is none.
fn names_no_relay(app: &App) -> bool {
    matches!(app.screen(), Screen::Start(start) if matches!(start.relay, RelayAtStart::Missing))
}

/// What Start says of a file that cannot be used.
#[track_caller]
fn problem_on_start(app: &App) -> Said<'_> {
    match app.screen() {
        Screen::Start(StartScreen {
            relay: RelayAtStart::Problem(problem),
            ..
        }) => said(problem),
        other => panic!("no problem on Start: {other:?}"),
    }
}

fn is_setup(app: &App) -> bool {
    matches!(app.screen(), Screen::Setup(setup) if !setup.replacing)
}

/// What the disk says after "Forget", with this in force from then on.
fn forgotten(setup: SetupAtStart) -> Report {
    Report::SetupForgotten {
        failed: None,
        setup,
        beside: Vec::new(),
    }
}

fn not_forgotten(why: &str, setup: SetupAtStart) -> Report {
    Report::SetupForgotten {
        failed: Some(why.to_owned()),
        setup,
        beside: Vec::new(),
    }
}

/// A settings file beside the program that is damaged.
fn damaged_beside() -> Problem {
    Problem {
        of: Some(SettingsFile::BesideProgram),
        sentence: Text::SetupDamaged,
        rows: Vec::new(),
    }
}

#[track_caller]
fn is_refused(text: &str, sentence: Text) {
    let now = Instant::now();
    for mut app in [without_one(now), replacing(now)] {
        let before = app.revision();
        nothing(&app.action(pasted(text), now));
        // No row: what was pasted is never shown again.
        assert!(matches!(app.screen(), Screen::Setup(_)));
        assert_eq!(problems(&app), [(None, sentence, vec![])]);
        assert!(app.revision() > before);
        assert_eq!(offer(&app, Control::Continue), Some(true));
        // The next one is judged by itself.
        let effects = app.action(pasted(&self::text()), now);
        assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
        assert_eq!(problems(&app), []);
    }
}

/// What there is, each with whether a host can be started with it.
fn whatever_is_stored() -> [(SetupAtStart, bool); 4] {
    [
        (relay_from(Source::Stored), true),
        (relay_from(Source::BesideProgram), true),
        (SetupAtStart::Missing, false),
        (SetupAtStart::Problem(damaged_beside()), false),
    ]
}

#[test]
fn the_app_opens_on_start_whatever_is_stored() {
    let now = Instant::now();
    for elevated in [false, true] {
        for (setup, _) in whatever_is_stored() {
            let given = format!("{setup:?}");
            let start = Start {
                setup,
                elevated,
                ..start()
            };
            let app = App::new(start, now);
            let Screen::Start(start) = app.screen() else {
                panic!("{given}: {:?}", app.screen());
            };
            let named = match &start.relay {
                RelayAtStart::Ready(relay) => format!("Ready({relay:?})"),
                RelayAtStart::Missing => "Missing".to_owned(),
                RelayAtStart::Problem(problem) => format!("Problem({problem:?})"),
            };
            assert_eq!(named, given);
            assert_eq!(problems(&app), []);
            assert_eq!(offer(&app, Control::GetHelp), Some(true));
            assert_eq!(offer(&app, Control::Settings), Some(true));
        }
    }
}

#[test]
fn get_help_without_a_relay_leads_to_setup_and_back_leads_to_start() {
    let now = Instant::now();
    let mut app = app_with(SetupAtStart::Missing, now);
    nothing(&app.action(Action::GetHelp, now));
    assert!(is_setup(&app));
    assert_eq!(app.host, HostIs::Absent);
    assert_eq!(problems(&app), []);
    assert_eq!(offer(&app, Control::Back), Some(true));
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(names_no_relay(&app));
    // From the settings it leads back to those, also without a relay.
    opens_settings(&mut app, now);
    nothing(&app.action(Action::ReplaceSetup, now));
    nothing(&app.action(Action::LeaveSettings, now));
    settings(&app);
}

/// The person presses "Get help" again, which keeps the one way to start one.
#[test]
fn an_accepted_setup_text_leads_to_start_and_starts_no_host() {
    let now = Instant::now();
    for (setup, can_start) in whatever_is_stored() {
        if can_start {
            continue;
        }
        let mut app = at_setup(setup, now);
        let effects = app.action(pasted(&text()), now);
        assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
        nothing(&app.report(stored(), now));
        assert_eq!(app.host, HostIs::Absent);
        assert_eq!(relay_on_start(&app).host_and_port.as_str(), "new.example");
        let effects = app.action(Action::GetHelp, now);
        assert!(matches!(effects[..], [Effect::StartHost, ..]));
    }
}

#[test]
fn a_stored_file_that_cannot_be_used_is_named_on_start_and_no_host_starts() {
    let now = Instant::now();
    let file = "/config/reachshell/relay_setup";
    let problem = || Problem {
        of: Some(SettingsFile::Stored(shown_line(file))),
        sentence: Text::SettingNotRead,
        rows: vec![shown_line("permission denied")],
    };
    let expected = || (Some(file), Text::SettingNotRead, vec!["permission denied"]);
    let mut app = app_with(SetupAtStart::Problem(problem()), now);
    for _ in 0..2 {
        assert_eq!(problem_on_start(&app), expected());
        nothing(&app.action(Action::GetHelp, now));
        // There it is said again, beside what is to be done.
        assert!(is_setup(&app));
        assert_eq!(problems(&app), [expected()]);
        assert_eq!(app.host, HostIs::Absent);
        nothing(&app.action(Action::LeaveSettings, now));
    }
    // There is nothing of the app's to forget.
    opens_settings(&mut app, now);
    assert_eq!(offer(&app, Control::ForgetSetup), None);
    nothing(&app.action(Action::ReplaceSetup, now));
    assert_eq!(problems(&app), [expected()]);
}

#[test]
fn a_pasted_invite_says_it_is_an_invite() {
    is_refused("rs1.AAAA", Text::SetupAnInvite);
}

#[test]
fn something_else_says_that_it_is_no_setup_text() {
    is_refused("", Text::SetupNotOne);
    is_refused("hello", Text::SetupNotOne);
}

/// The field is empty after each "Continue", so whoever presses once more hands on
/// nothing. What is said then is of the text before it.
#[test]
fn an_empty_field_takes_no_reason_away() {
    let now = Instant::now();
    let reasons = || {
        let mut invite = without_one(now);
        invite.action(pasted("rs1.AAAA"), now);
        let mut disk = replacing(now);
        disk.action(pasted(&text()), now);
        disk.report(Report::SetupStored(Err("denied".into())), now);
        let file = at_setup(SetupAtStart::Problem(damaged_beside()), now);
        [invite, disk, file]
    };
    for mut app in reasons() {
        let before = format!("{:?}", problems(&app));
        for _ in 0..2 {
            nothing(&app.action(pasted(""), now));
            assert_eq!(format!("{:?}", problems(&app)), before);
        }
        // Whatever is in the field is judged.
        nothing(&app.action(pasted(" "), now));
        assert_eq!(problems(&app), [(None, Text::SetupNotOne, vec![])]);
    }
}

#[test]
fn a_part_of_a_setup_text_says_that_it_is_damaged() {
    let mut cut = text();
    cut.pop();
    is_refused(&cut, Text::SetupDamaged);
}

#[test]
fn a_setup_text_of_a_later_version_says_so() {
    is_refused("rss9.AAAA", Text::SetupNewer);
}

#[test]
fn a_text_that_is_too_long_says_so() {
    is_refused(&"a".repeat(1025), Text::SetupTooLong);
    is_refused(&"a".repeat(1 << 20), Text::SetupTooLong);
}

/// The codec makes no text with such an address, so this one is made by hand.
#[test]
fn a_relay_that_is_not_allowed_says_so() {
    use reach_proto::setup::SetupError;
    let error = RelayUrl::parse("ws://relay.example").unwrap_err();
    let sentence = crate::settings::sentence(&SetupError::BadRelay(error));
    assert_eq!(sentence, Text::SetupBadRelay);
}

/// It is on its way to the disk, and the one who has that says when it is there.
#[test]
fn a_text_that_counts_is_stored_once_and_then_brings_start() {
    let now = Instant::now();
    for mut app in [without_one(now), replacing(now)] {
        // As a chat hands it on.
        let effects = app.action(pasted(&format!("\u{201c}{}\u{201d}\n", text())), now);
        assert!(
            matches!(&effects[..], [Effect::StoreSetup(cleaned)] if **cleaned == text()),
            "{effects:?}"
        );
        nothing(&app.action(pasted(&text()), now));
        nothing(&app.report(stored(), now));
        let relay = relay_on_start(&app);
        assert_eq!(relay.host_and_port.as_str(), "new.example");
        assert!(relay.has_token);
        assert_eq!(relay.source, Source::Stored);
        assert_eq!(offer(&app, Control::GetHelp), Some(true));
        // Also after the next look at the settings and back.
        app.action(Action::OpenSettings, now);
        let relay = settings(&app).relay.as_ref().unwrap();
        assert_eq!(relay.host_and_port.as_str(), "new.example");
        app.action(Action::LeaveSettings, now);
        assert_eq!(relay_on_start(&app).host_and_port.as_str(), "new.example");
    }
}

#[test]
fn after_acceptance_the_model_holds_no_text() {
    let now = Instant::now();
    let text = text();
    let mut app = without_one(now);
    let paste = pasted(&text);
    assert_eq!(format!("{paste:?}"), "PasteSetup(<redacted>)");
    let effects = app.action(paste, now);
    assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
    // Which place it was is in the message, and not what was said there.
    #[track_caller]
    fn is_silent(said: &str) {
        let speaks = said.contains(TOKEN) || said.contains("rss1.");
        assert!(!speaks, "the text or its token is said");
    }
    is_silent(&format!("{effects:?}"));
    is_silent(&format!("{:?} {:?}", app.screen(), app.start.setup));
    let report = stored();
    is_silent(&format!("{report:?}"));
    app.report(report, now);
    is_silent(&format!("{:?} {:?}", app.screen(), app.start.setup));
    app.action(Action::OpenSettings, now);
    is_silent(&format!("{:?}", app.screen()));
}

#[test]
fn a_store_that_fails_says_so_and_stays_on_setup() {
    let now = Instant::now();
    for (mut app, was_replacing) in [(without_one(now), false), (replacing(now), true)] {
        app.action(pasted(&text()), now);
        nothing(&app.report(Report::SetupStored(Err("no space\u{1b}[2J".into())), now));
        let expected = (None, Text::SetupNotStored, vec!["no space\u{fffd}[2J"]);
        assert_eq!(problems(&app), [expected]);
        assert!(matches!(app.screen(), Screen::Setup(s) if s.replacing == was_replacing));
        // Nothing changed: without a relay no host, and else the one before.
        assert_eq!(offer(&app, Control::GetHelp), None);
        assert_eq!(offer(&app, Control::Continue), Some(true));
        let effects = app.action(pasted(&text()), now);
        assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
        if was_replacing {
            app.report(Report::SetupStored(Err("no".into())), now);
            app.action(Action::LeaveSettings, now);
            let relay = settings(&app).relay.as_ref().unwrap();
            assert_eq!(relay.host_and_port.as_str(), "relay.example:443");
        }
    }
}

/// Between "Continue" and the answer it is not known which relay the next host
/// would use.
#[test]
fn while_it_is_being_stored_or_forgotten_nothing_else_can_be_done() {
    let now = Instant::now();
    let mut storing = replacing(now);
    storing.action(pasted(&text()), now);
    let mut forgetting = at_settings(now);
    forgetting.action(Action::ForgetSetup, now);
    for mut app in [storing, forgetting] {
        for one in app.offers() {
            let harmless = matches!(
                one.control,
                Control::LanguageSwitch | Control::CopyPath | Control::ShowLogFolder
            );
            assert_eq!(one.enabled, harmless, "{:?}", one.control);
        }
        for action in [
            pasted(&text()),
            Action::LeaveSettings,
            Action::ReplaceSetup,
            Action::ForgetSetup,
            Action::OpenSettings,
            Action::GetHelp,
        ] {
            nothing(&app.action(action, now));
        }
        // The window closes all the same.
        let effects = app.action(Action::CloseWindow, now);
        assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
    }
}

/// Of what nobody asked for nothing is believed.
#[test]
fn an_answer_that_nobody_waits_for_changes_nothing() {
    let now = Instant::now();
    let answers = || {
        [
            stored(),
            Report::SetupStored(Err("why".into())),
            forgotten(SetupAtStart::Missing),
            not_forgotten("why", SetupAtStart::Missing),
        ]
    };
    for at in 0..on_every_screen(now).len() {
        for answer in answers() {
            let mut app = on_every_screen(now).remove(at);
            let before = format!("{:?} {:?}", app.screen(), app.start.setup);
            nothing(&app.report(answer, now));
            assert_eq!(format!("{:?} {:?}", app.screen(), app.start.setup), before);
        }
    }
    // Nor of the other one.
    let mut app = replacing(now);
    app.action(pasted(&text()), now);
    nothing(&app.report(forgotten(SetupAtStart::Missing), now));
    assert_eq!(offer(&app, Control::Continue), Some(false));
}

#[test]
fn settings_are_offered_on_start_only() {
    let now = Instant::now();
    for app in on_every_screen(now) {
        let expected = matches!(app.screen(), Screen::Start(_)).then_some(true);
        assert_eq!(offer(&app, Control::Settings), expected);
    }
    // And where another setup text would help, once that host is closed.
    let mut app = at_start(now);
    app.action(Action::GetHelp, now);
    let error = ConnectorError::Unauthorized;
    app.event(HostEvent::RelayFailed { error }, now);
    assert!(matches!(app.screen(), Screen::Ended(_)));
    assert_eq!(offer(&app, Control::Settings), Some(false));
    nothing(&app.action(Action::OpenSettings, now));
    app.report(Report::HostClosed { in_time: true }, now);
    assert_eq!(offer(&app, Control::Settings), Some(true));
    app.action(Action::OpenSettings, now);
    assert!(matches!(app.screen(), Screen::Settings(_)));
    // What ended before has been left behind.
    app.action(Action::LeaveSettings, now);
    assert!(matches!(app.screen(), Screen::Start(_)));
    // Any other end has none.
    let mut app = at_end(now);
    app.report(Report::HostClosed { in_time: true }, now);
    assert_eq!(offer(&app, Control::Settings), None);
}

/// "New invite" does not name the relay. It is the one that Start named last, whatever
/// was done in between.
#[test]
fn no_host_starts_with_a_relay_that_start_has_not_named() {
    let now = Instant::now();
    let refused = |app: &mut App| {
        let error = ConnectorError::Unauthorized;
        app.event(HostEvent::RelayFailed { error }, now);
        app.report(Report::HostClosed { in_time: true }, now);
        assert_eq!(offer(app, Control::NewInvite), Some(true));
    };
    let mut app = at_start(now);
    app.action(Action::GetHelp, now);
    refused(&mut app);
    // Another text, or none and what lies beside the program then.
    let stores: [(Action, Report); 2] = [
        (pasted(&text()), stored()),
        (
            Action::ForgetSetup,
            forgotten(relay_from(Source::BesideProgram)),
        ),
    ];
    for (asks, answer) in stores {
        app.action(Action::OpenSettings, now);
        if matches!(asks, Action::PasteSetup(_)) {
            app.action(Action::ReplaceSetup, now);
        }
        app.action(asks, now);
        app.report(answer, now);
        // Only here a host can be started, and the name is that of the new one.
        let SetupAtStart::Ready(relay) = &app.start.setup else {
            panic!("no relay");
        };
        let named = relay_on_start(&app);
        assert_eq!(named.host_and_port, relay.host_and_port);
        assert_eq!(named.source, relay.source);
        let effects = app.action(Action::GetHelp, now);
        assert!(matches!(
            effects[..],
            [Effect::StartHost, Effect::Helper(HelperOrder::Polls(false))]
        ));
        refused(&mut app);
    }
}

#[test]
fn a_relay_never_changes_under_a_host() {
    let now = Instant::now();
    // Cancelled and not closed yet, and one that never closes.
    let mut app = at_start(now);
    app.action(Action::GetHelp, now);
    app.event(invite_ready(), now);
    app.action(Action::Cancel, now);
    assert_eq!(offer(&app, Control::Settings), Some(false));
    nothing(&app.action(Action::OpenSettings, now));
    assert!(matches!(app.screen(), Screen::Start(_)));
    app.report(Report::HostClosed { in_time: true }, now);
    assert_eq!(offer(&app, Control::Settings), Some(true));
    for mut app in on_every_screen(now) {
        if app.host == HostIs::Absent {
            continue;
        }
        for action in [
            pasted(&text()),
            Action::ReplaceSetup,
            Action::ForgetSetup,
            Action::OpenSettings,
        ] {
            nothing(&app.action(action, now));
        }
    }
}

#[test]
fn setup_always_offers_the_way_back_to_where_it_was_opened_from() {
    let now = Instant::now();
    let controls = |app: &App| {
        let offers = app.offers().into_iter();
        offers.map(|one| one.control).collect::<Vec<_>>()
    };
    let expected = [
        Control::LanguageSwitch,
        Control::SetupField,
        Control::PasteFromClipboard,
        Control::Back,
        Control::Continue,
    ];
    let mut app = without_one(now);
    assert_eq!(controls(&app), expected);
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(names_no_relay(&app));
    let mut app = replacing(now);
    assert_eq!(controls(&app), expected);
    app.action(Action::LeaveSettings, now);
    settings(&app);
}

#[test]
fn forget_ends_on_start_which_says_that_there_is_no_relay() {
    let now = Instant::now();
    let mut app = at_settings(now);
    let effects = app.action(Action::ForgetSetup, now);
    assert!(matches!(effects[..], [Effect::ForgetSetup]), "{effects:?}");
    settings(&app);
    nothing(&app.report(forgotten(SetupAtStart::Missing), now));
    assert!(names_no_relay(&app));
    assert_eq!(problems(&app), []);
    // It starts no host, and the next text is taken as the first was.
    nothing(&app.action(Action::GetHelp, now));
    assert!(is_setup(&app));
    app.action(pasted(&text()), now);
    app.report(stored(), now);
    assert!(matches!(app.screen(), Screen::Start(_)));
}

#[test]
fn a_setup_that_could_not_be_forgotten_stays_and_is_said() {
    let now = Instant::now();
    let mut app = at_settings(now);
    app.action(Action::ForgetSetup, now);
    nothing(&app.report(not_forgotten("denied", relay_from(Source::Stored)), now));
    assert!(settings(&app).relay.is_some());
    let expected = (None, Text::SetupNotForgotten, vec!["denied"]);
    assert_eq!(problems(&app), [expected]);
    assert_eq!(offer(&app, Control::ForgetSetup), Some(true));
    // The second time says nothing of the first.
    app.action(Action::ForgetSetup, now);
    settings(&app);
    assert_eq!(problems(&app), []);
}

/// The file beside the program names the next relay, and Start says so before a host
/// is started with it.
#[test]
fn forget_goes_on_with_the_file_beside_and_names_it() {
    let now = Instant::now();
    let mut app = at_settings(now);
    app.action(Action::ForgetSetup, now);
    let beside = relay_of(&setup("beside.example"), Source::BesideProgram);
    let open = Problem {
        of: None,
        sentence: Text::BesideCanBeChanged,
        rows: Vec::new(),
    };
    let report = Report::SetupForgotten {
        failed: None,
        setup: SetupAtStart::Ready(beside),
        beside: vec![open],
    };
    nothing(&app.report(report, now));
    let relay = relay_on_start(&app);
    assert_eq!(relay.host_and_port.as_str(), "beside.example");
    assert_eq!(relay.source.text(), Text::FromBesideProgram);
    assert_eq!(problems(&app), []);
    app.action(Action::OpenSettings, now);
    assert_eq!(offer(&app, Control::ForgetSetup), None);
    // What there is to say of the file is of the new look as well.
    let beside: Vec<_> = settings(&app).beside.iter().map(said).collect();
    assert_eq!(beside, [(None, Text::BesideCanBeChanged, vec![])]);
}

/// Who can write that file chooses a relay only as long as it is the file in force.
#[test]
fn a_stored_text_takes_back_that_others_can_change_the_relay() {
    let now = Instant::now();
    let open = |sentence| Problem {
        of: None,
        sentence,
        rows: Vec::new(),
    };
    let start = Start {
        setup: relay_from(Source::BesideProgram),
        beside: vec![open(Text::BesideCanBeRead), open(Text::BesideCanBeChanged)],
        ..start()
    };
    let mut app = App::new(start, now);
    let sentences = |app: &App| -> Vec<_> {
        let beside = settings(app).beside.iter();
        beside.map(|problem| problem.sentence).collect()
    };
    app.action(Action::OpenSettings, now);
    let both = [Text::BesideCanBeRead, Text::BesideCanBeChanged];
    assert_eq!(sentences(&app), both);
    app.action(Action::ReplaceSetup, now);
    app.action(pasted(&text()), now);
    app.report(stored(), now);
    app.action(Action::OpenSettings, now);
    assert_eq!(sentences(&app), [Text::BesideCanBeRead]);
}

#[test]
fn forget_names_a_file_beside_that_cannot_be_used() {
    let now = Instant::now();
    let mut app = at_settings(now);
    app.action(Action::ForgetSetup, now);
    let setup = SetupAtStart::Problem(damaged_beside());
    nothing(&app.report(forgotten(setup), now));
    let damaged = (Some(BESIDE), Text::SetupDamaged, vec![]);
    assert_eq!(problem_on_start(&app), damaged);
    assert_eq!(problems(&app), []);
}

/// What failed is said, and what is in force is what the disk said and not what was
/// there before.
#[test]
fn a_forget_that_fails_says_what_is_so_now() {
    let now = Instant::now();
    let failed = || (None, Text::SetupNotForgotten, vec!["denied"]);
    let after = |setup: SetupAtStart| {
        let mut app = at_settings(now);
        app.action(Action::ForgetSetup, now);
        nothing(&app.report(not_forgotten("denied", setup), now));
        app
    };
    let app = after(SetupAtStart::Missing);
    assert!(names_no_relay(&app));
    assert_eq!(problems(&app), [failed()]);
    let app = after(SetupAtStart::Problem(damaged_beside()));
    let beside = (Some(BESIDE), Text::SetupDamaged, vec![]);
    assert_eq!(problem_on_start(&app), beside);
    assert_eq!(problems(&app), [failed()]);
    let app = after(relay_from(Source::BesideProgram));
    let relay = settings(&app).relay.as_ref().unwrap();
    assert_eq!(relay.source, Source::BesideProgram);
    assert_eq!(problems(&app), [failed()]);
    assert_eq!(offer(&app, Control::ForgetSetup), None);
}

/// The disk has these ten seconds to answer. Then a person can go away from what
/// waits for it, and can start nothing that needs the answer.
#[test]
fn a_disk_that_does_not_answer_holds_nobody() {
    let begin = Instant::now();
    let mut storing = replacing(begin);
    storing.action(pasted(&text()), begin);
    let mut forgetting = at_settings(begin);
    forgetting.action(Action::ForgetSetup, begin);
    for mut app in [storing, forgetting] {
        nothing(&app.tick(begin + DISK_ANSWERS_WITHIN - Duration::from_millis(1)));
        assert_eq!(offer(&app, Control::Back), Some(false));
        let now = begin + DISK_ANSWERS_WITHIN;
        let before = app.revision();
        nothing(&app.tick(now));
        assert!(app.revision() > before, "the window would not know");
        let given = [
            pasted(&text()),
            Action::ReplaceSetup,
            Action::ForgetSetup,
            Action::GetHelp,
        ];
        let gives_none = |app: &mut App| {
            for action in given.clone() {
                nothing(&app.action(action, now));
            }
        };
        gives_none(&mut app);
        while !matches!(app.screen(), Screen::Start(_)) {
            assert_eq!(offer(&app, Control::Back), Some(true));
            nothing(&app.action(Action::LeaveSettings, now));
            gives_none(&mut app);
        }
        assert_eq!(offer(&app, Control::GetHelp), Some(false));
        assert_eq!(offer(&app, Control::Settings), Some(true));
        opens_settings(&mut app, now);
        settings(&app);
        gives_none(&mut app);
        let effects = app.action(Action::SetLanguage(Language::De), now);
        assert!(matches!(effects[..], [Effect::StoreLanguage(_)]));
        let effects = app.action(Action::CloseWindow, now);
        assert!(matches!(effects[..], [Effect::Exit]));
    }
}

/// "Get help", "Continue", "Replace setup text" and "Forget" are held back then, and
/// this says why: on each of the three screens, not before, and no longer than so.
#[test]
fn a_disk_that_is_late_is_said_until_it_answers() {
    let begin = Instant::now();
    let now = begin + DISK_ANSWERS_WITHIN;
    let late = || (None, Text::DiskIsLate, vec![]);
    let storing = || {
        let mut app = replacing(begin);
        app.action(pasted(&text()), begin);
        app
    };
    let forgetting = || {
        let mut app = at_settings(begin);
        app.action(Action::ForgetSetup, begin);
        app
    };
    let first = || {
        let mut app = without_one(begin);
        app.action(pasted(&text()), begin);
        app
    };
    for mut app in [storing(), forgetting(), first()] {
        nothing(&app.tick(now - Duration::from_millis(1)));
        assert_eq!(problems(&app), []);
        // Once, however often time passes.
        for seconds in 0..3 {
            nothing(&app.tick(now + Duration::from_secs(seconds)));
            assert_eq!(problems(&app), [late()]);
        }
    }
    // Also if the press itself comes as the time is over, and on every screen that a
    // person goes to and comes back to.
    for mut app in [storing(), forgetting()] {
        for action in [
            Action::LeaveSettings,
            Action::LeaveSettings,
            Action::OpenSettings,
            Action::LeaveSettings,
        ] {
            app.action(action, now);
            assert_eq!(problems(&app), [late()], "{:?}", app.screen());
        }
    }
    // What is said of the folder stands below it, and takes nothing of it away.
    let mut app = forgetting();
    app.tick(now);
    app.report(Report::FolderShown(Err("denied".into())), now);
    let not_shown = (None, Text::FolderNotShown, vec!["/logs", "denied"]);
    assert_eq!(problems(&app), [late(), not_shown]);
    app.report(Report::FolderShown(Ok(())), now);
    assert_eq!(problems(&app), [late()]);

    // With the answer it goes, whatever that is and wherever the person is.
    for times in 0..=2 {
        for answer in [stored(), Report::SetupStored(Err("denied".into()))] {
            let mut app = storing();
            for _ in 0..times {
                app.action(Action::LeaveSettings, now);
            }
            app.tick(now);
            assert_eq!(problems(&app), [late()]);
            app.report(answer, now);
            app.tick(now + Duration::from_secs(1));
            assert!(!problems(&app).contains(&late()), "{times}");
        }
    }
    for times in 0..=1 {
        let left = || relay_from(Source::Stored);
        for answer in [
            forgotten(SetupAtStart::Missing),
            not_forgotten("denied", left()),
        ] {
            let mut app = forgetting();
            for _ in 0..times {
                app.action(Action::LeaveSettings, now);
            }
            app.tick(now);
            assert_eq!(problems(&app), [late()]);
            app.report(answer, now);
            app.tick(now + Duration::from_secs(1));
            assert!(!problems(&app).contains(&late()), "{times}");
        }
    }
    // The end screen has a sentence of its own for what holds it back: there nothing
    // goes on with the answer.
    let mut app = storing();
    app.tick(now);
    app.driver_has_failed(now);
    assert!(matches!(app.screen(), Screen::Ended(ended)
        if ended.no_other_invite == Some(Text::NoOtherInvite)));
}

/// Wherever the person is by then.
#[test]
fn an_answer_that_comes_late_counts() {
    let begin = Instant::now();
    let now = begin + DISK_ANSWERS_WITHIN;
    // How often "Back" was pressed: on Setup or the settings, and at last on Start.
    let gone_back = |mut app: App, times: usize| {
        for _ in 0..times {
            nothing(&app.action(Action::LeaveSettings, now));
        }
        app
    };
    for times in 0..=2 {
        let storing = || {
            let mut app = replacing(begin);
            app.action(pasted(&text()), begin);
            gone_back(app, times)
        };
        let mut app = storing();
        nothing(&app.report(stored(), now));
        assert_eq!(relay_on_start(&app).host_and_port.as_str(), "new.example");
        assert_eq!(offer(&app, Control::GetHelp), Some(true));
        let mut app = storing();
        nothing(&app.report(Report::SetupStored(Err("denied".into())), now));
        let expected = (None, Text::SetupNotStored, vec!["denied"]);
        assert_eq!(problems(&app), [expected], "{times}");
        let can = [Control::Continue, Control::ReplaceSetup, Control::GetHelp][times];
        assert_eq!(offer(&app, can), Some(true));
    }
    for times in 0..=1 {
        let forgetting = || {
            let mut app = at_settings(begin);
            app.action(Action::ForgetSetup, begin);
            gone_back(app, times)
        };
        let mut app = forgetting();
        nothing(&app.report(forgotten(SetupAtStart::Missing), now));
        assert!(names_no_relay(&app));
        let mut app = forgetting();
        nothing(&app.report(not_forgotten("denied", relay_from(Source::Stored)), now));
        let expected = (None, Text::SetupNotForgotten, vec!["denied"]);
        assert_eq!(problems(&app), [expected], "{times}");
        let can = [Control::ForgetSetup, Control::GetHelp][times];
        assert_eq!(offer(&app, can), Some(true));
    }
}

#[test]
fn a_relay_has_words_for_its_token_and_its_source() {
    let now = Instant::now();
    let without = RelaySetup {
        access_token: None,
        ..setup("relay.example")
    };
    let relay = relay_of(&without, Source::Stored);
    assert_eq!(relay.access(), Text::WithoutToken);
    assert_eq!(relay.source.text(), Text::FromSetupText);
    let app = at_settings(now);
    let relay = settings(&app).relay.as_ref().unwrap();
    assert_eq!(relay.access(), Text::WithToken);
}

/// The file beside the program is not the app's to remove.
#[test]
fn only_what_was_stored_can_be_forgotten() {
    let now = Instant::now();
    for (source, expected) in [(Source::Stored, Some(true)), (Source::BesideProgram, None)] {
        let mut app = app_with(relay_from(source), now);
        app.action(Action::OpenSettings, now);
        assert_eq!(offer(&app, Control::ForgetSetup), expected);
        assert_eq!(offer(&app, Control::ReplaceSetup), Some(true));
        let forgets = app.action(Action::ForgetSetup, now);
        assert_eq!(forgets.len(), usize::from(expected.is_some()));
    }
}

#[test]
fn a_stored_problem_names_file_and_reason_on_rows_of_their_own() {
    let now = Instant::now();
    let found = crate::Found::StoredUnusable {
        file: "/config/reachshell/relay_setup".into(),
        why: crate::Unusable::Io(std::io::ErrorKind::PermissionDenied),
    };
    let file = Some("/config/reachshell/relay_setup");
    let expected = || (file, Text::SettingNotRead, vec!["permission denied"]);
    let app = app_with(found.at_start().0, now);
    assert_eq!(problem_on_start(&app), expected());
    let app = at_setup(found.at_start().0, now);
    assert_eq!(problems(&app), [expected()]);
}

#[test]
fn the_settings_name_the_relay_the_folder_and_the_version() {
    let now = Instant::now();
    let start = Start {
        beside: vec![damaged_beside()],
        log_folder: "/lo\u{202e}gs ".into(),
        version: "1.2.3",
        ..start()
    };
    let mut app = App::new(start, now);
    app.action(Action::OpenSettings, now);
    let shown = settings(&app);
    let relay = shown.relay.as_ref().unwrap();
    assert_eq!(relay.host_and_port.as_str(), "relay.example:443");
    assert!(relay.has_token && relay.source == Source::Stored);
    let beside: Vec<_> = shown.beside.iter().map(said).collect();
    assert_eq!(beside, [(Some(BESIDE), Text::SetupDamaged, vec![])]);
    // By the rule for names. The folder that is shown is the real one.
    assert_eq!(shown.log_folder.as_str(), "/lo\u{fffd}gs\u{fffd}");
    let effects = app.action(Action::ShowLogFolder, now);
    assert!(
        matches!(&effects[..], [Effect::ShowFolder(path)] if path.as_os_str() == "/lo\u{202e}gs ")
    );
    assert_eq!(settings(&app).version, "1.2.3");
    assert_eq!(problems(&app), []);
}

#[test]
fn settings_say_when_frames_are_not_watched() {
    let now = Instant::now();
    for watch_frames in [true, false] {
        let start = Start {
            watch_frames,
            ..start()
        };
        let mut app = App::new(start, now);
        app.action(Action::OpenSettings, now);
        assert_eq!(settings(&app).frames_watched, watch_frames);
    }
}

#[test]
fn a_folder_that_could_not_be_shown_is_said_in_the_settings() {
    let now = Instant::now();
    let mut app = at_settings(now);
    app.report(Report::FolderShown(Err("denied".into())), now);
    let not_shown = || (None, Text::FolderNotShown, vec!["/logs", "denied"]);
    assert_eq!(problems(&app), [not_shown()]);
    app.report(Report::FolderShown(Ok(())), now);
    assert_eq!(problems(&app), []);
    // What is said of something else stays.
    app.action(Action::ForgetSetup, now);
    app.report(not_forgotten("denied", relay_from(Source::Stored)), now);
    let not_forgotten = || (None, Text::SetupNotForgotten, vec!["denied"]);
    for _ in 0..2 {
        app.report(Report::FolderShown(Err("denied".into())), now);
        assert_eq!(problems(&app), [not_forgotten(), not_shown()]);
    }
    app.report(Report::FolderShown(Ok(())), now);
    assert_eq!(problems(&app), [not_forgotten()]);
    // Where no folder can be shown there is no button that would have to say why.
    for shows_folder in [ShowsFolder::NoProgram, ShowsFolder::Elevated] {
        let start = Start {
            shows_folder,
            ..start()
        };
        let mut app = App::new(start, now);
        app.action(Action::OpenSettings, now);
        assert_eq!(offer(&app, Control::ShowLogFolder), None);
    }
}

/// The folder is named there in any case, and "Copy path" beside it says so for as
/// long as elsewhere. Only a path that stands there as it is can be copied.
#[test]
fn the_settings_copy_the_path_of_the_folder() {
    let begin = Instant::now();
    let mut app = at_settings(begin);
    let controls = |app: &App| -> Vec<_> {
        let offers = app.offers().into_iter();
        offers.map(|one| one.control).collect()
    };
    let expected = [
        Control::LanguageSwitch,
        Control::ReplaceSetup,
        Control::ForgetSetup,
        Control::CopyPath,
        Control::ShowLogFolder,
        Control::SetUpCommandLine,
        Control::Back,
    ];
    assert_eq!(controls(&app), expected);
    assert!(!settings(&app).folder_copied);
    let effects = app.action(Action::CopyPath, begin);
    assert!(matches!(&effects[..], [Effect::CopyPath(path)] if path == "/logs"));
    assert!(settings(&app).folder_copied);
    let before = app.revision();
    app.tick(begin + COPIED_FOR);
    assert!(!settings(&app).folder_copied);
    assert!(app.revision() > before, "the window would not know");

    let start = Start {
        log_folder: "/lo\u{202e}gs".into(),
        ..start()
    };
    let mut app = App::new(start, begin);
    app.action(Action::OpenSettings, begin);
    assert_eq!(offer(&app, Control::CopyPath), None);
    nothing(&app.action(Action::CopyPath, begin));
}

/// The driver failed while the disk was being waited for: what the answer brings
/// must not take the end screen away.
#[test]
fn an_answer_after_the_driver_failed_leaves_the_end_screen() {
    let now = Instant::now();
    let mut storing = replacing(now);
    storing.action(pasted(&text()), now);
    let mut forgetting = at_settings(now);
    forgetting.action(Action::ForgetSetup, now);
    for (mut app, answer) in [
        (storing, stored()),
        (forgetting, forgotten(SetupAtStart::Missing)),
    ] {
        app.driver_has_failed(now);
        nothing(&app.report(answer, now));
        assert!(matches!(app.screen(), Screen::Ended(_)));
        assert_eq!(offer(&app, Control::NewInvite), Some(false));
    }
}
