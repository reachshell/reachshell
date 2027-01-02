//! The helper's side on Start, and the way back to it: the list of sessions, when it
//! is asked for, and that nothing of it reaches into the time of a host. Then the
//! helper's relay, which is asked before it is stored.

use std::time::{Duration, Instant};

use reach_audit::{Exit, Record, TransferResult};
use reach_client::{Checked, Ended};
use reach_host::{EndReason, SpendReason};
use reach_proto::ids::{AccessToken, HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::limits::{IPC_DISCONNECT_TIMEOUT, IPC_REQUEST_TIMEOUT, MAX_COMMAND_LEN};
use reach_proto::transfer::Direction;

use super::tests::{
    at_approval, at_end, at_invite, at_live, at_start, nothing, offer, on_every_screen,
    opens_settings, secs, start,
};
use super::*;
use crate::helping::{END_ANSWERS_WITHIN, LIST_HOLDS_PRESSES, MOST_ENTERED, agent_sentence};
use crate::screen::{
    CameFrom, CodeScreen, HelperEndedScreen, HelperRelayScreen, LogShown, PrepareScreen,
    RelayEntry, SessionEndingScreen, WorkCounts, WorkScreen, relay_of, title,
};
use crate::view::tests::draw;
use crate::{
    EndFailed, Listed, LogFound, NoSentence, PROJECT_RELAY, SessionState, StartFailed, Waited, Why,
};

const STATES: [SessionState; 4] = [
    SessionState::Pending,
    SessionState::Active,
    SessionState::Silent,
    SessionState::Elevated,
];

fn named(name: &str) -> SessionName {
    SessionName::parse(name).unwrap()
}

fn one(name: &str, state: SessionState) -> Listed {
    let name = named(name);
    Listed { name, state }
}

/// Sessions that are connected.
fn listed(names: &[&str]) -> HelperReport {
    let all = names.iter().map(|name| one(name, SessionState::Active));
    HelperReport::Listed(all.collect())
}

/// Start with these on the list, for so long that it takes presses.
fn with_sessions(names: &[&str], now: Instant) -> App {
    let mut app = at_start(now - LIST_HOLDS_PRESSES);
    nothing(&app.helper(listed(names), now - LIST_HOLDS_PRESSES));
    app
}

#[track_caller]
fn on_start(app: &App) -> &StartScreen {
    match app.screen() {
        Screen::Start(start) => start,
        other => panic!("not Start: {other:?}"),
    }
}

fn names(app: &App) -> Vec<String> {
    let rows = on_start(app).sessions.iter();
    rows.map(|row| row.name.as_str().to_owned()).collect()
}

fn is_ending(app: &App, name: &str) -> bool {
    let mut rows = on_start(app).sessions.iter();
    rows.find(|row| row.name == named(name)).unwrap().ending
}

fn shown(app: &App) -> String {
    format!("{:?}", app.screen())
}

fn helper_orders(effects: &[Effect]) -> Vec<&HelperOrder> {
    let orders = effects.iter().filter_map(|effect| match effect {
        Effect::Helper(order) => Some(order),
        _ => None,
    });
    orders.collect()
}

/// To look again, and to go on looking.
#[track_caller]
fn looks_again(effects: &[Effect]) {
    let orders = helper_orders(effects);
    assert!(
        matches!(orders[..], [HelperOrder::Polls(true), HelperOrder::List]),
        "{effects:?}"
    );
}

fn closed(in_time: bool) -> Report {
    Report::HostClosed { in_time }
}

#[test]
fn the_list_is_sorted_and_shows_thirty_two_and_counts_the_rest() {
    let now = Instant::now();
    let mut app = with_sessions(&["b-1", "a-2", "a-10", "c"], now);
    assert_eq!(names(&app), ["a-10", "a-2", "b-1", "c"]);
    assert_eq!(on_start(&app).more, 0);

    let all: Vec<String> = (0..40).map(|n| format!("s-{n:02}")).collect();
    let mut backwards: Vec<&str> = all.iter().map(String::as_str).collect();
    backwards.reverse();
    let before = app.revision();
    nothing(&app.helper(listed(&backwards), now));
    assert!(app.revision() > before, "the window would not know");
    assert_eq!(names(&app), all[..32]);
    assert_eq!(on_start(&app).more, 8);
    // Those that are only counted can be neither shown nor ended.
    let controls = |control: fn(SessionName) -> Control| {
        let offered = app.offers().into_iter().map(|one| one.control);
        let of_sessions: Vec<_> = all.iter().map(|name| control(named(name))).collect();
        offered.filter(|one| of_sessions.contains(one)).count()
    };
    assert_eq!(controls(Control::ShowSession), 32);
    assert_eq!(controls(Control::EndSession), 32);

    nothing(&app.helper(listed(&[]), now));
    assert!(names(&app).is_empty());
    assert_eq!(on_start(&app).more, 0);
    // The same again is no news.
    let before = app.revision();
    nothing(&app.helper(listed(&[]), now));
    assert_eq!(app.revision(), before);
}

/// The table of the design. `None` is a control that is not there.
#[test]
fn a_row_says_what_its_state_allows() {
    let now = Instant::now();
    let yes = Some(true);
    for (state, show, end) in [
        (SessionState::Pending, yes, yes),
        (SessionState::Active, yes, yes),
        (SessionState::Silent, None, yes),
        (SessionState::Elevated, None, None),
    ] {
        let mut app = at_start(now);
        app.helper(HelperReport::Listed(vec![one("anna-3fa9", state)]), now);
        let [row] = &on_start(&app).sessions[..] else {
            panic!("{:?}", app.screen());
        };
        assert_eq!((row.state, row.ending), (state, false));
        let name = named("anna-3fa9");
        assert_eq!(offer(&app, Control::ShowSession(name)), show, "{state:?}");
        assert_eq!(offer(&app, Control::EndSession(name)), end, "{state:?}");
    }
}

#[test]
fn a_press_on_the_list_does_nothing_for_a_second_after_its_order_changed() {
    let now = Instant::now();
    let changes: [&[&str]; 4] = [
        // One more above, one that goes, and another in its place.
        &["a", "b", "d"],
        &["d"],
        &["b", "c"],
        &["b", "d", "e"],
    ];
    for after in changes {
        let mut app = with_sessions(&["b", "d"], now);
        app.helper(listed(after), now);
        let last = after[after.len() - 1];
        let before = shown(&app);
        let too_early = now + LIST_HOLDS_PRESSES - Duration::from_millis(1);
        for at in [now, too_early] {
            for press in [Action::ShowSession, Action::EndSession] {
                nothing(&app.action(press(named(last)), at));
                assert_eq!(shown(&app), before, "{after:?}");
            }
        }
        // Nothing else waits for the list.
        opens_settings(&mut app, too_early);
        app.action(Action::LeaveSettings, too_early);
        app.action(Action::EndSession(named(last)), now + LIST_HOLDS_PRESSES);
        assert!(is_ending(&app, last), "{after:?}");
    }
}

/// The disk names the sessions in any order, and there can be more than the list
/// shows. Neither keeps anybody from ending one.
#[test]
fn a_list_that_arrives_in_another_order_holds_no_press() {
    let now = Instant::now();
    let all: Vec<String> = (0..40).map(|n| format!("s-{n:02}")).collect();
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    let mut app = with_sessions(&all, now);
    for round in 1..8 {
        let mut shuffled = all.clone();
        shuffled.rotate_left(round * 5);
        shuffled.swap(0, round);
        app.helper(listed(&shuffled), now);
        let pressed = all[round];
        app.action(Action::EndSession(named(pressed)), now);
        assert!(is_ending(&app, pressed), "round {round}");
    }
    // Nor does another state, nor a session that comes or goes where nobody sees it.
    let states = all.iter().map(|name| one(name, SessionState::Silent));
    app.helper(HelperReport::Listed(states.collect()), now);
    app.action(Action::EndSession(named("s-20")), now);
    assert!(is_ending(&app, "s-20"));
    app.helper(listed(&all[..36]), now);
    app.action(Action::EndSession(named("s-21")), now);
    assert!(is_ending(&app, "s-21"));
}

#[test]
fn ending_a_session_on_start_stays_on_start_and_marks_the_row() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna", "bert"], now);
    let before = app.revision();
    let effects = app.action(Action::EndSession(named("anna")), now);
    assert_eq!(told_to_end(&effects), ["anna"]);
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert!(app.revision() > before, "the window would not know");
    assert_eq!(names(&app), ["anna", "bert"]);
    assert!(is_ending(&app, "anna") && !is_ending(&app, "bert"));
    // Once is enough. The other one can still be ended.
    let end = |name| Control::EndSession(named(name));
    assert_eq!(offer(&app, end("anna")), Some(false));
    assert_eq!(offer(&app, end("bert")), Some(true));
    // It stays marked while it is listed, also after a look at the settings.
    app.helper(listed(&["bert", "anna"]), now);
    opens_settings(&mut app, now);
    app.action(Action::LeaveSettings, now);
    assert!(is_ending(&app, "anna"));
    // What is not listed is no session that could be ended.
    let before = shown(&app);
    nothing(&app.action(Action::EndSession(named("carl")), now));
    assert_eq!(shown(&app), before);
    // Gone, and one that is called the same afterwards is another one.
    app.helper(listed(&["bert"]), now);
    assert_eq!(names(&app), ["bert"]);
    app.helper(listed(&["anna", "bert"]), now);
    assert!(!is_ending(&app, "anna"));
}

#[test]
fn an_elevated_app_lists_and_ends_sessions_and_offers_neither_give_help_nor_show() {
    let now = Instant::now();
    for elevated in [false, true] {
        let begin = now - LIST_HOLDS_PRESSES;
        let mut app = App::new(
            Start {
                elevated,
                ..start()
            },
            begin,
        );
        let all = ["a", "b", "c", "d"].into_iter().zip(STATES);
        let all = all.map(|(name, state)| one(name, state)).collect();
        app.helper(HelperReport::Listed(all), begin);
        assert_eq!(names(&app).len(), 4);
        let give_help = (!elevated).then_some(true);
        assert_eq!(offer(&app, Control::GiveHelp), give_help);
        let expected = if elevated {
            GiveHelp::Elevated
        } else {
            GiveHelp::Offered
        };
        assert_eq!(on_start(&app).give_help, expected);
        let show = offer(&app, Control::ShowSession(named("a")));
        assert_eq!(show, give_help);
        app.action(Action::EndSession(named("a")), now);
        assert!(is_ending(&app, "a"));
    }
}

/// What stands above the list moves it as another order does. The press was meant for the
/// row that was there.
#[test]
fn what_comes_or_goes_above_the_list_holds_the_press_on_it() {
    let now = Instant::now();
    let fails = || Report::Elevation(Elevation::Failed("denied".to_owned()));
    #[track_caller]
    fn is_held(mut app: App, moved: Instant) {
        let ends = || Action::EndSession(named("bert"));
        let just_before = LIST_HOLDS_PRESSES.checked_sub(Duration::from_millis(1));
        for at in [moved, moved + just_before.unwrap()] {
            nothing(&app.action(ends(), at));
            assert!(!is_ending(&app, "bert"));
        }
        app.action(ends(), moved + LIST_HOLDS_PRESSES);
        assert!(is_ending(&app, "bert"));
    }
    let restarting = || {
        let begin = now - LIST_HOLDS_PRESSES;
        let can = Start {
            can_elevate: true,
            ..start()
        };
        let mut app = App::new(can, begin);
        nothing(&app.helper(listed(&["anna", "bert"]), begin));
        app.action(Action::RestartElevated, now);
        app
    };
    // A sentence comes, and goes with the next try.
    let mut app = restarting();
    nothing(&app.report(fails(), now));
    assert_eq!(on_start(&app).problems.len(), 1);
    is_held(app, now);
    let mut app = restarting();
    nothing(&app.report(fails(), now));
    let later = now + LIST_HOLDS_PRESSES * 2;
    app.action(Action::RestartElevated, later);
    nothing(&app.report(Report::Elevation(Elevation::Refused), later));
    assert_eq!(on_start(&app).problems.len(), 0);
    is_held(app, later);
    // The disk is late, which the time alone brings.
    let mut app = with_sessions(&["anna", "bert"], now);
    opens_settings(&mut app, now);
    app.action(Action::ForgetSetup, now);
    let late = now + DISK_ANSWERS_WITHIN;
    app.screen = app.first_screen();
    nothing(&app.tick(late));
    assert_eq!(on_start(&app).problems.len(), 1);
    is_held(app, late);
    // Another language has other lines.
    let mut app = with_sessions(&["anna", "bert"], now);
    app.action(Action::SetLanguage(Language::De), now);
    is_held(app, now);
}

/// Its name can need another number of lines.
#[test]
fn another_relay_on_start_moves_the_rows() {
    let app = with_sessions(&["anna"], Instant::now());
    let before = on_start(&app).clone();
    assert!(before.keeps_the_rows_of(&before));
    let mut after = before.clone();
    after.relay = RelayAtStart::Missing;
    assert!(!after.keeps_the_rows_of(&before));
}

/// The line that counts the rest stands below the rows. Without it a list that was
/// scrolled to its end is shorter, and comes down.
#[test]
fn the_count_of_the_rest_holds_the_press_when_it_comes_or_goes() {
    let now = Instant::now();
    let all: Vec<String> = (0..34).map(|n| format!("anna-{n:02}")).collect();
    let first = |count: usize| {
        let names: Vec<&str> = all[..count].iter().map(String::as_str).collect();
        listed(&names)
    };
    let begin = now - LIST_HOLDS_PRESSES;
    for (before, after, is_held) in [(33, 32, true), (32, 33, true), (34, 33, false)] {
        let mut app = at_start(begin);
        nothing(&app.helper(first(before), begin));
        nothing(&app.helper(first(after), now));
        app.action(Action::EndSession(named("anna-31")), now);
        assert_eq!(is_ending(&app, "anna-31"), !is_held, "{before} {after}");
    }
}

/// Nothing moves then, and a way out takes every press.
#[test]
fn a_list_and_surroundings_that_stay_hold_no_press() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna", "bert", "carl"], now);
    nothing(&app.helper(listed(&["carl", "anna", "bert"]), now));
    nothing(&app.tick(now));
    nothing(&app.report(Report::Elevation(Elevation::Refused), now));
    // Another state changes what a row says, and not where it is.
    let all = [
        one("anna", SessionState::Silent),
        one("bert", SessionState::Active),
        one("carl", SessionState::Pending),
    ];
    nothing(&app.helper(HelperReport::Listed(all.to_vec()), now));
    for name in ["anna", "bert", "carl"] {
        app.action(Action::EndSession(named(name)), now);
        assert!(is_ending(&app, name), "{name}");
    }
    // What is said elsewhere stands on a Start that comes after it from the first.
    let mut app = with_sessions(&["anna"], now);
    opens_settings(&mut app, now);
    app.action(Action::ForgetSetup, now);
    let late = now + DISK_ANSWERS_WITHIN;
    nothing(&app.tick(late));
    nothing(&app.action(Action::LeaveSettings, late));
    assert_eq!(on_start(&app).problems.len(), 1);
    app.action(Action::EndSession(named("anna")), late);
    assert!(is_ending(&app, "anna"));
}

/// From "Get help" to the host's being closed, whatever screen that is.
#[test]
fn while_there_is_a_host_helper_actions_and_reports_change_no_screen() {
    let now = Instant::now();
    let presses = || {
        [
            Action::GiveHelp,
            Action::ShowSession(named("anna")),
            Action::EndSession(named("anna")),
            Action::BackToStart,
        ]
    };
    let mut cancelled = with_sessions(&["anna"], now);
    cancelled.action(Action::GetHelp, now);
    cancelled.action(Action::Cancel, now);
    assert_eq!(names(&cancelled), ["anna"]);
    for control in [
        Control::GiveHelp,
        Control::ShowSession(named("anna")),
        Control::EndSession(named("anna")),
    ] {
        assert_eq!(offer(&cancelled, control), Some(false), "{control:?}");
    }
    let mut apps = on_every_screen(now);
    apps.retain(|app| app.host != HostIs::Absent);
    assert!(apps.len() > 5);
    apps.push(cancelled);
    for mut app in apps {
        let (before, offers) = (shown(&app), app.offers());
        for press in presses() {
            nothing(&app.action(press, now));
        }
        nothing(&app.helper(listed(&["bert", "carl"]), now));
        for press in presses() {
            nothing(&app.action(press, now));
        }
        assert_eq!(shown(&app), before);
        assert_eq!(app.offers(), offers);
    }
    // What was heard meanwhile is there once the host is gone.
    let mut app = at_end(now);
    nothing(&app.helper(listed(&["bert"]), now));
    app.report(closed(true), now);
    app.action(Action::BackToStart, now);
    assert_eq!(names(&app), ["bert"]);
}

/// A list that changed behind a host comes into sight all at once.
#[test]
fn a_row_that_moves_when_the_host_is_gone_holds_the_press_too() {
    let now = Instant::now();
    let mut app = with_sessions(&["bert"], now);
    app.action(Action::GetHelp, now);
    app.action(Action::Cancel, now);
    app.helper(listed(&["anna", "bert"]), now);
    assert_eq!(names(&app), ["bert"]);
    let later = now + LIST_HOLDS_PRESSES * 5;
    app.report(closed(true), later);
    assert_eq!(names(&app), ["anna", "bert"]);
    app.action(Action::EndSession(named("anna")), later);
    assert!(!is_ending(&app, "anna"));
    app.action(
        Action::EndSession(named("anna")),
        later + LIST_HOLDS_PRESSES,
    );
    assert!(is_ending(&app, "anna"));
}

#[test]
fn back_on_start_the_list_is_asked_for_afresh() {
    let now = Instant::now();
    let mut app = at_end(now);
    // The host is gone, and the screen is not Start yet.
    nothing(&app.report(closed(true), now));
    let effects = app.action(Action::BackToStart, now);
    looks_again(&effects);
    assert_eq!(effects.len(), 2);
    assert!(matches!(app.screen(), Screen::Start(_)));
    // Once: from there on the one who was told looks by itself.
    opens_settings(&mut app, now);
    nothing(&app.action(Action::LeaveSettings, now));
    nothing(&app.tick(now));
    // And again after the next host.
    let effects = app.action(Action::GetHelp, now);
    assert!(
        matches!(helper_orders(&effects)[..], [HelperOrder::Polls(false)]),
        "{effects:?}"
    );
    nothing(&app.report(Report::StartFailed(HostError::Randomness), now));
    looks_again(&app.action(Action::BackToStart, now));
}

/// Both have to hold, whichever comes last.
#[test]
fn polling_waits_for_start_and_for_the_host_to_be_gone() {
    let now = Instant::now();
    // Start first: "Cancel" shows it while the host is still closing.
    let mut app = at_invite(now);
    let effects = app.action(Action::Cancel, now);
    assert!(matches!(app.screen(), Screen::Start(_)));
    assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
    nothing(&app.tick(now));
    looks_again(&app.report(closed(true), now));
    // The host first. The settings are on the way.
    let mut app = at_start(now);
    app.action(Action::GetHelp, now);
    let error = ConnectorError::Unauthorized;
    nothing(&app.event(HostEvent::RelayFailed { error }, now));
    nothing(&app.report(closed(true), now));
    opens_settings(&mut app, now);
    looks_again(&app.action(Action::LeaveSettings, now));
    // One that may still be there is not gone.
    let mut app = at_invite(now);
    app.action(Action::Cancel, now);
    nothing(&app.report(closed(false), now));
    nothing(&app.report(closed(true), now));
    looks_again(&app.action(Action::BackToStart, now));
}

#[test]
fn back_to_start_is_there_and_disabled_until_the_host_is_closed() {
    let now = Instant::now();
    #[track_caller]
    fn leads_nowhere(app: &mut App, now: Instant) {
        assert!(matches!(app.screen(), Screen::Ended(_)));
        assert_eq!(offer(app, Control::BackToStart), Some(false));
        nothing(&app.action(Action::BackToStart, now));
        assert!(matches!(app.screen(), Screen::Ended(_)));
    }
    // It said its last word, and is not closed.
    let mut over = at_end(now);
    leads_nowhere(&mut over, now);
    // It was told to end.
    let mut ending = at_live(now);
    ending.action(Action::Disconnect, now);
    let reason = SpendReason::SessionEnded;
    ending.event(HostEvent::InviteSpent { reason }, now);
    assert_eq!(ending.host, HostIs::Ending);
    leads_nowhere(&mut ending, now);
    // The window did not draw, and the end screen came before any word.
    let mut early = at_approval(now);
    early.window_is_full(now);
    assert!(early.end_shown_early);
    leads_nowhere(&mut early, now);
    // It did not close in time, and may still be there.
    let mut overdue = at_live(now);
    overdue.action(Action::Disconnect, now);
    overdue.report(closed(false), now);
    leads_nowhere(&mut overdue, now);
    for mut app in [over, ending, early, overdue] {
        app.report(closed(true), now);
        assert_eq!(offer(&app, Control::BackToStart), Some(true));
        app.action(Action::BackToStart, now);
        assert!(matches!(app.screen(), Screen::Start(_)));
        assert_eq!(offer(&app, Control::GetHelp), Some(true));
    }
    // Nobody would hear of another host, also if this one is closed.
    for closes_first in [false, true] {
        let mut app = at_end(now);
        if closes_first {
            app.report(closed(true), now);
        }
        app.driver_has_failed(now);
        leads_nowhere(&mut app, now);
        app.report(closed(true), now);
        leads_nowhere(&mut app, now);
    }
}

#[test]
fn back_to_start_drops_the_rows_of_the_ended_session() {
    let now = Instant::now();
    let mut app = at_live(now);
    app.event(super::tests::started(1), now);
    assert!(app.view_mut().is_some());
    app.event(super::tests::spent(SpendReason::SessionEnded), now);
    app.report(closed(true), now);
    app.action(Action::BackToStart, now);
    assert!(app.view_mut().is_none());
}

/// The driver can fail once the person is back on Start. What was heard of the host
/// before is still true then, and there is no newer one that the screen could speak of.
#[test]
fn a_failure_after_back_to_start_does_not_deny_the_session_before() {
    let now = Instant::now();
    let mut app = at_live(now);
    app.event(super::tests::spent(SpendReason::SessionEnded), now);
    app.report(closed(true), now);
    app.action(Action::BackToStart, now);
    app.driver_has_failed(now);
    let Screen::Ended(ended) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_ne!(ended.heading, Text::NoSessionHeading);
    assert_ne!(ended.access, Some(Text::NobodyHadAccess));
    assert_eq!(ended.heading, Text::EndedHeading);
    assert_eq!(ended.access, Some(Text::NobodyHasAccess));
    assert!(ended.summary.is_some());
    // The next host is another one.
    let mut app = at_live(now);
    app.event(super::tests::spent(SpendReason::SessionEnded), now);
    app.report(closed(true), now);
    app.action(Action::BackToStart, now);
    app.action(Action::GetHelp, now);
    assert!(app.heard.session.is_none() && app.heard.label == Shown::new());
}

/// It is not cleaned where it is kept, and U+202E would turn round what stands behind
/// it.
#[test]
fn the_kept_name_of_the_helper_is_cleaned_before_the_model_has_it() {
    let with = |name: &str| {
        let helper_name = Some(name.to_owned());
        let start = Start {
            helper_name,
            ..start()
        };
        App::new(start, Instant::now()).start.helper_name
    };
    assert_eq!(with(" An\u{202e}na\u{200b} ").as_deref(), Some("Anna"));
    assert_eq!(with("\u{202e}"), None);
}

// The helper's relay.

const TOKEN: &str = "a-token-of-a-test";
const OWN: &str = "wss://own.example/path";

fn relay_setup(address: &str, token: Option<&str>) -> RelaySetup {
    RelaySetup {
        relay: RelayUrl::parse(address).unwrap(),
        access_token: token.map(|token| AccessToken::parse(token).unwrap()),
    }
}

/// The relay that the disk has, with a token.
const STORED: &str = "wss://stored.example:8443/path";

fn app_that_found(setup: SetupAtStart, now: Instant) -> App {
    App::new(Start { setup, ..start() }, now)
}

fn with_a_stored_relay(now: Instant) -> App {
    let relay = relay_of(&relay_setup(STORED, Some(TOKEN)), Source::Stored);
    app_that_found(SetupAtStart::Ready(relay), now)
}

/// At the relay of a helper who has none yet.
fn at_relay(now: Instant) -> App {
    let mut app = app_that_found(SetupAtStart::Missing, now);
    nothing(&app.action(Action::GiveHelp, now));
    entry(&app);
    app
}

/// The same with one in use, which "Change relay" leads to.
fn changing(now: Instant) -> App {
    let mut app = with_a_stored_relay(now);
    nothing(&app.action(Action::GiveHelp, now));
    app.change_relay();
    entry(&app);
    app
}

#[track_caller]
fn entry(app: &App) -> &HelperRelayScreen {
    match app.screen() {
        Screen::HelperRelay(screen) => screen,
        other => panic!("not the helper's relay: {other:?}"),
    }
}

#[track_caller]
fn prepare(app: &App) -> &PrepareScreen {
    match app.screen() {
        Screen::Prepare(screen) => screen,
        other => panic!("not Prepare: {other:?}"),
    }
}

fn continues(address: &str, token: &str) -> Action {
    Action::ContinueRelay {
        address: address.to_owned(),
        token: token.to_owned().into(),
    }
}

/// The one order for the relay to be asked.
#[track_caller]
fn check_in(effects: &[Effect]) -> (u64, &RelaySetup) {
    match effects {
        [Effect::Helper(HelperOrder::Check { number, setup })] => (*number, setup),
        other => panic!("not one check: {other:?}"),
    }
}

/// Has the relay asked, and gives the number of that.
#[track_caller]
fn asks(app: &mut App, address: &str, token: &str, now: Instant) -> u64 {
    let effects = app.action(continues(address, token), now);
    let (number, _) = check_in(&effects);
    assert_eq!(entry(app).state, RelayEntry::Checking);
    number
}

fn answer(number: u64, outcome: Checked) -> HelperReport {
    HelperReport::Checked { number, outcome }
}

const NOT_ASKED: Checked = Checked::NotAsked(Trouble::NoConnection);

fn is_stored(address: &str) -> Report {
    let relay = relay_of(&relay_setup(address, Some(TOKEN)), Source::Stored);
    Report::SetupStored(Ok(relay))
}

/// That the task lets go of what was entered under this number, and nothing else.
#[track_caller]
fn drops(effects: &[Effect], expected: u64) {
    assert!(
        matches!(effects, [Effect::Helper(HelperOrder::Drop { number })] if *number == expected),
        "{effects:?}"
    );
}

fn controls(app: &App) -> Vec<(Control, bool)> {
    let offers = app.offers().into_iter();
    offers.map(|one| (one.control, one.enabled)).collect()
}

/// The host and port of the relay in force.
fn in_force(app: &App) -> Option<&str> {
    match &app.start.setup {
        SetupAtStart::Ready(relay) => Some(relay.host_and_port.as_str()),
        SetupAtStart::Missing | SetupAtStart::Problem(_) => None,
    }
}

fn unusable() -> Problem {
    Problem {
        of: Some(crate::SettingsFile::BesideProgram),
        sentence: Text::SetupDamaged,
        rows: Vec::new(),
    }
}

/// An order of the disk that it has not answered in time, given in the settings.
fn with_a_late_command_line(setup: SetupAtStart, now: Instant) -> App {
    let begin = now - DISK_ANSWERS_WITHIN;
    let mut app = app_that_found(setup, begin);
    opens_settings(&mut app, begin);
    app.action(Action::SetUpCommandLine, begin);
    app.action(Action::ConfirmSetUp, begin);
    // From the panel, and from the settings.
    app.action(Action::Cancel, now);
    app.action(Action::LeaveSettings, now);
    assert!(app.asked.is_some());
    app
}

#[test]
fn give_help_leads_to_the_relay_without_one_and_straight_on_with_one() {
    let now = Instant::now();
    let mut app = at_relay(now);
    assert!(entry(&app).problems.is_empty());
    assert_eq!(entry(&app).came_from, CameFrom::Start);
    nothing(&app.action(Action::LeaveSettings, now));
    on_start(&app);
    // A file that cannot be used is said again, beside what is to be done.
    let mut app = app_that_found(SetupAtStart::Problem(unusable()), now);
    nothing(&app.action(Action::GiveHelp, now));
    assert_eq!(entry(&app).problems, [unusable()]);

    let mut app = with_a_stored_relay(now);
    let before = app.revision();
    nothing(&app.action(Action::GiveHelp, now));
    assert!(app.revision() > before, "the window would not know");
    // Nobody entered this one here, so nothing is said of a check.
    assert_eq!(prepare(&app).checked, None);
    // Its command-line program is missing, and the rest can be used.
    let disabled = |(_, enabled): &(Control, bool)| !enabled;
    let disabled: Vec<_> = controls(&app).into_iter().filter(disabled).collect();
    assert_eq!(disabled, [(Control::Connect, false)]);
    nothing(&app.action(Action::LeaveSettings, now));
    on_start(&app);
    // From "Change relay" the way back leads there, and to Start if there is no relay
    // any more.
    let mut app = changing(now);
    assert_eq!(entry(&app).came_from, CameFrom::Prepare);
    nothing(&app.action(Action::LeaveSettings, now));
    prepare(&app);
    let mut app = changing(now);
    app.start.setup = SetupAtStart::Missing;
    nothing(&app.action(Action::LeaveSettings, now));
    on_start(&app);
}

#[test]
fn the_address_field_starts_with_the_projects_relay_and_the_token_field_empty() {
    let now = Instant::now();
    let empty = RelayEntry::Entering { wrong: None };
    let app = at_relay(now);
    assert_eq!(entry(&app).address, PROJECT_RELAY);
    assert_eq!(entry(&app).state, empty);
    // The whole address in use. That a token is stored is not said, nor how long it is.
    let app = changing(now);
    assert_eq!(entry(&app).address, STORED);
    assert_eq!(entry(&app).state, empty);
    assert!(!shown(&app).contains(TOKEN) && !shown(&app).contains("token"));
    assert_eq!(
        controls(&app),
        [
            Control::LanguageSwitch,
            Control::RelayAddress,
            Control::TokenField,
            Control::PasteToken,
            Control::UseSetupText,
            Control::Back,
            Control::Continue,
        ]
        .map(|control| (control, true))
    );
}

/// The table under "Checking the relay".
#[test]
fn each_answer_of_the_check_gives_its_sentence() {
    let now = Instant::now();
    let not_asked = |trouble, text| {
        let state = RelayEntry::NotAsked(text);
        (Checked::NotAsked(trouble), TOKEN, state)
    };
    let refused = |outcome, token, text| (outcome, token, RelayEntry::Refused(text));
    for (outcome, token, expected) in [
        refused(Checked::Unauthorized, TOKEN, Text::CheckTokenRefused),
        refused(Checked::Unauthorized, "", Text::RelayNeedsToken),
        refused(
            Checked::CertificateNotTrusted,
            TOKEN,
            Text::CheckCertificateNotTrusted,
        ),
        refused(Checked::NotARelay, TOKEN, Text::CheckNotARelay),
        not_asked(Trouble::NameNotFound, Text::TroubleNameNotFound),
        not_asked(Trouble::NoConnection, Text::TroubleNoConnection),
        not_asked(Trouble::NoAnswer, Text::CheckNoAnswer),
        not_asked(Trouble::TooManyConnections, Text::TroubleTooManyConnections),
        not_asked(Trouble::Other, Text::TroubleOther),
    ] {
        let mut app = at_relay(now);
        let number = asks(&mut app, OWN, token, now);
        let before = app.revision();
        nothing(&app.helper(answer(number, outcome), now));
        assert!(app.revision() > before, "the window would not know");
        assert_eq!(entry(&app).state, expected, "{outcome:?}");
        // What was entered is there, but for the token.
        assert_eq!(entry(&app).address, OWN);
        assert!(!app.waits_for_the_store());
    }
    // The first row of it.
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    nothing(&app.helper(answer(number, Checked::Registered), now));
    assert!(app.waits_for_the_store());
}

#[test]
fn a_refused_token_is_not_stored_and_offers_no_way_around() {
    let now = Instant::now();
    for outcome in [
        Checked::Unauthorized,
        Checked::CertificateNotTrusted,
        Checked::NotARelay,
        // The function that asks gives neither of these. If it did, something answered.
        Checked::NotAsked(Trouble::CertificateNotTrusted),
        Checked::NotAsked(Trouble::NotARelay),
    ] {
        let mut app = at_relay(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        app.helper(answer(number, outcome), now);
        assert!(matches!(entry(&app).state, RelayEntry::Refused(_)));
        for control in [Control::StoreAnyway, Control::TryAgain] {
            assert_eq!(offer(&app, control), None, "{outcome:?}");
        }
        let before = shown(&app);
        nothing(&app.action(Action::StoreAnyway, now));
        nothing(&app.action(Action::TryAgain, now));
        assert_eq!(shown(&app), before);
        assert!(app.asked.is_none() && !app.waits_for_the_store());
        // The next one is asked for by itself, under another number.
        assert_ne!(asks(&mut app, OWN, "another-token", now), number);
    }
}

#[test]
fn a_right_check_waits_for_the_disk_and_leads_to_prepare() {
    let now = Instant::now();
    let registered = |app: &mut App| {
        let number = asks(app, OWN, TOKEN, now);
        nothing(&app.helper(answer(number, Checked::Registered), now));
        assert!(app.waits_for_the_store());
    };
    for mut app in [at_relay(now), changing(now)] {
        registered(&mut app);
        // It is with the disk, and cannot be taken back.
        assert_eq!(offer(&app, Control::Cancel), Some(false));
        nothing(&app.report(is_stored(OWN), now));
        assert_eq!(prepare(&app).checked, Some(true));
        assert_eq!(in_force(&app), Some("own.example"));
        assert_eq!(app.host, HostIs::Absent);
        // That is known for as long as the app runs and this relay is in force.
        app.action(Action::LeaveSettings, now);
        app.action(Action::GiveHelp, now);
        assert_eq!(prepare(&app).checked, Some(true));
        app.action(Action::LeaveSettings, now);
        opens_settings(&mut app, now);
        app.action(Action::ReplaceSetup, now);
        let other = relay_setup(STORED, Some(TOKEN)).encode();
        app.action(Action::PasteSetup(other), now);
        app.report(is_stored(STORED), now);
        app.action(Action::GiveHelp, now);
        assert_eq!(prepare(&app).checked, None);
    }
    // Nor of the file beside the program, which is in force after "Forget".
    let mut app = at_relay(now);
    registered(&mut app);
    app.report(is_stored(OWN), now);
    app.action(Action::LeaveSettings, now);
    opens_settings(&mut app, now);
    app.action(Action::ForgetSetup, now);
    let beside = relay_of(&relay_setup(STORED, None), Source::BesideProgram);
    let forgotten = Report::SetupForgotten {
        failed: None,
        setup: SetupAtStart::Ready(beside),
        beside: Vec::new(),
    };
    app.report(forgotten, now);
    app.action(Action::GiveHelp, now);
    assert_eq!(prepare(&app).checked, None);

    // A late disk is said, and waited for.
    let late = now + DISK_ANSWERS_WITHIN;
    let mut app = at_relay(now);
    registered(&mut app);
    nothing(&app.tick(late));
    let said = |app: &App| -> Vec<_> {
        let problems = entry(app).problems.iter();
        problems.map(|problem| problem.sentence).collect()
    };
    assert_eq!(said(&app), [Text::DiskIsLate]);
    nothing(&app.report(is_stored(OWN), late));
    assert_eq!(prepare(&app).checked, Some(true));

    // What the system said is foreign text.
    let mut app = at_relay(now);
    registered(&mut app);
    nothing(&app.report(Report::SetupStored(Err("no space\u{1b}[2J".into())), now));
    let reason = shown_line("no space\u{1b}[2J");
    assert_eq!(entry(&app).state, RelayEntry::NotStored(reason));
    assert_eq!(in_force(&app), None);
    assert_eq!(offer(&app, Control::StoreAnyway), None);
    registered(&mut app);
}

/// A store cannot be taken back. So nobody leaves it, however late the disk is, and its
/// answer is said where they are.
#[test]
fn no_press_leaves_a_store_that_is_out() {
    let now = Instant::now();
    let late = now + DISK_ANSWERS_WITHIN;
    let checked = || {
        let mut app = changing(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        nothing(&app.helper(answer(number, Checked::Registered), now));
        app
    };
    let unchecked = || {
        let mut app = changing(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        nothing(&app.helper(answer(number, NOT_ASKED), now));
        app.action(Action::StoreAnyway, now);
        app
    };
    for (mut app, was_checked) in [(checked(), true), (unchecked(), false)] {
        nothing(&app.tick(late));
        assert_eq!(entry(&app).problems[0].sentence, Text::DiskIsLate);
        let before = shown(&app);
        for press in [
            Action::Cancel,
            Action::LeaveSettings,
            continues(STORED, TOKEN),
            Action::RelayAddressIs(STORED.to_owned()),
            Action::UseSetupText,
            Action::TryAgain,
            Action::StoreAnyway,
        ] {
            nothing(&app.action(press, late));
            assert_eq!(shown(&app), before);
        }
        for (control, enabled) in controls(&app) {
            assert_eq!(enabled, control == Control::LanguageSwitch, "{control:?}");
        }
        nothing(&app.report(is_stored(OWN), late));
        assert_eq!(prepare(&app).checked, Some(was_checked));
        assert_eq!(in_force(&app), Some("own.example"));
    }
    for (mut app, mut closes) in [(checked(), checked()), (unchecked(), unchecked())] {
        nothing(&app.tick(late));
        nothing(&app.report(Report::SetupStored(Err("full".into())), late));
        assert_eq!(entry(&app).state, RelayEntry::NotStored(shown_line("full")));
        assert!(entry(&app).problems.is_empty());
        assert_eq!(in_force(&app), Some("stored.example:8443"));
        assert_eq!(offer(&app, Control::Back), Some(true));
        // Nor does the end of the app give anything back to be entered.
        let before = shown(&closes);
        let effects = closes.action(Action::CloseWindow, now);
        assert!(matches!(effects[..], [Effect::Exit]));
        assert_eq!(shown(&closes), before);
    }
}

#[test]
fn a_store_waits_for_another_order_of_the_disk() {
    let now = Instant::now();
    // The command line, and "Forget", each of which the person left when it was late.
    let command_line = || {
        let mut app = with_a_late_command_line(SetupAtStart::Missing, now);
        nothing(&app.action(Action::GiveHelp, now));
        let done = Report::CommandLineSetUp(Ok(SetUp::Done));
        (app, done)
    };
    let forget = || {
        let begin = now - DISK_ANSWERS_WITHIN;
        let mut app = with_a_stored_relay(begin);
        opens_settings(&mut app, begin);
        app.action(Action::ForgetSetup, begin);
        app.action(Action::LeaveSettings, now);
        nothing(&app.action(Action::GiveHelp, now));
        app.change_relay();
        let forgotten = Report::SetupForgotten {
            failed: None,
            setup: SetupAtStart::Missing,
            beside: Vec::new(),
        };
        (app, forgotten)
    };
    for (mut app, done) in [command_line(), forget()] {
        assert_eq!(entry(&app).problems[0].sentence, Text::DiskIsLate);
        let number = asks(&mut app, OWN, TOKEN, now);
        nothing(&app.helper(answer(number, Checked::Registered), now));
        assert!(!app.waits_for_the_store());
        assert_eq!(entry(&app).state, RelayEntry::Checking);
        let effects = app.report(done, now);
        assert!(
            matches!(&effects[..], [Effect::Helper(HelperOrder::StoreNow { number: n })] if *n == number),
            "{effects:?}"
        );
        // Of the disk that was late nothing is left.
        assert!(entry(&app).problems.is_empty());
        nothing(&app.report(is_stored(OWN), now));
        assert_eq!(prepare(&app).checked, Some(true));
    }
    // The same without a check.
    let (mut app, done) = command_line();
    let number = asks(&mut app, OWN, TOKEN, now);
    nothing(&app.helper(answer(number, NOT_ASKED), now));
    nothing(&app.action(Action::StoreAnyway, now));
    for control in [Control::StoreAnyway, Control::TryAgain, Control::Continue] {
        assert_eq!(offer(&app, control), Some(false), "{control:?}");
    }
    let effects = app.report(done, now);
    assert!(
        matches!(&effects[..], [Effect::Helper(HelperOrder::StoreUnchecked { number: n })] if *n == number),
        "{effects:?}"
    );
    nothing(&app.report(is_stored(OWN), now));
    assert_eq!(prepare(&app).checked, Some(false));
    // Whoever gives up while it waits has nothing stored.
    let (mut app, done) = command_line();
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    drops(&app.action(Action::Cancel, now), number);
    nothing(&app.report(done, now));
    assert!(app.asked.is_none());
}

#[test]
fn store_anyway_is_offered_only_if_the_relay_could_not_be_asked() {
    let now = Instant::now();
    let offered = |app: &App| {
        let both = [Control::TryAgain, Control::StoreAnyway].map(|one| offer(app, one));
        assert_eq!(both[0], both[1]);
        both[0]
    };
    let mut app = at_relay(now);
    assert_eq!(offered(&app), None);
    let number = asks(&mut app, OWN, TOKEN, now);
    assert_eq!(offered(&app), None);
    app.helper(answer(number, NOT_ASKED), now);
    assert_eq!(offered(&app), Some(true));
    // It is asked again with what the task still has.
    let effects = app.action(Action::TryAgain, now);
    assert!(
        matches!(&effects[..], [Effect::Helper(HelperOrder::Again { number: n })] if *n == number),
        "{effects:?}"
    );
    assert_eq!(entry(&app).state, RelayEntry::Checking);
    app.helper(answer(number, NOT_ASKED), now);
    let effects = app.action(Action::StoreAnyway, now);
    assert!(
        matches!(&effects[..], [Effect::Helper(HelperOrder::StoreUnchecked { number: n })] if *n == number),
        "{effects:?}"
    );
    // Once, and nothing else meanwhile.
    for (control, enabled) in controls(&app) {
        assert_eq!(enabled, control == Control::LanguageSwitch, "{control:?}");
    }
    nothing(&app.report(is_stored(OWN), now));
    assert_eq!(prepare(&app).checked, Some(false));

    // Another address or token is another relay: what was entered before is gone, and
    // with it what was offered for it. The window says of the token only that it changed.
    for address in ["wss://own.example/other", OWN] {
        let mut app = at_relay(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        app.helper(answer(number, NOT_ASKED), now);
        drops(
            &app.action(Action::RelayAddressIs(address.to_owned()), now),
            number,
        );
        assert_eq!(entry(&app).address, address);
        assert_eq!(offered(&app), None);
        nothing(&app.action(Action::StoreAnyway, now));
    }
    // So is what "Continue" refuses by itself.
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, NOT_ASKED), now);
    drops(&app.action(continues(OWN, "two words"), now), number);
    assert_eq!(offered(&app), None);
}

#[test]
fn a_failed_check_leaves_the_stored_relay() {
    let now = Instant::now();
    for outcome in [Checked::Unauthorized, Checked::NotARelay, NOT_ASKED] {
        let mut app = changing(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        nothing(&app.helper(answer(number, outcome), now));
        assert_eq!(in_force(&app), Some("stored.example:8443"));
        app.action(Action::LeaveSettings, now);
        prepare(&app);
        app.action(Action::LeaveSettings, now);
        let effects = app.action(Action::GetHelp, now);
        assert!(matches!(effects[..], [Effect::StartHost, ..]));
    }
}

#[test]
fn an_answer_after_cancel_changes_nothing() {
    let now = Instant::now();
    let every = [Checked::Registered, Checked::Unauthorized, NOT_ASKED];
    for outcome in every {
        let mut app = at_relay(now);
        let first = asks(&mut app, OWN, TOKEN, now);
        drops(&app.action(Action::Cancel, now), first);
        assert_eq!(entry(&app).state, RelayEntry::Entering { wrong: None });
        assert_eq!(entry(&app).address, OWN);
        let ignores = |app: &mut App| {
            let (before, revision) = (shown(app), app.revision());
            nothing(&app.helper(answer(first, outcome), now));
            assert_eq!((shown(app), app.revision()), (before, revision));
            assert!(app.asked.is_none() && !app.waits_for_the_store());
        };
        ignores(&mut app);
        // Nor while the next one is asked.
        let second = asks(&mut app, OWN, TOKEN, now);
        assert_ne!(first, second);
        ignores(&mut app);
        // Nor on another screen.
        drops(&app.action(Action::Cancel, now), second);
        app.action(Action::LeaveSettings, now);
        ignores(&mut app);
    }
    // A second answer to the same question is none: nobody has pressed "Store anyway".
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, NOT_ASKED), now);
    let before = shown(&app);
    nothing(&app.helper(answer(number, Checked::Registered), now));
    assert_eq!(shown(&app), before);
    assert!(app.asked.is_none() && !app.waits_for_the_store());
    // Only the report that had the disk asked may hand something on, and not the next.
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    assert!(app.waits_for_the_store());
    nothing(&app.helper(answer(number, Checked::Registered), now));
    assert!(app.asked.is_some() && !app.waits_for_the_store());
}

/// A late answer of the disk, of something that is not the relay, takes nobody away from
/// what they enter, and the file that cannot be used is named as long as it is one. If
/// another relay is in force by it, Start says which.
#[test]
fn a_late_disk_changes_no_relay_without_a_word() {
    let now = Instant::now();
    let sentences = |problems: &[Problem]| -> Vec<_> {
        problems.iter().map(|problem| problem.sentence).collect()
    };
    let mut app = with_a_late_command_line(SetupAtStart::Problem(unusable()), now);
    nothing(&app.action(Action::GiveHelp, now));
    let both = [Text::DiskIsLate, Text::SetupDamaged];
    assert_eq!(sentences(&entry(&app).problems), both);
    nothing(&app.report(Report::CommandLineSetUp(Ok(SetUp::Done)), now));
    assert_eq!(entry(&app).problems, [unusable()]);

    // "Forget" and a store of the host's side, for whoever enters a relay meanwhile.
    let begin = now - DISK_ANSWERS_WITHIN;
    let left = |order: fn(&mut App, Instant)| {
        let mut app = with_a_stored_relay(begin);
        opens_settings(&mut app, begin);
        order(&mut app, begin);
        // Of Setup, and of the settings.
        app.action(Action::LeaveSettings, now);
        app.action(Action::LeaveSettings, now);
        nothing(&app.action(Action::GiveHelp, now));
        app.change_relay();
        app
    };
    let forgets = || {
        left(|app, now| {
            app.action(Action::ForgetSetup, now);
        })
    };
    let replaces = || {
        left(|app, now| {
            app.action(Action::ReplaceSetup, now);
            app.action(Action::PasteSetup(relay_setup(OWN, None).encode()), now);
        })
    };
    let forgotten = || Report::SetupForgotten {
        failed: None,
        setup: SetupAtStart::Missing,
        beside: Vec::new(),
    };
    for at_setup in [false, true] {
        let goes = |mut app: App| {
            if at_setup {
                nothing(&app.action(Action::UseSetupText, now));
            }
            app
        };
        let mut app = goes(replaces());
        nothing(&app.report(is_stored(OWN), now));
        assert!(matches!(&on_start(&app).relay, RelayAtStart::Ready(relay)
            if relay.host_and_port.as_str() == "own.example"));
        let mut app = goes(forgets());
        nothing(&app.report(forgotten(), now));
        assert!(matches!(on_start(&app).relay, RelayAtStart::Missing));
        // A setup text is the host person's again after that.
        nothing(&app.action(Action::GetHelp, now));
        let text = relay_setup(OWN, None).encode();
        let effects = app.action(Action::PasteSetup(text), now);
        assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
        // What failed changed nothing, and is said where they are.
        let mut app = goes(replaces());
        nothing(&app.report(Report::SetupStored(Err("full".into())), now));
        let problems = match app.screen() {
            Screen::HelperRelay(relay) => &relay.problems,
            Screen::Setup(setup) => &setup.problems,
            other => panic!("{other:?}"),
        };
        assert_eq!(sentences(problems), [Text::SetupNotStored]);
    }
    // What was being asked is dropped with its screen.
    let mut app = forgets();
    let number = asks(&mut app, OWN, TOKEN, now);
    drops(&app.report(forgotten(), now), number);
    on_start(&app);
    // A store that waited for that follows at once. If it fails, the relay is another one
    // than before all the same.
    let mut app = forgets();
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    let effects = app.report(forgotten(), now);
    assert!(matches!(
        effects[..],
        [Effect::Helper(HelperOrder::StoreNow { .. })]
    ));
    nothing(&app.report(Report::SetupStored(Err("full".into())), now));
    assert!(matches!(on_start(&app).relay, RelayAtStart::Missing));
    assert_eq!(sentences(&on_start(&app).problems), [Text::RelayNotStored]);
    // If it does not fail, Prepare follows, and the next one that fails is said there.
    let mut app = forgets();
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    app.report(forgotten(), now);
    nothing(&app.report(is_stored(OWN), now));
    prepare(&app);
    app.change_relay();
    let number = asks(&mut app, STORED, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    nothing(&app.report(Report::SetupStored(Err("full".into())), now));
    assert_eq!(entry(&app).state, RelayEntry::NotStored(shown_line("full")));
}

/// Whoever goes away while something was entered has the task let go of it.
#[test]
fn what_was_entered_goes_with_its_screen() {
    let now = Instant::now();
    let not_asked = || {
        let mut app = at_relay(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        app.helper(answer(number, NOT_ASKED), now);
        (app, number)
    };
    for leaves in [Action::LeaveSettings, Action::UseSetupText] {
        let (mut app, number) = not_asked();
        drops(&app.action(leaves, now), number);
        nothing(&app.action(Action::LeaveSettings, now));
    }
    let checking = || {
        let mut app = at_relay(now);
        let number = asks(&mut app, OWN, TOKEN, now);
        (app, number)
    };
    for (mut app, number) in [checking(), not_asked()] {
        let effects = app.action(Action::CloseWindow, now);
        let [drop, Effect::Exit] = &effects[..] else {
            panic!("{effects:?}");
        };
        drops(std::slice::from_ref(drop), number);
        // For as long as the window is still there, it asks for nothing.
        assert_eq!(entry(&app).state, RelayEntry::Entering { wrong: None });
    }
    // Nobody is there any more who could have it stored.
    let (mut app, number) = checking();
    app.driver_has_failed(now);
    nothing(&app.helper(answer(number, Checked::Registered), now));
    assert!(!app.waits_for_the_store());
}

#[test]
fn no_token_is_refused_for_the_projects_relay_without_asking_and_taken_for_another() {
    let now = Instant::now();
    for address in [
        PROJECT_RELAY,
        "wss://relay.reachshell.dev/",
        "wss://relay.reachshell.dev:443",
        "wss://Relay.Reachshell.DEV",
    ] {
        for token in ["", " \n"] {
            let mut app = at_relay(now);
            nothing(&app.action(continues(address, token), now));
            let wrong = Some(Text::RelayNeedsToken);
            assert_eq!(entry(&app).state, RelayEntry::Entering { wrong });
        }
        let mut app = at_relay(now);
        asks(&mut app, address, TOKEN, now);
    }
    for address in [OWN, "wss://relay.reachshell.dev:8443"] {
        let mut app = at_relay(now);
        let effects = app.action(continues(address, ""), now);
        let (_, setup) = check_in(&effects);
        assert_eq!(*setup, relay_setup(address, None));
    }
}

#[test]
fn what_is_no_address_or_no_token_is_said_and_asks_nobody() {
    let now = Instant::now();
    let long = "a".repeat(129);
    for (address, token, sentence) in [
        ("", TOKEN, Text::RelayNotAnAddress),
        ("relay.example", TOKEN, Text::RelayNotAnAddress),
        ("https://own.example", TOKEN, Text::RelayNotAnAddress),
        // Unencrypted, and not to this computer.
        ("ws://own.example", TOKEN, Text::RelayNotAnAddress),
        // It turns round what stands behind it.
        ("wss://own.\u{202e}elpmaxe", TOKEN, Text::RelayNotAnAddress),
        (OWN, "two words", Text::NotAnAccessToken),
        (OWN, &long, Text::NotAnAccessToken),
    ] {
        let mut app = at_relay(now);
        nothing(&app.action(continues(address, token), now));
        let wrong = Some(sentence);
        assert_eq!(entry(&app).state, RelayEntry::Entering { wrong });
        // It stays there to be put right, and the sentence goes with the next letter.
        assert_eq!(entry(&app).address, address);
        nothing(&app.action(Action::RelayAddressIs(OWN.to_owned()), now));
        assert_eq!(entry(&app).state, RelayEntry::Entering { wrong: None });
    }
}

#[test]
fn a_setup_text_or_an_invite_in_a_field_is_dropped_and_named() {
    let now = Instant::now();
    let whole = relay_setup(OWN, Some(TOKEN)).encode();
    for (text, sentence) in [
        (whole.as_str(), Text::RelayIsASetupText),
        ("rss1.AAAA", Text::RelayIsASetupText),
        // As a chat hands it on.
        ("\n \u{201c}rss1.AAAA\u{201d}", Text::RelayIsASetupText),
        // Of a later version: Setup says so.
        ("rss2.AAAA", Text::RelayIsASetupText),
        ("rs1.AAAA", Text::RelayIsAnInvite),
        ("\u{200b}rs1.AAAA\n", Text::RelayIsAnInvite),
    ] {
        let wrong = Some(sentence);
        let says = RelayEntry::Entering { wrong };
        // Into the address field, while it is typed or pasted and at "Continue".
        let mut app = at_relay(now);
        nothing(&app.action(Action::RelayAddressIs(text.to_owned()), now));
        assert_eq!(entry(&app).state, says);
        assert_eq!(entry(&app).address, PROJECT_RELAY);
        let mut app = at_relay(now);
        nothing(&app.action(continues(text, TOKEN), now));
        assert_eq!(entry(&app).state, says);
        assert_eq!(entry(&app).address, PROJECT_RELAY);
        // Into that for the token.
        let mut app = at_relay(now);
        nothing(&app.action(continues(OWN, text), now));
        assert_eq!(entry(&app).state, says);
        assert_eq!(entry(&app).address, OWN);
    }
}

#[test]
fn a_pasted_address_or_token_with_spaces_around_it_is_taken_without_them() {
    let now = Instant::now();
    for (before, after) in [(" ", " "), ("\t", "\r\n"), ("\u{a0}", "\u{200b}\n")] {
        let around = |text: &str| format!("{before}{text}{after}");
        let mut app = at_relay(now);
        let effects = app.action(continues(&around(OWN), &around(TOKEN)), now);
        let (_, setup) = check_in(&effects);
        assert_eq!(*setup, relay_setup(OWN, Some(TOKEN)));
        // What is asked is what stands there.
        assert_eq!(entry(&app).address, OWN);
    }
}

/// It is copied with each frame.
#[test]
fn of_an_address_only_so_much_is_kept() {
    let now = Instant::now();
    let mut app = at_relay(now);
    let long = "\u{20ac}".repeat(MOST_ENTERED);
    app.action(Action::RelayAddressIs(long.clone()), now);
    let kept = entry(&app).address.len();
    assert!(kept <= MOST_ENTERED && kept > MOST_ENTERED - 3, "{kept}");
    app.action(continues(&long, ""), now);
    assert!(entry(&app).address.len() <= MOST_ENTERED);
}

#[test]
fn a_setup_text_a_helper_pastes_is_checked_before_it_is_stored() {
    let now = Instant::now();
    let opens = |mut app: App| {
        nothing(&app.action(Action::UseSetupText, now));
        assert!(matches!(app.screen(), Screen::Setup(_)));
        app
    };
    let pasted = |setup: &RelaySetup| Action::PasteSetup(setup.encode());
    for (app, came_from) in [
        (at_relay(now), CameFrom::Start),
        (changing(now), CameFrom::Prepare),
    ] {
        let mut app = opens(app);
        // What is none is said there, as always.
        nothing(&app.action(Action::PasteSetup("hello".to_owned().into()), now));
        assert!(matches!(app.screen(), Screen::Setup(setup)
            if setup.problems[0].sentence == Text::SetupNotOne));
        // It fills the two fields and asks nobody: its address was never in sight.
        let setup = relay_setup(OWN, Some(TOKEN));
        let effects = app.action(pasted(&setup), now);
        let [Effect::FillToken(token)] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert!(app.asked.is_none());
        assert_eq!(entry(&app).state, RelayEntry::Entering { wrong: None });
        assert_eq!(entry(&app).address, OWN);
        assert_eq!(entry(&app).came_from, came_from);
        // With "Continue" there, of what stands there.
        let address = entry(&app).address.clone();
        let effects = app.action(continues(&address, token.expose()), now);
        let (number, asked) = check_in(&effects);
        assert_eq!(*asked, setup);
        nothing(&app.helper(answer(number, Checked::Registered), now));
        nothing(&app.report(is_stored(OWN), now));
        assert_eq!(prepare(&app).checked, Some(true));
    }
    // By the same rules.
    let mut app = opens(at_relay(now));
    nothing(&app.action(pasted(&relay_setup(PROJECT_RELAY, None)), now));
    assert_eq!(entry(&app).state, RelayEntry::Entering { wrong: None });
    nothing(&app.action(continues(PROJECT_RELAY, ""), now));
    let wrong = Some(Text::RelayNeedsToken);
    assert_eq!(entry(&app).state, RelayEntry::Entering { wrong });
    // Back leads to what was entered.
    let mut app = at_relay(now);
    app.action(Action::RelayAddressIs(OWN.to_owned()), now);
    let mut app = opens(app);
    nothing(&app.action(Action::LeaveSettings, now));
    assert_eq!(entry(&app).address, OWN);
    // The Setup of a host person, after that, stores what it is given.
    nothing(&app.action(Action::LeaveSettings, now));
    nothing(&app.action(Action::GetHelp, now));
    let effects = app.action(pasted(&relay_setup(OWN, None)), now);
    assert!(matches!(effects[..], [Effect::StoreSetup(_)]));
}

/// "Continue" is on both screens, and each has an action of its own for it.
#[test]
fn the_helpers_relay_takes_no_setup_text_and_setup_no_address() {
    let now = Instant::now();
    let mut app = at_relay(now);
    let before = shown(&app);
    let setup = relay_setup(OWN, Some(TOKEN)).encode();
    nothing(&app.action(Action::PasteSetup(setup), now));
    assert_eq!(shown(&app), before);
    app.action(Action::UseSetupText, now);
    let before = shown(&app);
    nothing(&app.action(continues(OWN, TOKEN), now));
    assert_eq!(shown(&app), before);
}

#[test]
fn while_checking_only_cancel_is_offered() {
    let now = Instant::now();
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    let only = [(Control::LanguageSwitch, true), (Control::Cancel, true)];
    assert_eq!(controls(&app), only);
    let before = shown(&app);
    for press in [
        Action::RelayAddressIs("wss://other.example".to_owned()),
        continues(OWN, TOKEN),
        Action::UseSetupText,
        Action::TryAgain,
        Action::StoreAnyway,
        Action::ChangeRelay,
        Action::LeaveSettings,
        Action::GiveHelp,
    ] {
        nothing(&app.action(press, now));
        assert_eq!(shown(&app), before);
    }
    drops(&app.action(Action::Cancel, now), number);
}

#[test]
fn the_token_is_in_no_screen_and_no_debug_of_the_model() {
    #[track_caller]
    fn is_silent(said: &str) {
        // Which place it was is in the message, and not what was said there.
        let speaks = said.contains(TOKEN) || said.contains("rss1.");
        assert!(!speaks, "the token or the text with it is said");
    }
    let now = Instant::now();
    let text = relay_setup(OWN, Some(TOKEN)).encode();
    let actions = || {
        [
            continues(OWN, TOKEN),
            continues(&text, TOKEN),
            continues(OWN, &text),
            Action::RelayAddressIs(text.to_string()),
        ]
    };
    let answers = [Checked::Registered, Checked::Unauthorized, NOT_ASKED];
    for outcome in answers {
        for action in actions() {
            is_silent(&format!("{action:?}"));
            let mut app = at_relay(now);
            let effects = app.action(action, now);
            is_silent(&format!("{effects:?} {:?}", app.screen()));
            if let [Effect::Helper(HelperOrder::Check { number, .. })] = effects[..] {
                let report = answer(number, outcome);
                is_silent(&format!("{report:?}"));
                is_silent(&format!("{:?}", app.helper(report, now)));
            }
            is_silent(&format!("{:?} {:?}", app.screen(), app.start.setup));
            let refused = Report::SetupStored(Err("why".into()));
            is_silent(&format!(
                "{:?} {:?}",
                app.report(refused, now),
                app.screen()
            ));
        }
    }
    let mut app = at_relay(now);
    app.action(Action::UseSetupText, now);
    let effects = app.action(Action::PasteSetup(text.clone()), now);
    assert!(matches!(effects[..], [Effect::FillToken(_)]));
    is_silent(&format!("{effects:?} {:?}", app.screen()));
}

// Prepare, connecting with an invite, and the code.

const INVITE_TOKEN: &str = "a-token-in-an-invite";
const SESSION_ID: &str = "3fa90000000000000000000000000000";
const CODE: [u8; 6] = [4, 7, 0, 1, 9, 2];

/// Made up, and for a relay that is not the one in force.
fn an_invite() -> Invite {
    let mut id = [0; 16];
    (id[0], id[1]) = (0x3f, 0xa9);
    Invite {
        relay: RelayUrl::parse("wss://of-the-invite.example:9443/ws").unwrap(),
        access_token: Some(AccessToken::parse(INVITE_TOKEN).unwrap()),
        session_id: SessionId::from_bytes(id),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([0xab; 32]),
    }
}

/// Nothing of this prints the invite when a test fails: the type leaves it out.
fn invite_text() -> Zeroizing<String> {
    an_invite().encode()
}

fn connects(text: &str) -> Action {
    Action::Connect {
        invite: text.to_owned().into(),
    }
}

fn shipped() -> Shipped {
    Shipped::At(whole("/app/reachshell"))
}

/// A path that is whole on the system of the test.
fn whole(path: &str) -> PathBuf {
    let drive = if cfg!(windows) { "C:" } else { "" };
    PathBuf::from(format!("{drive}{path}"))
}

/// At Prepare, of an app that has its command-line program.
fn prepared_with(start: Start, now: Instant) -> App {
    let program = shipped();
    let mut app = App::new(Start { program, ..start }, now);
    nothing(&app.action(Action::GiveHelp, now));
    prepare(&app);
    app
}

fn prepared(now: Instant) -> App {
    let relay = relay_of(&relay_setup(STORED, Some(TOKEN)), Source::Stored);
    let setup = SetupAtStart::Ready(relay);
    prepared_with(Start { setup, ..start() }, now)
}

/// The number of the one start that was ordered.
#[track_caller]
fn start_in(effects: &[Effect]) -> u64 {
    match helper_orders(effects)[..] {
        [HelperOrder::Start { number, .. }] => *number,
        _ => panic!("not one start: {effects:?}"),
    }
}

/// A start under way, and its number.
fn connecting_with(mut app: App, now: Instant) -> (App, u64) {
    let number = start_in(&app.action(connects(&invite_text()), now));
    assert!(matches!(app.screen(), Screen::Connecting(_)));
    (app, number)
}

pub(super) fn at_connecting(now: Instant) -> App {
    connecting_with(prepared(now), now).0
}

fn started(number: u64, name: &str) -> HelperReport {
    let result = Ok((named(name), CODE));
    HelperReport::Started { number, result }
}

fn in_view(effects: &[Effect]) -> Option<Option<SessionName>> {
    let mut orders = helper_orders(effects).into_iter();
    orders.find_map(|order| match order {
        HelperOrder::InView(name) => Some(*name),
        _ => None,
    })
}

const MINE: &str = "host-3fa9";

/// The code of a session that this run started.
pub(super) fn at_code(now: Instant) -> App {
    let (mut app, number) = connecting_with(prepared(now), now);
    let effects = app.helper(started(number, MINE), now);
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert_eq!(in_view(&effects), Some(Some(named(MINE))));
    app
}

fn waited(name: &str, outcome: Waited) -> HelperReport {
    let name = named(name);
    HelperReport::Waited { name, outcome }
}

fn state(name: &str, state: Option<SessionState>, code: Option<[u8; 6]>) -> HelperReport {
    let name = named(name);
    HelperReport::State { name, state, code }
}

pub(super) fn at_work(now: Instant) -> App {
    let mut app = at_code(now);
    app.helper(waited(MINE, Waited::Approved), now);
    work(&app);
    app
}

pub(super) fn at_the_helpers_end(now: Instant) -> App {
    let mut app = at_code(now);
    app.helper(waited(MINE, Waited::NotApproved), now);
    helper_ended(&app);
    app
}

pub(super) fn at_a_session_that_ends(now: Instant) -> App {
    let mut app = at_work(now);
    app.action(Action::Disconnect, now);
    being_ended(&app);
    app
}

pub(super) fn at_the_question(now: Instant) -> App {
    let mut app = at_work(now);
    app.action(Action::CloseWindow, now);
    asked_about(&app);
    app
}

#[track_caller]
fn code(app: &App) -> &CodeScreen {
    match app.screen() {
        Screen::Code(screen) => screen,
        other => panic!("not the code: {other:?}"),
    }
}

#[track_caller]
fn work(app: &App) -> SessionName {
    match app.screen() {
        Screen::Work(screen) => screen.name,
        other => panic!("not Work: {other:?}"),
    }
}

#[track_caller]
fn helper_ended(app: &App) -> Text {
    match app.screen() {
        Screen::HelperEnded(screen) => screen.why.0,
        other => panic!("not the end of a helper's session: {other:?}"),
    }
}

fn above(app: &App) -> Option<Text> {
    prepare(app).above.as_ref().map(|(text, _)| *text)
}

fn says_on_prepare(app: &App) -> Vec<Text> {
    let problems = prepare(app).problems.iter();
    problems.map(|problem| problem.sentence).collect()
}

/// Two whole ones with a true checksum: of a version that is not there yet, and with an
/// address that no invite may have.
const NEWER: &str = "rs1.CQEBAQEBAQEBAQEBAQEBAQEDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAAATd3NzOi8vcmVsYXkuZXhhbXBsZbswSLc";
const BAD_RELAY: &str = "rs1.AQEBAQEBAQEBAQEBAQEBAQEDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAAASd3M6Ly9yZWxheS5leGFtcGxlO18r7g";

#[test]
fn prepare_offers_what_the_design_lists() {
    let now = Instant::now();
    let mut app = prepared(now);
    let all = [
        Control::LanguageSwitch,
        Control::CopySetupText,
        Control::PersonField,
        Control::InviteField,
        Control::PasteFromClipboard,
        Control::OwnNameField,
        Control::ChangeRelay,
        Control::Back,
        Control::Connect,
    ];
    assert_eq!(controls(&app), all.map(|control| (control, true)));
    assert!(matches!(
        app.action(Action::CopySetupText, now)[..],
        [Effect::WantSetupText]
    ));
    let screen = prepare(&app);
    assert_eq!(screen.relay.host_and_port.as_str(), "stored.example:8443");
    nothing(&app.action(Action::ChangeRelay, now));
    assert_eq!(entry(&app).address, STORED);
    assert_eq!(entry(&app).came_from, CameFrom::Prepare);
}

#[test]
fn each_fault_of_an_invite_has_its_sentence_and_the_field_is_empty_afterwards() {
    let now = Instant::now();
    let long = "a".repeat(5000);
    let setup = relay_setup(OWN, Some(TOKEN)).encode();
    for (text, sentence) in [
        ("hello", Text::InviteNotOne),
        ("", Text::InviteNotOne),
        (setup.as_str(), Text::InviteASetupText),
        ("rs1.AAAA", Text::InviteDamaged),
        (NEWER, Text::InviteNewer),
        (long.as_str(), Text::InviteTooLong),
        (BAD_RELAY, Text::InviteBadRelay),
    ] {
        let mut app = prepared(now);
        nothing(&app.action(connects(text), now));
        // That the window empties its field is tested where the window is; here is none.
        assert_eq!(says_on_prepare(&app), [sentence]);
        let said = shown(&app);
        assert!(text.is_empty() || !said.contains(text), "{sentence:?}");
        // One press too many does not take the sentence away.
        nothing(&app.action(connects(""), now));
        assert_eq!(says_on_prepare(&app), [sentence]);
    }
}

#[test]
fn a_pasted_invite_with_a_line_end_around_it_is_taken() {
    let now = Instant::now();
    let text = invite_text();
    for around in ["\n", "\r\n", "  ", "\u{200b}", "\u{feff}\t"] {
        let mut app = prepared(now);
        let pasted = Zeroizing::new(format!("{around}{}{around}", *text));
        let effects = app.action(connects(&pasted), now);
        start_in(&effects);
        let handed_on = helper_orders(&effects)
            .into_iter()
            .any(|order| matches!(order, HelperOrder::Start { invite, .. } if **invite == *text));
        assert!(handed_on, "not the invite alone, around it {around:?}");
    }
}

/// The field is empty after each "Connect", and a chat can leave what nobody sees.
#[test]
fn a_connect_with_nothing_to_see_in_the_field_leaves_what_was_said() {
    let now = Instant::now();
    let mut app = prepared(now);
    nothing(&app.action(connects("hello"), now));
    for empty in ["", " \r\n", "\u{200b}", "\u{feff}\t"] {
        nothing(&app.action(connects(empty), now));
        let said: Vec<_> = prepare(&app)
            .problems
            .iter()
            .map(|one| one.sentence)
            .collect();
        assert_eq!(said, [Text::InviteNotOne], "{empty:?}");
    }
    // Something was said before: that the start was cancelled.
    let mut app = prepared(now);
    start_in(&app.action(connects(&invite_text()), now));
    app.action(Action::Cancel, now);
    nothing(&app.action(connects("\u{200b}"), now));
    assert!(prepare(&app).above.is_some() && prepare(&app).problems.is_empty());
}

#[test]
fn the_start_has_what_was_typed_and_what_is_no_secret_of_the_invite() {
    let now = Instant::now();
    let mut app = prepared(now);
    nothing(&app.action(Action::PersonIs("Jörg M.".to_owned()), now));
    assert_eq!(prepare(&app).person, "Jörg M.");
    assert_eq!(prepare(&app).name_to_come, "joerg-m-…");
    let effects = app.action(connects(&invite_text()), now);
    let orders = helper_orders(&effects);
    let [
        HelperOrder::Start {
            typed,
            session_id,
            host_key,
            label,
            ..
        },
    ] = &orders[..]
    else {
        panic!("{effects:?}");
    };
    assert_eq!(typed, "Jörg M.");
    assert_eq!(session_id, SESSION_ID);
    assert_eq!(*host_key, HostKeyFingerprint([2; 32]).to_string());
    assert_eq!(*label, None);
}

/// Of both texts in which a person gets a secret.
#[track_caller]
fn has_nothing_of(said: &str, secret: &str) {
    let parts = secret.as_bytes().windows(12);
    let speaks = parts
        .filter_map(|part| std::str::from_utf8(part).ok())
        .any(|part| said.contains(part));
    assert!(!speaks, "a part of a secret is said");
}

#[test]
fn the_model_keeps_nothing_of_the_invite_but_what_is_no_secret() {
    let now = Instant::now();
    let text = invite_text();
    let kept = |app: &App| {
        let session = &app.helping.session;
        format!(
            "{:?} {session:?} {:?} {:?}",
            app.screen(),
            app.start.helper_name,
            app.start.setup
        )
    };
    let is_silent = |said: &str| {
        has_nothing_of(said, &text);
        has_nothing_of(said, INVITE_TOKEN);
    };
    for action in [
        connects(&text),
        // Cut off, so refused.
        connects(&text[..text.len() - 3]),
        // Into another field.
        Action::PersonIs(text.to_string()),
        Action::OwnNameIs(text.to_string()),
        Action::PersonIs(format!("Anna {}", *text)),
        Action::OwnNameIs(format!("Anna{}", *text)),
    ] {
        is_silent(&format!("{action:?}"));
        let mut app = prepared(now);
        let effects = app.action(action, now);
        is_silent(&format!("{effects:?}"));
        is_silent(&kept(&app));
        if let Screen::Connecting(_) = app.screen() {
            let number = start_in(&effects);
            is_silent(&format!("{:?}", app.helper(started(number, MINE), now)));
            is_silent(&kept(&app));
        }
    }
}

/// The same for the two names: a setup text has the token of the relay in it.
#[test]
fn an_invite_or_a_setup_text_in_the_field_for_a_name_is_dropped() {
    let now = Instant::now();
    let setup = relay_setup(OWN, Some(TOKEN)).encode();
    let invite = invite_text();
    for secret in [&setup, &invite] {
        for text in [secret.to_string(), format!("Anna {}", **secret)] {
            let mut app = prepared(now);
            app.action(Action::PersonIs("anna".to_owned()), now);
            app.action(Action::OwnNameIs("bert".to_owned()), now);
            nothing(&app.action(Action::PersonIs(text.clone()), now));
            nothing(&app.action(Action::OwnNameIs(text), now));
            assert!(prepare(&app).person == "anna", "it was taken");
            assert!(prepare(&app).own_name == "bert", "it was taken");
        }
    }
}

#[test]
fn of_a_name_only_so_much_is_kept() {
    let now = Instant::now();
    let mut app = prepared(now);
    let long = "ä".repeat(MOST_ENTERED);
    app.action(Action::PersonIs(long.clone()), now);
    app.action(Action::OwnNameIs(long), now);
    assert_eq!(prepare(&app).person.len(), MOST_ENTERED);
    assert_eq!(prepare(&app).own_name.len(), MOST_ENTERED);
    // Who is helped is asked anew each time.
    app.action(Action::LeaveSettings, now);
    app.action(Action::GiveHelp, now);
    assert_eq!(prepare(&app).person, "");
    assert_eq!(prepare(&app).name_to_come, "host-…");
}

#[test]
fn connecting_names_the_relay_of_the_invite_not_the_stored_one() {
    let now = Instant::now();
    let app = at_connecting(now);
    let Screen::Connecting(screen) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(screen.relay.as_str(), "of-the-invite.example:9443");
    let only = [(Control::LanguageSwitch, true), (Control::Cancel, true)];
    assert_eq!(controls(&app), only);
}

#[test]
fn connect_is_disabled_without_the_shipped_program_and_for_a_translocated_app() {
    let now = Instant::now();
    for (program, can) in [
        (shipped(), true),
        (Shipped::Missing, false),
        (Shipped::Translocated, false),
    ] {
        let mut app = App::new(Start { program, ..start() }, now);
        app.action(Action::GiveHelp, now);
        assert_eq!(offer(&app, Control::Connect), Some(can));
        // The screen says why.
        assert_eq!(matches!(prepare(&app).program, Shipped::At(_)), can);
        let effects = app.action(connects(&invite_text()), now);
        assert_eq!(effects.len(), usize::from(can), "{effects:?}");
    }
}

#[test]
fn the_line_under_the_own_name_shows_what_the_host_will_show() {
    let now = Instant::now();
    // Whoever made it cleaned nothing.
    let with = |helper_name: Option<&str>| {
        let helper_name = helper_name.map(ToOwned::to_owned);
        let default_label = "me\u{202e}@computer".to_owned();
        let start = Start {
            helper_name,
            default_label,
            ..start()
        };
        prepared_with(start, now)
    };
    let sees = |app: &App| prepare(app).other_sees.as_str().to_owned();
    let app = with(Some("Anna"));
    assert_eq!(prepare(&app).own_name, "Anna");
    assert_eq!(sees(&app), "Anna");
    let mut app = with(None);
    assert_eq!(prepare(&app).own_name, "");
    assert_eq!(sees(&app), "me@computer");
    for (typed, seen) in [
        (" Jörg \u{200b}  M. ", "Jörg M."),
        ("\u{1f600}", "me@computer"),
        ("", "me@computer"),
        // By the host's rule for what is shown of a label.
        ("code 470192", "code ######"),
    ] {
        nothing(&app.action(Action::OwnNameIs(typed.to_owned()), now));
        assert_eq!(prepare(&app).own_name, typed);
        assert_eq!(sees(&app), seen, "{typed:?}");
    }
}

#[test]
fn the_own_name_is_stored_at_connect_if_it_changed_and_a_failed_store_stops_nothing() {
    let now = Instant::now();
    let kept = || {
        let helper_name = Some("Anna".to_owned());
        prepared_with(
            Start {
                helper_name,
                ..start()
            },
            now,
        )
    };
    let label = |effects: &[Effect]| match &helper_orders(effects)[..] {
        [HelperOrder::Start { label, .. }] => label.clone(),
        _ => panic!("{effects:?}"),
    };
    // None if nothing is stored.
    for (typed, stored, sent) in [
        (None, None, Some("Anna")),
        (Some(" Anna "), None, Some("Anna")),
        (Some("Bert\u{200b}"), Some(Some("Bert")), Some("Bert")),
        // The file goes.
        (Some(""), Some(None), None),
        (Some("\u{1f600}"), Some(None), None),
    ] {
        let mut app = kept();
        if let Some(typed) = typed {
            nothing(&app.action(Action::OwnNameIs(typed.to_owned()), now));
        }
        let effects = app.action(connects(&invite_text()), now);
        let stores: Vec<_> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::StoreHelperName(name) => Some(name.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(stores, Vec::from_iter(stored), "{typed:?}");
        assert_eq!(label(&effects).as_deref(), sent, "{typed:?}");
        let before = shown(&app);
        let failed = Report::HelperNameStored(Err("why".to_owned()));
        nothing(&app.report(failed, now));
        assert_eq!(shown(&app), before);
        // The next one has it still, and has nothing to store.
        app.action(Action::Cancel, now);
        assert_eq!(prepare(&app).own_name, sent.unwrap_or_default());
        let effects = app.action(connects(&invite_text()), now);
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert_eq!(label(&effects).as_deref(), sent);
    }
}

#[test]
fn each_way_a_start_fails_leads_back_to_prepare_with_its_sentence() {
    let now = Instant::now();
    let said = || StartFailed::Told(shown_line("the relay said no"));
    for (why, sentence, reason) in [
        (StartFailed::OtherVersion, Text::ConnectOtherVersion, None),
        (StartFailed::NameInUse, Text::ConnectNameInUse, None),
        (StartFailed::Silent, Text::ConnectNoReason, None),
        (said(), Text::ConnectFailed, Some("the relay said no")),
    ] {
        let mut app = prepared(now);
        app.action(Action::PersonIs("Anna".to_owned()), now);
        let (mut app, number) = connecting_with(app, now);
        let failed = |number| {
            let result = Err(why.clone());
            HelperReport::Started { number, result }
        };
        // Of another start nothing is believed.
        nothing(&app.helper(failed(number + 1), now));
        assert!(matches!(app.screen(), Screen::Connecting(_)));
        nothing(&app.helper(failed(number), now));
        assert_eq!(above(&app), Some(sentence));
        assert_eq!(prepare(&app).reason.as_ref().map(Shown::as_str), reason);
        // What was typed is there for the next invite.
        assert_eq!(prepare(&app).person, "Anna");
        // That one puts something else in the place of the sentence.
        app.action(connects("hello"), now);
        assert_eq!(above(&app), None);
        assert!(prepare(&app).reason.is_none());
        assert_eq!(says_on_prepare(&app), [Text::InviteNotOne]);
        let (_, next) = connecting_with(app, now);
        assert!(next > number);
    }
}

/// That the start of this number is given up, and nothing else.
#[track_caller]
fn gives_up(effects: &[Effect], expected: u64) {
    assert!(
        matches!(effects, [Effect::Helper(HelperOrder::CancelStart { number })] if *number == expected),
        "{effects:?}"
    );
}

#[test]
fn cancel_while_connecting_says_that_a_new_invite_may_be_needed() {
    let now = Instant::now();
    let (mut app, number) = connecting_with(prepared(now), now);
    gives_up(&app.action(Action::Cancel, now), number);
    assert_eq!(above(&app), Some(Text::ConnectCancelled));
    // An answer that was on its way.
    let before = shown(&app);
    nothing(&app.helper(started(number, MINE), now));
    assert_eq!(shown(&app), before);
}

#[test]
fn closing_the_window_while_connecting_is_cancel() {
    let now = Instant::now();
    let (mut app, number) = connecting_with(prepared(now), now);
    let effects = app.action(Action::CloseWindow, now);
    let [orders @ .., Effect::Exit] = &effects[..] else {
        panic!("{effects:?}");
    };
    gives_up(orders, number);
    assert_eq!(above(&app), Some(Text::ConnectCancelled));
}

#[test]
fn the_code_is_shown_large_and_hidden_on_a_press() {
    let now = Instant::now();
    let mut app = at_code(now);
    assert_eq!(code(&app).digits, Some(CODE));
    assert_eq!(code(&app).name, named(MINE));
    assert_eq!(title(app.screen()), Text::Title);
    let offers = |toggle| {
        [
            Control::LanguageSwitch,
            toggle,
            Control::Disconnect,
            Control::Back,
        ]
        .map(|control| (control, true))
    };
    assert_eq!(controls(&app), offers(Control::HideCode));
    let before = app.revision();
    nothing(&app.action(Action::HideCode(true), now));
    assert!(app.revision() > before, "the window would not know");
    assert_eq!(code(&app).digits, None);
    assert_eq!(controls(&app), offers(Control::ShowCode));
    // What the task says of it again does not bring it back.
    let again = state(MINE, Some(SessionState::Pending), Some(CODE));
    nothing(&app.helper(again, now));
    assert_eq!(code(&app).digits, None);
    nothing(&app.action(Action::HideCode(false), now));
    assert_eq!(code(&app).digits, Some(CODE));
}

/// It is what the two people compare by voice.
#[test]
fn no_debug_says_the_code_and_it_is_kept_until_the_decision_only() {
    let now = Instant::now();
    let digits = format!("{CODE:?}");
    let digits = digits.trim_matches(['[', ']']);
    for report in [
        started(1, MINE),
        state(MINE, Some(SessionState::Pending), Some(CODE)),
    ] {
        assert!(!format!("{report:?}").contains(digits));
    }
    let mut app = at_code(now);
    let said = format!("{:?} {:?}", app.screen(), app.helping.session);
    assert!(!said.contains(digits), "the code is said");
    assert!(app.helping.session.code.is_some());
    app.helper(waited(MINE, Waited::Approved), now);
    assert!(app.helping.session.code.is_none());
    for leaves in [Action::LeaveSettings, Action::Disconnect] {
        let mut app = at_code(now);
        app.action(leaves, now);
        assert!(app.helping.session.code.is_none());
    }
    let mut app = at_code(now);
    app.driver_has_failed(now);
    assert!(app.helping.session.code.is_none());
}

#[test]
fn the_time_left_is_about_five_minutes_and_never_below_zero() {
    let now = Instant::now();
    let mut app = at_code(now);
    let says = |app: &App| {
        let left = code(app).time_left().unwrap();
        crate::fill(&left, Language::En)
    };
    assert_eq!(code(&app).left, Some(APPROVAL_TIMEOUT));
    assert_eq!(says(&app), "About 5 minutes left");
    for (passed, left, words) in [
        (1, 299, "About 5 minutes left"),
        (60, 240, "About 4 minutes left"),
        (61, 239, "About 4 minutes left"),
        (299, 1, "About 1 minutes left"),
        (300, 0, "About 0 minutes left"),
        (3 * 3600, 0, "About 0 minutes left"),
    ] {
        nothing(&app.tick(now + secs(passed)));
        assert_eq!(code(&app).left, Some(secs(left)));
        assert_eq!(says(&app), words);
    }
    // It goes on counting while nobody looks.
    let mut app = at_code(now);
    app.helper(
        HelperReport::Listed(vec![one(MINE, SessionState::Pending)]),
        now,
    );
    app.action(Action::LeaveSettings, now);
    let later = now + secs(100);
    app.action(Action::ShowSession(named(MINE)), later);
    assert_eq!(code(&app).left, Some(secs(200)));
}

#[test]
fn a_session_the_app_did_not_start_shows_its_code_without_a_time() {
    let now = Instant::now();
    let begin = now - LIST_HOLDS_PRESSES;
    let mut app = at_start(begin);
    let pending = one("anna", SessionState::Pending);
    app.helper(HelperReport::Listed(vec![pending]), begin);
    let effects = app.action(Action::ShowSession(named("anna")), now);
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert_eq!(in_view(&effects), Some(Some(named("anna"))));
    // Nobody has said it yet, so there is nothing to hide.
    assert_eq!((code(&app).digits, code(&app).left), (None, None));
    assert_eq!(offer(&app, Control::HideCode), Some(false));
    // Of another session.
    let pending = Some(SessionState::Pending);
    nothing(&app.helper(state("bert", pending, Some([1; 6])), now));
    assert_eq!(code(&app).digits, None);
    nothing(&app.helper(state("anna", pending, Some(CODE)), now));
    assert_eq!((code(&app).digits, code(&app).left), (Some(CODE), None));
    assert!(code(&app).time_left().is_none());
    nothing(&app.tick(now + secs(60)));
    assert_eq!(code(&app).left, None);
    // Back leaves it as it is.
    let effects = app.action(Action::LeaveSettings, now);
    assert_eq!(in_view(&effects), Some(None));
    assert!(!is_ending(&app, "anna"));
}

#[test]
fn a_connected_session_is_shown_at_once() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna"], now);
    let effects = app.action(Action::ShowSession(named("anna")), now);
    assert_eq!(work(&app), named("anna"));
    assert_eq!(in_view(&effects), Some(Some(named("anna"))));
    assert_eq!(effects.len(), 1, "nobody has to be called: {effects:?}");
    // It was approved between the last look and the press.
    let mut app = at_code(now);
    let effects = app.helper(state(MINE, Some(SessionState::Active), None), now);
    assert!(matches!(effects[..], [Effect::RaiseWindow]), "{effects:?}");
    assert_eq!(work(&app), named(MINE));
}

#[test]
fn approved_leads_to_work_and_asks_for_attention_once() {
    let now = Instant::now();
    let mut app = at_code(now);
    nothing(&app.helper(waited("another", Waited::Approved), now));
    code(&app);
    let effects = app.helper(waited(MINE, Waited::Approved), now);
    assert!(matches!(effects[..], [Effect::RaiseWindow]), "{effects:?}");
    assert_eq!(work(&app), named(MINE));
    assert_eq!(title(app.screen()), Text::Title);
    nothing(&app.helper(waited(MINE, Waited::Approved), now));
    nothing(&app.helper(state(MINE, Some(SessionState::Active), Some(CODE)), now));
    work(&app);
    // Somebody who went on hears nothing of it, and it is on the list.
    let mut app = at_code(now);
    app.action(Action::LeaveSettings, now);
    nothing(&app.helper(waited(MINE, Waited::Approved), now));
    on_start(&app);
}

#[test]
fn refused_and_lost_before_the_approval_read_the_same() {
    let now = Instant::now();
    // The task says one thing of both.
    let app = at_the_helpers_end(now);
    assert_eq!(helper_ended(&app), Text::HelpEndedNoApproval);
    let mut app = at_code(now);
    let effects = app.helper(waited(MINE, Waited::EndedHere), now);
    assert_eq!(in_view(&effects), Some(None));
    assert_eq!(helper_ended(&app), Text::HelpEndedHere);
    // It is gone, and nobody knows why.
    for mut app in [at_code(now), at_work(now)] {
        app.helper(state(MINE, None, None), now);
        assert_eq!(helper_ended(&app), Text::HelpEndedUnknown);
    }
    let only = [
        Control::LanguageSwitch,
        Control::ShowLogFolder,
        Control::NewSession,
        Control::Close,
    ];
    assert_eq!(controls(&app), only.map(|control| (control, true)));
    let effects = app.action(Action::Close, now);
    assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
}

/// The session process of a refused session ends at once, so that it is gone can be heard
/// of before the decision is.
#[test]
fn the_end_on_the_code_reads_the_same_whichever_is_heard_of_first() {
    let now = Instant::now();
    let gone = || state(MINE, None, None);
    for (outcome, why) in [
        (Waited::NotApproved, Text::HelpEndedNoApproval),
        (Waited::EndedHere, Text::HelpEndedHere),
        (Waited::Approved, Text::HelpEndedUnknown),
    ] {
        let mut app = at_code(now);
        app.helper(waited(MINE, outcome), now);
        app.helper(gone(), now);
        assert_eq!(helper_ended(&app), why);
        let mut app = at_code(now);
        app.helper(gone(), now);
        nothing(&app.helper(waited(MINE, outcome), now));
        assert_eq!(helper_ended(&app), why);
        // That was the decision, and a reason that is known stays.
        for later in [Waited::NotApproved, Waited::EndedHere, Waited::Approved] {
            nothing(&app.helper(waited(MINE, later), now));
            assert_eq!(helper_ended(&app), why, "then {later:?}");
        }
    }
}

#[test]
fn a_late_decision_changes_only_the_unknown_end_of_its_own_session() {
    let now = Instant::now();
    let refused = |name| waited(name, Waited::NotApproved);
    let gone = |mut app: App| {
        app.helper(state(MINE, None, None), now);
        app
    };
    // Of another session, which takes nothing from the one that is still to come.
    let mut app = gone(at_code(now));
    nothing(&app.helper(refused("another"), now));
    assert_eq!(helper_ended(&app), Text::HelpEndedUnknown);
    nothing(&app.helper(refused(MINE), now));
    assert_eq!(helper_ended(&app), Text::HelpEndedNoApproval);
    // Of one that was approved before it ended.
    let mut app = gone(at_work(now));
    nothing(&app.helper(refused(MINE), now));
    assert_eq!(helper_ended(&app), Text::HelpEndedUnknown);
    // After the person has left the screen.
    let mut app = gone(at_code(now));
    app.show_prepare();
    nothing(&app.helper(listed(&[]), now));
    nothing(&app.helper(refused(MINE), now));
    prepare(&app);
}

/// Nothing that a person can do shows it today: every other way to Setup clears it too.
/// If it stayed, a host person's setup text could go to the helper's relay.
#[test]
fn a_restart_with_another_relay_leaves_nothing_of_the_way_back_from_setup() {
    let begin = Instant::now();
    let now = begin + DISK_ANSWERS_WITHIN;
    let mut app = with_a_stored_relay(begin);
    opens_settings(&mut app, begin);
    app.action(Action::ForgetSetup, begin);
    app.action(Action::LeaveSettings, now);
    app.action(Action::LeaveSettings, now);
    nothing(&app.action(Action::GiveHelp, now));
    app.change_relay();
    nothing(&app.action(Action::UseSetupText, now));
    assert!(app.helping.relay.behind_setup.is_some());
    let forgotten = Report::SetupForgotten {
        failed: None,
        setup: SetupAtStart::Missing,
        beside: Vec::new(),
    };
    nothing(&app.report(forgotten, now));
    on_start(&app);
    assert!(app.helping.relay.behind_setup.is_none());
}

/// "Cancel" on the code is a "Disconnect", and like each of them it asks nothing.
#[test]
fn disconnect_from_a_session_in_view_tells_it_to_end_and_marks_its_row() {
    let now = Instant::now();
    for mut app in [at_code(now), at_work(now)] {
        let effects = app.action(Action::Disconnect, now);
        assert_eq!(told_to_end(&effects), [MINE]);
        // Why it ended is heard of only for the one in view.
        assert_eq!(in_view(&effects), None);
        app.helper(listed(&[MINE]), now);
        // To Start before it is answered, over the question at closing.
        app.action(Action::CloseWindow, now);
        app.action(Action::LeaveSettings, now);
        assert!(is_ending(&app, MINE));
        // There is no host, and nobody tells one anything.
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert_eq!(app.host, HostIs::Absent);
    }
}

#[test]
fn prepare_warns_of_a_settings_file_that_others_can_change() {
    let now = Instant::now();
    let beside = || {
        [Text::BesideCanBeRead, Text::BesideCanBeChanged].map(|sentence| Problem {
            of: None,
            sentence,
            rows: Vec::new(),
        })
    };
    let warns = |source, beside: &[Problem]| {
        let relay = relay_of(&relay_setup(STORED, Some(TOKEN)), source);
        let start = Start {
            setup: SetupAtStart::Ready(relay),
            beside: beside.to_vec(),
            ..start()
        };
        prepare(&prepared_with(start, now)).beside_warning.clone()
    };
    let both = [Text::BesideCanBeRead, Text::BesideCanBeChanged];
    assert_eq!(warns(Source::BesideProgram, &beside()), both);
    assert_eq!(warns(Source::BesideProgram, &beside()[..1]), both[..1]);
    assert!(warns(Source::BesideProgram, &[]).is_empty());
    // It is not the one that is handed on.
    assert!(warns(Source::Stored, &beside()).is_empty());
}

#[test]
fn prepare_says_whether_the_relay_was_checked() {
    let now = Instant::now();
    assert_eq!(prepare(&prepared(now)).checked, None);
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, Checked::Registered), now);
    app.report(is_stored(OWN), now);
    assert_eq!(prepare(&app).checked, Some(true));
    let mut app = at_relay(now);
    let number = asks(&mut app, OWN, TOKEN, now);
    app.helper(answer(number, NOT_ASKED), now);
    app.action(Action::StoreAnyway, now);
    app.report(is_stored(OWN), now);
    assert_eq!(prepare(&app).checked, Some(false));
}

/// Nobody pressed anything when the answer came, and the list is where something else
/// was.
#[test]
fn a_start_that_an_answer_brings_holds_the_press_on_its_list() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna"], now);
    opens_settings(&mut app, now);
    app.action(Action::ForgetSetup, now);
    let forgotten = Report::SetupForgotten {
        failed: None,
        setup: SetupAtStart::Missing,
        beside: Vec::new(),
    };
    nothing(&app.report(forgotten, now));
    on_start(&app);
    let end = || Action::EndSession(named("anna"));
    app.action(end(), now);
    assert!(!is_ending(&app, "anna"));
    app.action(end(), now + LIST_HOLDS_PRESSES);
    assert!(is_ending(&app, "anna"));
}

/// The disk can answer while a session is in view, where there is no place to say what
/// went wrong.
#[test]
fn what_the_disk_could_not_do_is_said_on_start_after_a_session() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna"], now);
    opens_settings(&mut app, now);
    app.action(Action::ForgetSetup, now);
    let late = now + DISK_ANSWERS_WITHIN;
    app.action(Action::LeaveSettings, late);
    app.action(Action::ShowSession(named("anna")), late);
    work(&app);
    let forgotten = Report::SetupForgotten {
        failed: Some("why".to_owned()),
        setup: app.start.setup.clone(),
        beside: Vec::new(),
    };
    nothing(&app.report(forgotten, late));
    work(&app);
    app.action(Action::LeaveSettings, late);
    let [problem] = &on_start(&app).problems[..] else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(problem.sentence, Text::SetupNotForgotten);
    // The same of the prompt of Windows, and once.
    let mut app = with_sessions(&["anna"], now);
    app.start.can_elevate = true;
    app.action(Action::RestartElevated, now);
    app.action(Action::ShowSession(named("anna")), now);
    work(&app);
    let failed = Elevation::Failed("why".to_owned());
    app.report(Report::Elevation(failed), now);
    app.action(Action::LeaveSettings, now);
    assert_eq!(on_start(&app).problems.len(), 1);
}

fn opened() -> Record {
    opened_by(reach_audit::Side::Helper)
}

fn opened_by(side: reach_audit::Side) -> Record {
    Record::SessionOpened {
        side,
        session_id: SESSION_ID.into(),
        host_key: "key".into(),
        device_key: "key".into(),
        helper_label: "Dana".into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: None,
        version: "0".into(),
    }
}

fn command(seq: u64, text: impl Into<String>) -> Record {
    Record::CommandStarted {
        seq,
        shell: "bash".into(),
        text: text.into(),
        text_sha256: String::new(),
    }
}

fn command_ended(seq: u64, exit: Exit) -> Record {
    Record::CommandFinished {
        seq,
        exit,
        stdout_sha256: String::new(),
        stderr_sha256: String::new(),
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
    }
}

fn file(seq: u64, direction: Direction) -> Record {
    Record::TransferStarted {
        seq,
        direction,
        path: "/a".into(),
        force: false,
    }
}

fn file_ended(seq: u64) -> Record {
    Record::TransferFinished {
        seq,
        result: TransferResult::Done,
        size: 1,
        sha256: String::new(),
    }
}

fn session_closed() -> Record {
    Record::SessionClosed {
        reason: "helper disconnected".into(),
    }
}

/// What the clock of the log says when a test reads it.
const NOW_MS: u64 = 1_700_000_000_000;

fn log(name: &str, found: LogFound) -> HelperReport {
    let name = named(name);
    HelperReport::Log { name, found }
}

/// Records, each with how many milliseconds ago it was written.
fn records(name: &str, all: impl IntoIterator<Item = (u64, Record)>) -> HelperReport {
    let all = all.into_iter();
    HelperReport::Records {
        name: named(name),
        records: all.map(|(ago, record)| (NOW_MS - ago, record)).collect(),
        now_ms: NOW_MS,
        caught_up: true,
    }
}

fn log_stops(name: &str) -> HelperReport {
    HelperReport::LogStops {
        name: named(name),
        path: shown_line("/logs/mine.jsonl"),
    }
}

fn answered(name: &str, result: Result<(), EndFailed>) -> HelperReport {
    let name = named(name);
    HelperReport::EndAnswered { name, result }
}

fn over(name: &str, why: Option<Why>) -> HelperReport {
    let name = named(name);
    HelperReport::Over { name, why }
}

/// Of a reason that has a sentence.
fn ended_by(known: Ended) -> Option<Why> {
    Some(Why { known, line: None })
}

/// At work with the log of that session, which has these records.
fn with_log(now: Instant, all: impl IntoIterator<Item = (u64, Record)>) -> App {
    let mut app = at_work(now);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    nothing(&app.helper(records(MINE, all), now));
    app
}

#[track_caller]
fn work_screen(app: &App) -> &WorkScreen {
    match app.screen() {
        Screen::Work(screen) => screen,
        other => panic!("not Work: {other:?}"),
    }
}

#[track_caller]
fn being_ended(app: &App) -> &SessionEndingScreen {
    match app.screen() {
        Screen::SessionEnding(screen) => screen,
        other => panic!("no session is being ended: {other:?}"),
    }
}

#[track_caller]
fn the_end(app: &App) -> &HelperEndedScreen {
    match app.screen() {
        Screen::HelperEnded(screen) => screen,
        other => panic!("not the end of a helper's session: {other:?}"),
    }
}

#[track_caller]
fn asked_about(app: &App) -> Vec<&str> {
    match app.screen() {
        Screen::LeaveRunning(screen) => screen.names.iter().map(SessionName::as_str).collect(),
        other => panic!("nothing is asked: {other:?}"),
    }
}

/// The names of the sessions that are told to end.
fn told_to_end(effects: &[Effect]) -> Vec<&str> {
    let orders = helper_orders(effects).into_iter();
    let ends = orders.filter_map(|order| match order {
        HelperOrder::End(name) => Some(name.as_str()),
        _ => None,
    });
    ends.collect()
}

#[track_caller]
fn exits(effects: &[Effect]) {
    assert!(matches!(effects, [Effect::Exit]), "{effects:?}");
}

fn work_rows(app: &App) -> Vec<String> {
    let view = app.view().expect("a work view");
    let rows = view.copy_rows(0..usize::MAX);
    assert_eq!(rows.len(), view.rows());
    rows.iter().map(draw).collect()
}

fn said_on_start(app: &App) -> Vec<Text> {
    let problems = on_start(app).problems.iter();
    problems.map(|problem| problem.sentence).collect()
}

#[test]
fn work_shows_the_sentence_for_this_session_in_the_apps_language() {
    let now = Instant::now();
    let directory = || Some(whole("/run/reachshell"));
    let mut app = at_work(now);
    app.start.runtime_dir = directory();
    let Shipped::At(program) = app.start.program.clone() else {
        panic!("no program");
    };
    for language in [Language::De, Language::En] {
        let drawn = app.revision();
        app.action(Action::SetLanguage(language), now);
        assert!(app.revision() > drawn);
        let expected = agent_sentence(language, named(MINE), &program, directory().as_deref());
        let expected = expected.unwrap();
        assert!(expected.contains(MINE) && expected.contains("/run/reachshell"));
        assert_eq!(work_screen(&app).sentence.as_ref(), Ok(&expected));
        let effects = app.action(Action::CopyAgentSentence, now);
        assert!(
            matches!(&effects[..], [Effect::CopySentence(text)] if *text == expected),
            "{effects:?}"
        );
    }
    // None can be made, so there is none to copy.
    for program in [
        Shipped::At(whole("/a \"b\"/reachshell")),
        Shipped::Missing,
        Shipped::Translocated,
    ] {
        let mut app = at_work(now);
        app.start.program = program;
        app.tick(now);
        assert_eq!(work_screen(&app).sentence, Err(NoSentence));
        assert_eq!(offer(&app, Control::CopyAgentSentence), Some(false));
        nothing(&app.action(Action::CopyAgentSentence, now));
        assert_eq!(offer(&app, Control::Disconnect), Some(true));
    }
}

#[test]
fn work_has_the_controls_of_the_design() {
    let now = Instant::now();
    let mut app = with_log(now, [(0, opened()), (0, command(1, "ls"))]);
    let with_news = [
        Control::LanguageSwitch,
        Control::CopyAgentSentence,
        Control::Disconnect,
        Control::ShowLogFolder,
        Control::NewActivity,
        Control::Back,
    ]
    .map(|control| (control, true));
    let mut without = with_news.to_vec();
    without.retain(|(control, _)| *control != Control::NewActivity);
    assert_eq!(controls(&app), without);
    let top = None;
    nothing(&app.action(Action::Scrolled { at_end: false, top }, now));
    nothing(&app.helper(records(MINE, [(0, command(2, "ls"))]), now));
    assert_eq!(controls(&app), with_news);
    assert!(!app.view().unwrap().follows_end());
    nothing(&app.action(Action::FollowEnd, now));
    assert!(app.view().unwrap().follows_end());
    assert_eq!(controls(&app), without);
    let effects = app.action(Action::ShowLogFolder, now);
    assert!(matches!(effects[..], [Effect::ShowFolder(_)]));
    // There is no place for it here, and Start has one.
    nothing(&app.report(Report::FolderShown(Err("denied".into())), now));
    app.action(Action::LeaveSettings, now);
    assert_eq!(said_on_start(&app), [Text::FolderNotShown]);
}

#[test]
fn two_sessions_have_two_sentences_and_two_views() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna", "bert"], now);
    let sentence = |app: &App| work_screen(app).sentence.clone().unwrap();
    let goes_to = |app: &mut App, name| {
        app.action(Action::LeaveSettings, now);
        app.action(Action::ShowSession(named(name)), now);
        assert_eq!(work(app), named(name));
    };
    app.start.program = shipped();
    goes_to(&mut app, "anna");
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    assert!(app.view().is_none());
    nothing(&app.helper(log("anna", LogFound::One), now));
    let of_anna = [(0, opened()), (0, command(1, "of anna"))];
    nothing(&app.helper(records("anna", of_anna), now));
    let (first, rows) = (sentence(&app), work_rows(&app));
    assert!(rows.contains(&"> of anna".to_owned()), "{rows:?}");

    goes_to(&mut app, "bert");
    assert!(sentence(&app).contains("bert") && !sentence(&app).contains("anna"));
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    assert!(app.view().is_none(), "the rows of another session");
    // That one goes on behind this one.
    nothing(&app.helper(records("anna", [(0, command(2, "more"))]), now));
    assert!(app.view().is_none(), "the rows of another session");
    nothing(&app.helper(log("bert", LogFound::One), now));
    nothing(&app.helper(records("bert", [(0, opened())]), now));
    assert!(work_rows(&app).is_empty());

    goes_to(&mut app, "anna");
    assert_eq!(sentence(&app), first);
    let all = work_rows(&app);
    assert_eq!(all[..rows.len()], rows);
    assert!(all.contains(&"> more".to_owned()), "{all:?}");
}

#[test]
fn without_a_log_work_says_so_and_keeps_state_and_disconnect() {
    let now = Instant::now();
    let mut app = at_work(now);
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    let drawn = app.revision();
    nothing(&app.helper(log(MINE, LogFound::None), now));
    assert!(app.revision() > drawn, "the window would not know");
    // There is one look, and what comes of a log later is of none that it found.
    nothing(&app.helper(log(MINE, LogFound::One), now));
    let planted = [(0, opened()), (0, command(1, "planted"))];
    nothing(&app.helper(records(MINE, planted), now));
    nothing(&app.helper(log_stops(MINE), now));
    let screen = work_screen(&app);
    assert_eq!(screen.log, LogShown::NotFound);
    assert_eq!((screen.since, &screen.counts), (None, &None));
    assert!(app.view().is_none());
    assert!(screen.sentence.is_ok());
    assert_eq!(offer(&app, Control::Disconnect), Some(true));
    assert_eq!(offer(&app, Control::ShowLogFolder), Some(true));
}

/// Only what was found at the one look feeds a view, and only that of its session.
#[test]
fn records_of_no_log_that_was_found_are_not_shown() {
    let now = Instant::now();
    let planted = || records(MINE, [(0, opened()), (0, command(1, "planted"))]);
    // Before the look has come to anything.
    let mut app = at_work(now);
    nothing(&app.helper(planted(), now));
    nothing(&app.helper(log_stops(MINE), now));
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    assert!(work_rows(&app).is_empty());
    assert_eq!(work_screen(&app).counts, None);
    // Of a session that this run has nothing to do with, whatever it is called later.
    let mut app = with_sessions(&["anna"], now);
    nothing(&app.helper(log("anna", LogFound::One), now));
    nothing(&app.helper(records("anna", [(0, opened()), (0, command(1, "x"))]), now));
    app.action(Action::ShowSession(named("anna")), now);
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    assert!(app.view().is_none());
    // Another answer does not put another log in the place of the first.
    let mut app = with_log(now, [(0, opened()), (0, command(1, "true"))]);
    let rows = work_rows(&app);
    for found in [LogFound::None, LogFound::One] {
        nothing(&app.helper(log(MINE, found), now));
        assert_eq!(work_rows(&app), rows);
        assert_eq!(work_screen(&app).log, LogShown::Shown);
    }
}

/// A name is free again after its session.
#[test]
fn a_later_session_of_the_same_name_has_nothing_of_the_log_before() {
    let now = Instant::now();
    let goes = |app: &mut App| {
        app.action(Action::ShowSession(named("anna")), now + secs(5));
    };
    let mut app = with_sessions(&["anna"], now);
    goes(&mut app);
    nothing(&app.helper(log("anna", LogFound::One), now));
    nothing(&app.helper(
        records("anna", [(0, opened()), (0, command(1, "old"))]),
        now,
    ));
    assert!(!work_rows(&app).is_empty());
    app.action(Action::LeaveSettings, now);
    app.helper(listed(&[]), now);
    app.helper(listed(&["anna"]), now);
    goes(&mut app);
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    assert!(app.view().is_none());
}

/// It can have ended, and its name be taken again, between two looks for sessions.
#[test]
fn a_session_started_under_a_name_that_was_there_has_nothing_of_the_log_before() {
    let now = Instant::now();
    let mut app = with_log(now, [(0, opened()), (0, command(1, "old"))]);
    app.action(Action::LeaveSettings, now);
    app.action(Action::GiveHelp, now);
    let (mut app, number) = connecting_with(app, now);
    app.helper(started(number, MINE), now);
    app.helper(waited(MINE, Waited::Approved), now);
    assert_eq!(work_screen(&app).log, LogShown::Looking);
    assert!(app.view().is_none());
    let records = records(MINE, [(0, opened()), (0, command(1, "new"))]);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    nothing(&app.helper(records, now));
    assert_eq!(work_rows(&app)[1], "> new");
}

/// A look that misses the one on the screen takes nothing from it: what is said of it
/// itself counts.
#[test]
fn the_session_in_view_keeps_its_log_when_a_look_misses_it() {
    let now = Instant::now();
    let mut app = with_log(now, [(0, opened()), (0, command(1, "ls"))]);
    let rows = work_rows(&app);
    for _ in 0..3 {
        app.helper(listed(&[]), now);
        assert_eq!(work_rows(&app), rows);
        assert_eq!(work_screen(&app).log, LogShown::Shown);
    }
    app.action(Action::CloseWindow, now);
    assert_eq!(asked_about(&app), [MINE]);
}

#[test]
fn records_become_rows_and_counts() {
    let now = Instant::now();
    let all = [
        (9000, opened()),
        (8000, command(1, "ls")),
        (7000, command_ended(1, Exit::Code(0))),
        (6000, file(2, Direction::ToHost)),
        (5000, file_ended(2)),
        (4000, Record::InfoSent { seq: 3 }),
        (3000, command(4, "sleep")),
    ];
    let mut app = at_work(now);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    assert_eq!(work_screen(&app).log, LogShown::Reading);
    assert_eq!(work_screen(&app).since, None);
    let drawn = app.revision();
    nothing(&app.helper(records(MINE, all), now));
    assert!(app.revision() > drawn, "the window would not know");
    assert_eq!(
        work_rows(&app),
        [
            "# #1 · bash",
            "> ls",
            "# ended with code 0 · 1.0 s",
            "# #2 · File to the other computer",
            "> /a",
            "# transferred, 1 B",
            "# Your agent asked what kind of computer the other one is.",
            "# #4 · bash",
            "> sleep",
            "# Output appears when a command has ended.",
            "# running for 3 s …",
        ]
    );
    let counts = |app: &App| work_screen(app).counts.clone().unwrap();
    assert_eq!(work_screen(&app).log, LogShown::Shown);
    assert_eq!(work_screen(&app).since, Some(secs(9)));
    let expected = WorkCounts {
        lasted: secs(9),
        commands: 2,
        // One that runs is not stopped.
        stopped: 0,
        files_to_other: 1,
        files_from_other: 0,
    };
    assert_eq!(counts(&app), expected);
    // Time passes, and the rest comes.
    nothing(&app.tick(now + secs(2)));
    assert_eq!(work_screen(&app).since, Some(secs(11)));
    assert!(work_rows(&app).contains(&"# running for 5 s …".to_owned()));
    let rest = [
        (0, command_ended(4, Exit::TimedOut)),
        (0, file(5, Direction::FromHost)),
        (0, file_ended(5)),
        // Nobody knows of its begin.
        (0, file_ended(6)),
    ];
    nothing(&app.helper(records(MINE, rest), now + secs(2)));
    let expected = WorkCounts {
        lasted: secs(11),
        stopped: 1,
        files_from_other: 1,
        ..expected
    };
    assert_eq!(counts(&app), expected);
}

/// A file that replaces another goes either way: here the one that is replaced can be on the
/// helper's own computer.
#[test]
fn a_file_that_replaced_another_counts_for_the_way_it_went() {
    let now = Instant::now();
    let replaced = |seq| Record::TransferFinished {
        seq,
        result: TransferResult::Replaced,
        size: 1,
        sha256: String::new(),
    };
    let mut app = at_work(now);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    let all = [
        (9000, opened()),
        (8000, file(1, Direction::FromHost)),
        (7000, replaced(1)),
    ];
    nothing(&app.helper(records(MINE, all), now));
    let counts = |app: &App| {
        let counts = work_screen(app).counts.clone().unwrap();
        (counts.files_to_other, counts.files_from_other)
    };
    assert_eq!(counts(&app), (0, 1));
    let back = [(6000, file(2, Direction::ToHost)), (5000, replaced(2))];
    nothing(&app.helper(records(MINE, back), now));
    assert_eq!(counts(&app), (1, 1));
}

#[test]
fn a_long_log_says_that_it_is_being_read() {
    let now = Instant::now();
    let mut app = at_work(now);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    for (is_all, expected) in [(false, LogShown::Reading), (true, LogShown::Shown)] {
        let mut some = records(MINE, [(0, opened())]);
        if is_all {
            some = records(MINE, [(0, command(1, "ls"))]);
        }
        if let HelperReport::Records { caught_up, .. } = &mut some {
            *caught_up = is_all;
        }
        nothing(&app.helper(some, now));
        assert_eq!(work_screen(&app).log, expected);
    }
}

/// The clock can have been set back since, and a forged log can say anything.
#[test]
fn a_log_from_the_future_shows_ages_of_zero() {
    let now = Instant::now();
    let all = |times: [u64; 3]| HelperReport::Records {
        name: named(MINE),
        records: times
            .into_iter()
            .zip([opened(), command(1, "ls"), command_ended(1, Exit::Code(0))])
            .collect(),
        now_ms: NOW_MS,
        caught_up: true,
    };
    for times in [
        [NOW_MS + 60_000; 3],
        [u64::MAX; 3],
        [NOW_MS, u64::MAX, NOW_MS],
    ] {
        let mut app = at_work(now);
        nothing(&app.helper(log(MINE, LogFound::One), now));
        nothing(&app.helper(all(times), now));
        assert_eq!(work_screen(&app).since, Some(Duration::ZERO));
        let last = work_rows(&app).pop();
        assert_eq!(last.as_deref(), Some("# ended with code 0 · 0.0 s"));
    }
    // Nor does one of long before the computer was started stop anything.
    let mut app = at_work(now);
    nothing(&app.helper(log(MINE, LogFound::One), now));
    nothing(&app.helper(all([0, 0, NOW_MS]), now));
    assert_eq!(work_rows(&app).len(), 3);
    assert!(work_screen(&app).since.is_some());
}

const STOPS: &str = "# From here on the log cannot be shown: it is damaged or was changed.";

#[test]
fn where_the_log_stops_the_rows_before_stay_and_a_sentence_and_the_path_follow() {
    let now = Instant::now();
    let mut app = with_log(now, [(1000, opened()), (0, command(1, "ls"))]);
    let before = work_rows(&app);
    let drawn = app.revision();
    nothing(&app.helper(log_stops(MINE), now));
    assert!(app.revision() > drawn, "the window would not know");
    let mut expected = before.clone();
    expected.extend([STOPS.to_owned(), "> /logs/mine.jsonl".to_owned()]);
    assert_eq!(work_rows(&app), expected);
    // For good: neither more records, nor another end.
    nothing(&app.helper(records(MINE, [(0, command(2, "late"))]), now));
    nothing(&app.helper(log_stops(MINE), now));
    assert_eq!(work_rows(&app), expected);
    assert_eq!(work_screen(&app).log, LogShown::Shown);
    assert_eq!(work_screen(&app).counts.as_ref().unwrap().commands, 1);
    // The session does not depend on it.
    assert_eq!(offer(&app, Control::Disconnect), Some(true));
    nothing(&app.tick(now + secs(1)));
    assert_eq!(work_screen(&app).since, Some(secs(2)));

    // Whoever reads further up is not moved, and is told that there is more.
    let mut app = with_log(now, [(0, opened()), (0, command(1, "ls"))]);
    let top = app.view().unwrap().copy_rows(1..2)[0].id;
    let up = |top| Action::Scrolled { at_end: false, top };
    app.action(up(Some(top)), now);
    nothing(&app.helper(log_stops(MINE), now));
    assert_eq!(work_rows(&app), before);
    assert_eq!(app.view().unwrap().top(), Some(1));
    assert_eq!(offer(&app, Control::NewActivity), Some(true));
    app.action(Action::FollowEnd, now);
    assert_eq!(work_rows(&app), expected);
    // Each of these rows can be the one at the top.
    for row in [3, 4, 5] {
        let id = app.view().unwrap().copy_rows(row..row + 1)[0].id;
        app.action(up(Some(id)), now);
        assert_eq!(app.view().unwrap().top(), Some(row));
        assert_eq!(work_rows(&app), expected);
    }
}

#[test]
fn a_record_no_session_process_writes_ends_the_log() {
    let now = Instant::now();
    let long = "x".repeat(MAX_COMMAND_LEN + 1);
    let all = [
        (0, opened()),
        (0, command(1, "first")),
        (0, command(2, long)),
        (0, command(3, "second")),
    ];
    let mut app = with_log(now, all);
    // Not in the next report either.
    nothing(&app.helper(records(MINE, [(0, command(4, "third"))]), now));
    let rows = work_rows(&app);
    assert_eq!(rows[..2], ["# #1 · bash", "> first"]);
    assert_eq!(rows[4..], [STOPS]);
    assert_eq!(work_screen(&app).counts.as_ref().unwrap().commands, 1);
    // What was said first stays.
    nothing(&app.helper(log_stops(MINE), now));
    assert_eq!(work_rows(&app), rows);
}

/// A log of a session begins with its begin, has that once, and is the helper's.
#[test]
fn a_log_that_does_not_begin_as_one_has_no_rows() {
    let now = Instant::now();
    for first in [
        command(1, "planted"),
        session_closed(),
        opened_by(reach_audit::Side::Host),
    ] {
        let all = [(0, first), (0, opened()), (0, command(2, "planted"))];
        let app = with_log(now, all);
        assert_eq!(work_rows(&app), [STOPS]);
        let screen = work_screen(&app);
        assert_eq!((screen.since, &screen.counts), (None, &None));
    }
    let again = [
        (5000, opened()),
        (0, command(1, "ls")),
        (0, opened()),
        (0, command(2, "planted")),
    ];
    let app = with_log(now, again);
    let rows = work_rows(&app);
    assert_eq!((rows.len(), rows[4].as_str()), (5, STOPS));
    assert_eq!(work_screen(&app).since, Some(secs(5)));
}

/// A session process writes nothing after it.
#[test]
fn nothing_after_the_end_of_the_session_in_the_log_is_shown() {
    let now = Instant::now();
    let all = [
        (9000, opened()),
        (5000, command(1, "sleep")),
        (4000, session_closed()),
        (3000, command(2, "planted")),
    ];
    let mut app = with_log(now, all);
    nothing(&app.helper(records(MINE, [(0, command(3, "planted"))]), now));
    let rows = ["# #1 · bash", "> sleep", "# stopped"].map(str::to_owned);
    assert_eq!(work_rows(&app), rows);
    nothing(&app.tick(now + secs(60)));
    assert_eq!(work_screen(&app).since, Some(secs(5)));
    let counts = work_screen(&app).counts.as_ref().unwrap();
    assert_eq!((counts.commands, counts.stopped), (1, 1));
    // The task asks the session process, which may say that it goes on.
    nothing(&app.helper(log_stops(MINE), now));
    assert_eq!(work_rows(&app)[3..], [STOPS, "> /logs/mine.jsonl"]);
}

#[test]
fn a_forged_log_does_not_make_the_model_keep_every_file_that_is_on_its_way() {
    let now = Instant::now();
    let begun = (0..1000).map(|seq| (0, file(seq, Direction::ToHost)));
    let ends = (0..1000).map(|seq| (0, file_ended(seq)));
    let all: Vec<_> = [(0, opened())]
        .into_iter()
        .chain(begun)
        .chain(ends)
        .collect();
    let app = with_log(now, all);
    // As many as the view has.
    assert_eq!(
        work_screen(&app).counts.as_ref().unwrap().files_to_other,
        32
    );
}

#[test]
fn the_code_is_not_on_work() {
    let now = Instant::now();
    let mut app = at_code(now);
    app.helper(waited(MINE, Waited::Approved), now);
    let active = Some(SessionState::Active);
    nothing(&app.helper(state(MINE, active, Some(CODE)), now));
    nothing(&app.helper(log(MINE, LogFound::One), now));
    nothing(&app.helper(records(MINE, [(0, opened())]), now));
    assert!(app.helping.session.code.is_none());
    let code: String = CODE.iter().map(ToString::to_string).collect();
    let said = format!("{} {:?}", shown(&app), work_rows(&app));
    for said_so in [code, format!("{CODE:?}"), "123456".to_owned()] {
        assert!(!said.contains(&said_so), "{said}");
    }
}

#[test]
fn back_leaves_the_session_running_and_start_lists_it() {
    let now = Instant::now();
    let mut app = at_work(now);
    app.helper(listed(&[MINE]), now);
    let effects = app.action(Action::LeaveSettings, now);
    assert_eq!(in_view(&effects), Some(None));
    assert_eq!(effects.len(), 1, "{effects:?}");
    assert_eq!(names(&app), [MINE]);
    assert!(!is_ending(&app, MINE));
    app.action(Action::ShowSession(named(MINE)), now + LIST_HOLDS_PRESSES);
    assert_eq!(work(&app), named(MINE));
}

#[test]
fn disconnect_takes_every_press_and_asks_nothing() {
    let now = Instant::now();
    // In the moment in which the screen comes.
    for mut app in [at_code(now), at_work(now)] {
        let effects = app.action(Action::Disconnect, now);
        assert_eq!(told_to_end(&effects), [MINE]);
        assert_eq!(effects.len(), 1, "{effects:?}");
        let screen = being_ended(&app);
        assert_eq!(screen.names, [named(MINE)]);
        assert_eq!((screen.failed, screen.may_go_back), (None, false));
        assert!(!screen.closes);
        assert_eq!(controls(&app), [(Control::LanguageSwitch, true)]);
        assert_eq!(title(app.screen()), Text::Title);
        nothing(&app.action(Action::Disconnect, now));
        nothing(&app.action(Action::LeaveSettings, now));
        // The approval can come at that moment, and brings nothing back.
        nothing(&app.helper(waited(MINE, Waited::Approved), now));
        nothing(&app.helper(state(MINE, Some(SessionState::Active), None), now));
        being_ended(&app);
        let effects = app.helper(answered(MINE, Ok(())), now);
        assert_eq!(in_view(&effects), Some(None));
        assert_eq!(helper_ended(&app), Text::HelpEndedHere);
        // It is over, so nobody is asked about it.
        exits(&app.action(Action::CloseWindow, now));
    }
}

#[test]
fn an_end_that_is_not_answered_in_fifty_five_seconds_offers_back_and_says_it_may_still_run() {
    assert_eq!(END_ANSWERS_WITHIN, secs(55));
    assert_eq!(
        END_ANSWERS_WITHIN,
        IPC_REQUEST_TIMEOUT + IPC_DISCONNECT_TIMEOUT
    );
    let now = Instant::now();
    let over_at = now + END_ANSWERS_WITHIN;
    let ends = |is_listed: bool| {
        let mut app = at_work(now);
        if is_listed {
            app.helper(listed(&[MINE]), now);
        }
        app.action(Action::Disconnect, now);
        // That it is not found does not end the wait.
        if !is_listed {
            app.helper(listed(&[]), now);
        }
        app
    };
    for is_listed in [true, false] {
        let mut app = ends(is_listed);
        nothing(&app.tick(over_at.checked_sub(Duration::from_millis(1)).unwrap()));
        assert_eq!(being_ended(&app).failed, None);
        assert_eq!(offer(&app, Control::Back), None);
        let drawn = app.revision();
        nothing(&app.tick(over_at));
        assert!(app.revision() > drawn, "the window would not know");
        assert_eq!(being_ended(&app).failed, Some(EndFailed::NoAnswer));
        assert_eq!(offer(&app, Control::Back), Some(true));
        // It was read there, and is not said once more.
        app.helper(listed(&[MINE]), over_at);
        app.action(Action::LeaveSettings, over_at);
        assert!(said_on_start(&app).is_empty());
        assert!(!is_ending(&app, MINE));
        // And it can be tried again.
        let end = Action::EndSession(named(MINE));
        let later = over_at + LIST_HOLDS_PRESSES;
        assert_eq!(told_to_end(&app.action(end, later)), [MINE]);
    }
    // One that says so itself, and then an answer that comes after all.
    let mut app = ends(true);
    for why in [EndFailed::NoAnswer, EndFailed::OtherVersion] {
        nothing(&app.helper(answered(MINE, Err(why)), now));
        assert_eq!(being_ended(&app).failed, Some(why));
        assert!(being_ended(&app).may_go_back);
    }
    app.helper(answered(MINE, Ok(())), now);
    assert_eq!(helper_ended(&app), Text::HelpEndedHere);
}

#[test]
fn every_reason_for_an_end_has_its_sentence() {
    let now = Instant::now();
    let line = || Some(shown_line("something else"));
    let with = |known, line| Some(Why { known, line });
    for (why, sentence, row) in [
        (with(Ended::ByHost, None), Text::HelpEndedThere, None),
        (
            with(Ended::ConnectionLost, None),
            Text::HelpEndedConnectionLost,
            None,
        ),
        (with(Ended::Here, None), Text::HelpEndedHere, None),
        (
            with(Ended::LogNotWritten, None),
            Text::HelpEndedLogFailed,
            None,
        ),
        (
            with(Ended::NotApproved, None),
            Text::HelpEndedNoApproval,
            None,
        ),
        (
            with(Ended::Unknown, line()),
            Text::HelpEndedWithReason,
            Some("something else"),
        ),
        (with(Ended::Unknown, None), Text::HelpEndedUnknown, None),
        (None, Text::HelpEndedUnknown, None),
        // The sentence says it, in the language of the app.
        (with(Ended::ByHost, line()), Text::HelpEndedThere, None),
    ] {
        let says = |app: &App| {
            let end = the_end(app);
            assert_eq!(end.why, (sentence, Vec::new()));
            assert_eq!(end.line.as_ref().map(Shown::as_str), row);
            assert_eq!(end.log_folder, path(&app.start.log_folder));
        };
        let mut ending = at_work(now);
        ending.action(Action::Disconnect, now);
        for mut app in [at_work(now), ending] {
            let effects = app.helper(over(MINE, why.clone()), now);
            assert_eq!(in_view(&effects), Some(None));
            says(&app);
        }
        // That it is gone can be heard of before the reason is.
        let mut app = at_work(now);
        app.helper(state(MINE, None, None), now);
        assert_eq!(helper_ended(&app), Text::HelpEndedUnknown);
        nothing(&app.helper(over("another", with(Ended::Here, None)), now));
        nothing(&app.helper(over(MINE, None), now));
        assert_eq!(helper_ended(&app), Text::HelpEndedUnknown);
        nothing(&app.helper(over(MINE, why), now));
        says(&app);
        // A reason that is known stays.
        if sentence != Text::HelpEndedUnknown {
            nothing(&app.helper(over(MINE, with(Ended::Here, None)), now));
            nothing(&app.helper(waited(MINE, Waited::NotApproved), now));
            nothing(&app.helper(answered(MINE, Ok(())), now));
            says(&app);
        }
    }
    // Of a session that is not in view no screen says it, and it is off the list.
    let mut app = with_sessions(&["anna", "bert"], now);
    nothing(&app.helper(over("anna", ended_by(Ended::ByHost)), now));
    assert_eq!(names(&app), ["bert"]);
}

#[test]
fn the_end_has_the_counts_of_the_log_and_a_way_to_another_session() {
    let now = Instant::now();
    let all = [
        (9000, opened()),
        (8000, command(1, "ls")),
        (7000, command_ended(1, Exit::Code(0))),
        (6000, command(2, "sleep")),
    ];
    let mut app = with_log(now, all);
    app.helper(over(MINE, ended_by(Ended::ByHost)), now);
    let counts = WorkCounts {
        lasted: secs(9),
        commands: 2,
        // What ran was stopped by it.
        stopped: 1,
        files_to_other: 0,
        files_from_other: 0,
    };
    assert_eq!(the_end(&app).summary, Some(counts.clone()));
    assert!(app.view().is_none());
    nothing(&app.tick(now + secs(60)));
    assert_eq!(the_end(&app).summary, Some(counts.clone()));
    // The last of the log can be read after that.
    let rest = [(3000, command(3, "ls")), (2000, session_closed())];
    let drawn = app.revision();
    nothing(&app.helper(records(MINE, rest), now));
    assert!(app.revision() > drawn, "the window would not know");
    let counts = WorkCounts {
        lasted: secs(7),
        commands: 3,
        stopped: 2,
        ..counts
    };
    assert_eq!(the_end(&app).summary, Some(counts));
    let only = [
        Control::LanguageSwitch,
        Control::ShowLogFolder,
        Control::NewSession,
        Control::Close,
    ];
    assert_eq!(controls(&app), only.map(|control| (control, true)));
    nothing(&app.action(Action::NewSession, now));
    prepare(&app);
    // Without a log there is nothing to count.
    let mut app = at_work(now);
    app.helper(over(MINE, None), now);
    assert_eq!(the_end(&app).summary, None);
}

/// Another session goes on behind the end of this one, and its log is read.
#[test]
fn the_end_does_not_count_what_is_in_the_log_of_another_session() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna", "bert"], now);
    for name in ["anna", "bert"] {
        app.action(Action::LeaveSettings, now);
        app.action(Action::ShowSession(named(name)), now);
        nothing(&app.helper(log(name, LogFound::One), now));
        nothing(&app.helper(records(name, [(0, opened())]), now));
    }
    app.helper(over("bert", None), now);
    let summary = the_end(&app).summary.clone();
    assert_eq!(summary.as_ref().unwrap().commands, 0);
    nothing(&app.helper(records("anna", [(0, command(1, "ls"))]), now));
    assert_eq!(the_end(&app).summary, summary);
}

#[test]
fn closing_asks_only_about_sessions_of_this_run_and_names_them() {
    let now = Instant::now();
    // Nobody had any of them in view.
    exits(&with_sessions(&["anna", "bert"], now).action(Action::CloseWindow, now));

    let mut app = with_sessions(&["anna", "bert"], now);
    app.action(Action::ShowSession(named("bert")), now);
    app.action(Action::LeaveSettings, now);
    let on_start = app;
    let mut app = at_work(now);
    app.helper(listed(&["anna", MINE]), now);
    for (mut app, mine) in [(at_code(now), MINE), (app, MINE), (on_start, "bert")] {
        let effects = app.action(Action::CloseWindow, now);
        assert!(told_to_end(&effects).is_empty(), "{effects:?}");
        assert!(!effects.iter().any(|effect| matches!(effect, Effect::Exit)));
        assert_eq!(asked_about(&app), [mine]);
        assert_eq!(title(app.screen()), Text::Title);
        let only = [
            Control::LanguageSwitch,
            Control::EndAndClose,
            Control::LetGoOnAndClose,
            Control::Back,
        ];
        assert_eq!(controls(&app), only.map(|control| (control, true)));
        nothing(&app.action(Action::LeaveSettings, now));
        assert!(matches!(app.screen(), Screen::Start(_)));
        app.action(Action::CloseWindow, now);
        // It has ended meanwhile, so there is nothing to ask about.
        exits(&app.helper(over(mine, None), now));
    }

    // "Close" asks too, and both are named, by their names.
    let mut app = with_sessions(&["zoe", "anna", "bert"], now);
    for name in ["zoe", "anna", "bert"] {
        app.action(Action::ShowSession(named(name)), now);
        if name != "bert" {
            app.action(Action::LeaveSettings, now);
        }
    }
    app.helper(over("bert", ended_by(Ended::Here)), now);
    helper_ended(&app);
    nothing(&app.action(Action::Close, now));
    assert_eq!(asked_about(&app), ["anna", "zoe"]);
    let drawn = app.revision();
    nothing(&app.helper(listed(&["zoe", "bert"]), now));
    assert!(app.revision() > drawn, "the window would not know");
    assert_eq!(asked_about(&app), ["zoe"]);

    // What was being started is given up, as without the question.
    let mut app = with_sessions(&["anna"], now);
    app.start.program = shipped();
    app.action(Action::ShowSession(named("anna")), now);
    app.action(Action::LeaveSettings, now);
    app.action(Action::GiveHelp, now);
    let (mut app, number) = connecting_with(app, now);
    gives_up(&app.action(Action::CloseWindow, now), number);
    assert_eq!(asked_about(&app), ["anna"]);
}

/// The task can have looked for sessions before this one was there.
#[test]
fn a_session_that_has_just_begun_is_asked_about_although_the_last_look_missed_it() {
    let now = Instant::now();
    let mut app = at_code(now);
    app.action(Action::CloseWindow, now);
    nothing(&app.helper(listed(&[]), now));
    assert_eq!(asked_about(&app), [MINE]);
    // Two that miss it are no chance.
    exits(&app.helper(listed(&[]), now));
}

/// "anna" and "bert" in view before, and the window closed.
fn asked_about_two(now: Instant) -> App {
    let mut app = with_sessions(&["anna", "bert", "carl"], now);
    for name in ["anna", "bert"] {
        app.action(Action::ShowSession(named(name)), now);
        app.action(Action::LeaveSettings, now);
    }
    app.action(Action::CloseWindow, now);
    assert_eq!(asked_about(&app), ["anna", "bert"]);
    app
}

#[test]
fn end_and_close_closes_when_all_have_ended_and_stays_if_one_does_not() {
    let now = Instant::now();
    let ends = || {
        let mut app = asked_about_two(now);
        let effects = app.action(Action::EndAndClose, now);
        assert_eq!(told_to_end(&effects), ["anna", "bert"]);
        assert_eq!(effects.len(), 2, "{effects:?}");
        assert!(being_ended(&app).closes);
        assert_eq!(offer(&app, Control::Back), None);
        app
    };
    let mut app = ends();
    nothing(&app.helper(answered("carl", Ok(())), now));
    nothing(&app.helper(answered("anna", Ok(())), now));
    assert_eq!(being_ended(&app).names, [named("bert")]);
    exits(&app.helper(answered("bert", Ok(())), now));

    // One does not, whichever is heard of first.
    for order in [["anna", "bert"], ["bert", "anna"]] {
        let mut app = ends();
        for name in order {
            let result = if name == "bert" {
                Err(EndFailed::OtherVersion)
            } else {
                Ok(())
            };
            nothing(&app.helper(answered(name, result), now));
        }
        let screen = being_ended(&app);
        assert_eq!(screen.names, [named("bert")]);
        assert_eq!(screen.failed, Some(EndFailed::OtherVersion));
        assert_eq!(offer(&app, Control::Back), Some(true));
        // The next close closes, and so does its end.
        let mut back = ends();
        nothing(&back.tick(now + END_ANSWERS_WITHIN));
        assert_eq!(being_ended(&back).failed, Some(EndFailed::NoAnswer));
        exits(&back.helper(listed(&["carl"]), now + END_ANSWERS_WITHIN));
        exits(&app.action(Action::CloseWindow, now));
    }

    // One that was told to end before is not told again.
    let mut app = asked_about_two(now);
    app.action(Action::LeaveSettings, now);
    let end = Action::EndSession(named("anna"));
    assert_eq!(told_to_end(&app.action(end, now)), ["anna"]);
    nothing(&app.action(Action::CloseWindow, now));
    let effects = app.action(Action::EndAndClose, now);
    assert_eq!(told_to_end(&effects), ["bert"]);
}

#[test]
fn a_second_close_closes_and_lets_them_go_on() {
    let now = Instant::now();
    exits(&asked_about_two(now).action(Action::CloseWindow, now));
    exits(&asked_about_two(now).action(Action::LetGoOnAndClose, now));
    let mut app = asked_about_two(now);
    app.action(Action::EndAndClose, now);
    exits(&app.action(Action::CloseWindow, now));
    // While one is being ended without the window, the first close asks.
    let mut app = at_work(now);
    app.action(Action::Disconnect, now);
    app.action(Action::CloseWindow, now);
    assert_eq!(asked_about(&app), [MINE]);
    exits(&app.action(Action::CloseWindow, now));
}

#[test]
fn closing_with_a_host_asks_nothing_as_before() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna"], now);
    app.action(Action::ShowSession(named("anna")), now);
    app.action(Action::LeaveSettings, now);
    app.action(Action::GetHelp, now);
    let effects = app.action(Action::CloseWindow, now);
    assert!(matches!(effects[..], [Effect::Disconnect]), "{effects:?}");
    assert!(matches!(app.screen(), Screen::Closing));
    exits(&app.report(closed(true), now));
}

#[test]
fn restart_as_administrator_asks_nothing_about_sessions() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna"], now);
    app.start.can_elevate = true;
    app.action(Action::ShowSession(named("anna")), now);
    app.action(Action::LeaveSettings, now);
    let effects = app.action(Action::RestartElevated, now);
    assert!(matches!(effects[..], [Effect::RestartElevated]));
    exits(&app.report(Report::Elevation(Elevation::Started), now));
}

#[test]
fn an_end_on_start_that_fails_says_so_and_frees_the_row() {
    let now = Instant::now();
    let end = || Action::EndSession(named("bert"));
    let ends = || {
        let mut app = with_sessions(&["anna", "bert"], now);
        let effects = app.action(end(), now);
        assert_eq!(told_to_end(&effects), ["bert"]);
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert!(is_ending(&app, "bert"));
        app
    };
    let both = [Text::SessionNotEnded, Text::SessionOfOtherVersion];
    let late = now + END_ANSWERS_WITHIN;
    for (why, said) in [
        (Some(EndFailed::NoAnswer), &both[..1]),
        (Some(EndFailed::OtherVersion), &both[..]),
        (None, &both[..1]),
    ] {
        let mut app = ends();
        let drawn = app.revision();
        match why {
            Some(why) => nothing(&app.helper(answered("bert", Err(why)), late)),
            None => nothing(&app.tick(late)),
        }
        assert!(app.revision() > drawn, "the window would not know");
        assert_eq!(said_on_start(&app)[..1], both[..1]);
        if why.is_none() {
            assert_eq!(said_on_start(&app), said);
        }
        assert!(!is_ending(&app, "bert"));
        // The sentence moved the rows.
        nothing(&app.action(end(), late));
        let later = late + LIST_HOLDS_PRESSES;
        assert_eq!(told_to_end(&app.action(end(), later)), ["bert"]);
    }
    // In time, each says what it is, and once.
    for (why, said) in [
        (EndFailed::NoAnswer, &both[..1]),
        (EndFailed::OtherVersion, &both[..]),
    ] {
        let mut app = ends();
        for _ in 0..2 {
            nothing(&app.helper(answered("bert", Err(why)), now));
            assert_eq!(said_on_start(&app), said);
        }
        nothing(&app.tick(late));
        assert_eq!(said_on_start(&app), said);
        assert!(!is_ending(&app, "bert"));
    }
    // The person has gone on. Start says it once, also after a host.
    for goes_on in [Action::OpenSettings, Action::GetHelp] {
        let mut app = ends();
        app.action(goes_on, now);
        let before = shown(&app);
        nothing(&app.helper(answered("bert", Err(EndFailed::NoAnswer)), now));
        assert_eq!(shown(&app), before);
        app.action(Action::Cancel, now);
        app.report(closed(true), now);
        app.action(Action::LeaveSettings, now);
        // It is of that session, and stays as long as that is so.
        for _ in 0..2 {
            assert_eq!(said_on_start(&app), both[..1]);
            app.action(Action::OpenSettings, now);
            app.action(Action::LeaveSettings, now);
        }
        app.helper(listed(&["anna"]), now);
        assert!(said_on_start(&app).is_empty());
    }
    // Behind a host that was cancelled too, whose closing brings the list back.
    let mut app = ends();
    app.action(Action::GetHelp, now);
    app.action(Action::Cancel, now);
    let before = shown(&app);
    nothing(&app.helper(answered("bert", Err(EndFailed::NoAnswer)), now));
    assert_eq!(shown(&app), before);
    app.report(closed(true), now);
    assert_eq!(said_on_start(&app), both[..1]);
    // And one that has ended is off the list.
    let mut app = ends();
    nothing(&app.helper(answered("bert", Ok(())), now));
    assert_eq!(names(&app), ["anna"]);
}

/// Everything else of a log, which anybody can have written.
#[test]
fn no_debug_says_what_is_in_a_log() {
    let report = records(MINE, [(0, opened()), (0, command(1, "the-secret"))]);
    let said = format!("{report:?}");
    assert!(
        said.contains("Records") && said.contains("records: 2"),
        "{said}"
    );
    assert!(
        !said.contains("the-secret") && !said.contains("123456"),
        "{said}"
    );
}

/// At Start with these, each told to end and not ended, as was answered.
fn not_ended(all: &[(&str, EndFailed)], now: Instant) -> App {
    let mut app = with_sessions(&["anna", "bert", "carl"], now);
    for (name, why) in all {
        let end = Action::EndSession(named(name));
        app.action(end, now);
        app.helper(answered(name, Err(*why)), now);
        // The sentence holds the presses.
        app.helping
            .moved(now.checked_sub(LIST_HOLDS_PRESSES).unwrap());
    }
    app
}

#[test]
fn that_a_session_did_not_end_is_said_until_it_has() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let said = [Text::SessionNotEnded];
    let ways: [fn(&mut App, Instant); 3] = [
        |app, now| drop(app.helper(answered("bert", Ok(())), now)),
        |app, now| drop(app.helper(over("bert", None), now)),
        |app, now| drop(app.helper(listed(&["anna", "carl"]), now)),
    ];
    for (at, ends) in ways.iter().enumerate() {
        let mut app = not_ended(&[("bert", EndFailed::NoAnswer)], now);
        // Found again, and of another one that ends nothing is taken back.
        app.helper(listed(&["anna", "bert", "carl"]), now);
        app.helper(answered("anna", Ok(())), now);
        assert_eq!(said_on_start(&app), said, "{at}");
        let end = Action::EndSession(named("bert"));
        let later = now + LIST_HOLDS_PRESSES;
        assert_eq!(told_to_end(&app.action(end, later)), ["bert"]);
        assert_eq!(said_on_start(&app), said, "{at}: it has not ended yet");
        let drawn = app.revision();
        ends(&mut app, later);
        assert!(app.revision() > drawn, "{at}: the window would not know");
        assert!(said_on_start(&app).is_empty(), "{at}");
        // What stood above the rows is gone, and they moved.
        nothing(&app.action(Action::EndSession(named("carl")), later));
    }
    // While the person is elsewhere.
    for goes_on in [Action::OpenSettings, Action::GetHelp] {
        let mut app = not_ended(&[("bert", EndFailed::NoAnswer)], now);
        app.action(goes_on, now);
        app.helper(answered("bert", Ok(())), now);
        app.action(Action::Cancel, now);
        app.report(closed(true), now);
        app.action(Action::LeaveSettings, now);
        assert!(said_on_start(&app).is_empty());
    }
    // A Start that has just come has it from the first, and its rows stand where they are.
    let mut app = not_ended(&[("bert", EndFailed::NoAnswer)], now);
    app.action(Action::OpenSettings, now);
    app.action(Action::LeaveSettings, now);
    assert_eq!(said_on_start(&app), said);
    let end = Action::EndSession(named("bert"));
    assert_eq!(told_to_end(&app.action(end, now)), ["bert"]);
    // A later session of that name has nothing to do with it.
    let mut app = not_ended(&[("bert", EndFailed::NoAnswer)], now);
    app.start.program = shipped();
    app.action(Action::GiveHelp, now);
    let (mut app, number) = connecting_with(app, now);
    app.helper(started(number, "bert"), now);
    app.action(Action::LeaveSettings, now);
    assert!(said_on_start(&app).is_empty());
}

#[test]
fn of_two_sessions_that_did_not_end_it_is_said_until_both_have() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let both = [Text::SessionNotEnded, Text::SessionOfOtherVersion];
    for order in [["anna", "bert"], ["bert", "anna"]] {
        let of = [
            ("anna", EndFailed::NoAnswer),
            ("bert", EndFailed::OtherVersion),
        ];
        let mut app = not_ended(&of, now);
        assert_eq!(said_on_start(&app), both);
        app.helper(answered(order[0], Ok(())), now);
        // The second sentence is only about "bert".
        let left = if order[0] == "anna" { 2 } else { 1 };
        assert_eq!(said_on_start(&app), both[..left]);
        app.helper(answered(order[1], Ok(())), now);
        assert!(said_on_start(&app).is_empty());
    }
}

/// The sentence is not lost to another one that takes the place of what was said.
#[test]
fn what_else_is_said_on_start_stands_beside_that_a_session_did_not_end() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let mut app = not_ended(&[("bert", EndFailed::NoAnswer)], now);
    app.start.can_elevate = true;
    app.action(Action::RestartElevated, now);
    let failed = Elevation::Failed("denied".into());
    app.report(Report::Elevation(failed), now);
    let both = [Text::RestartFailed, Text::SessionNotEnded];
    assert_eq!(said_on_start(&app), both);
    app.helper(answered("bert", Ok(())), now);
    assert_eq!(said_on_start(&app), both[..1]);
}

/// The end screen after the driver has failed, and then closes it.
#[track_caller]
fn failed(mut app: App, now: Instant) -> crate::EndedScreen {
    app.driver_has_failed(now);
    // The driver says so of every host, also of none.
    app.report(closed(true), now);
    let Screen::Ended(ended) = app.screen().clone() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(ended.no_other_invite, Some(Text::NoOtherInvite));
    // Nobody could carry out an answer.
    exits(&app.action(Action::CloseWindow, now));
    ended
}

#[test]
fn a_failed_driver_does_not_deny_the_session_of_a_helper() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let mut on_start = at_work(now);
    on_start.action(Action::LeaveSettings, now);
    let mut is_over = at_work(now);
    is_over.helper(over(MINE, None), now);
    let (behind, _) = connecting_with(prepared(now), now);
    for app in [
        at_code(now),
        at_work(now),
        on_start,
        is_over,
        at_the_question(now),
        // One can have begun of it.
        behind,
        with_sessions(&["anna"], now),
    ] {
        let was = format!("{:?}", app.screen());
        let ended = failed(app, now);
        assert_eq!(ended.heading, Text::Title, "{was}");
        assert_eq!(ended.sentence, Text::EndProgramError, "{was}");
        assert_eq!((ended.reason, &ended.summary), (None, &None), "{was}");
        // No host ran here.
        assert_eq!(ended.access, Some(Text::NobodyHadAccess), "{was}");
    }
}

#[test]
fn a_failed_driver_says_that_a_session_that_was_told_to_end_may_still_run() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let mut on_the_list = with_sessions(&["anna"], now);
    on_the_list.action(Action::EndSession(named("anna")), now);
    let mut behind = with_sessions(&["anna"], now);
    behind.action(Action::EndSession(named("anna")), now);
    behind.action(Action::OpenSettings, now);
    let mut answered_already = at_a_session_that_ends(now);
    let other = Err(EndFailed::OtherVersion);
    answered_already.helper(answered(MINE, other), now);
    let other = Some(Text::SessionOfOtherVersion);
    for (app, reason) in [
        (at_a_session_that_ends(now), None),
        (on_the_list, None),
        (behind, None),
        (not_ended(&[("bert", EndFailed::NoAnswer)], now), None),
        (answered_already, other),
        (not_ended(&[("bert", EndFailed::OtherVersion)], now), other),
    ] {
        let ended = failed(app, now);
        assert_eq!(ended.heading, Text::Title);
        assert_eq!(ended.sentence, Text::SessionNotEnded);
        assert_eq!(ended.reason, reason);
    }
}

#[test]
fn a_failed_driver_says_what_it_did_where_no_session_of_a_helper_is_known() {
    let now = Instant::now();
    for app in [at_start(now), prepared(now)] {
        let ended = failed(app, now);
        assert_eq!(ended.heading, Text::NoSessionHeading);
        assert_eq!(ended.sentence, Text::EndProgramError);
        assert_eq!(ended.access, Some(Text::NobodyHadAccess));
    }
}

/// Whatever is known of a helper's session behind it.
#[test]
fn a_failed_driver_says_of_a_host_what_it_did() {
    let now = Instant::now();
    let host = |has_sessions: bool| {
        let mut app = at_start(now);
        if has_sessions {
            app = with_sessions(&["anna"], now);
        }
        app.action(Action::GetHelp, now);
        app
    };
    let says = |mut app: App| {
        app.driver_has_failed(now);
        let before = shown(&app);
        app.report(closed(true), now);
        (before, shown(&app))
    };
    assert_eq!(says(host(true)), says(host(false)));
    let ended = |has_sessions| {
        let mut app = host(has_sessions);
        app.report(Report::StartFailed(reach_host::HostError::Randomness), now);
        app
    };
    assert_eq!(says(ended(true)), says(ended(false)));
}

/// Its end screen is up, and keeps why it ended and what there was.
#[test]
fn a_failed_driver_leaves_the_end_of_a_host_whose_session_is_over() {
    let now = Instant::now();
    for has_sessions in [false, true] {
        let mut app = if has_sessions {
            with_sessions(&["anna"], now)
        } else {
            at_start(now)
        };
        app.action(Action::GetHelp, now);
        for event in [
            super::tests::invite_ready(),
            super::tests::request("dana"),
            super::tests::active(),
            super::tests::started(1),
            HostEvent::SessionEnded {
                reason: EndReason::HelperDisconnected,
            },
            super::tests::spent(SpendReason::SessionEnded),
        ] {
            app.event(event, now);
        }
        app.report(closed(true), now);
        let Screen::Ended(mut before) = app.screen().clone() else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(before.heading, Text::EndedHeading);
        assert_eq!(before.sentence, Text::EndHelperEnded);
        assert_eq!(before.access, Some(Text::NobodyHasAccess));
        assert_eq!(before.summary.as_ref().unwrap().commands, 1);
        before.no_other_invite = Some(Text::NoOtherInvite);
        assert_eq!(
            format!("{:?}", failed(app, now)),
            format!("{before:?}"),
            "sessions of the helper: {has_sessions}"
        );
    }
}

/// What was heard of a host is kept until the next one begins, and the screen is of that,
/// also if the person helps somebody by then. It is what it was without that.
#[test]
fn a_failed_driver_tells_of_the_host_before_also_beside_a_session_of_the_helper() {
    let now = Instant::now() + LIST_HOLDS_PRESSES;
    let back_from_a_host = || {
        let mut app = at_live(now);
        app.event(super::tests::started(1), now);
        app.event(super::tests::spent(SpendReason::SessionEnded), now);
        app.report(closed(true), now);
        app.action(Action::BackToStart, now);
        app
    };
    let expected = failed(back_from_a_host(), now);
    assert_eq!(expected.heading, Text::EndedHeading);
    assert_eq!(expected.access, Some(Text::NobodyHasAccess));
    assert_eq!(expected.summary.as_ref().unwrap().commands, 1);
    let ways: [fn(&mut App, Instant); 3] = [
        |app, now| drop(app.helper(listed(&["anna"]), now)),
        |app, now| {
            app.helper(listed(&["anna"]), now);
            app.action(Action::ShowSession(named("anna")), now + secs(2));
            assert_eq!(work(app), named("anna"));
        },
        // "The session could not be ended" would be read as said of the host's.
        |app, now| {
            app.helper(listed(&["anna"]), now);
            app.action(Action::EndSession(named("anna")), now + secs(2));
            assert!(is_ending(app, "anna"));
        },
    ];
    for way in ways {
        let mut app = back_from_a_host();
        way(&mut app, now);
        assert_eq!(format!("{:?}", failed(app, now)), format!("{expected:?}"));
    }
    // One that was cancelled is a host too.
    let cancelled = |has_sessions: bool| {
        let mut app = at_invite(now);
        app.action(Action::Cancel, now);
        app.report(closed(true), now);
        if has_sessions {
            app.helper(listed(&["anna"]), now);
        }
        failed(app, now)
    };
    assert_eq!(cancelled(true).heading, Text::NoSessionHeading);
    assert_eq!(
        format!("{:?}", cancelled(true)),
        format!("{:?}", cancelled(false))
    );
}

/// Of a start that failed nothing was heard, and the host before it is forgotten by then.
/// That one can have let somebody in.
#[test]
fn a_failed_driver_denies_no_access_of_a_host_that_is_forgotten() {
    let now = Instant::now();
    let mut app = at_live(now);
    app.event(super::tests::spent(SpendReason::SessionEnded), now);
    app.report(closed(true), now);
    app.action(Action::BackToStart, now);
    app.action(Action::GetHelp, now);
    let error = reach_host::HostError::Randomness;
    app.report(Report::StartFailed(error), now);
    app.action(Action::BackToStart, now);
    app.helper(listed(&["anna"]), now);
    let ended = failed(app, now);
    assert_eq!(ended.heading, Text::Title);
    assert_eq!(ended.access, Some(Text::NobodyHasAccess));
    assert!(ended.summary.is_none());
}

/// No host core says anything before a start that fails. If one did, it would be held.
#[test]
fn a_failed_driver_forgets_no_word_of_a_host_whose_start_failed() {
    let now = Instant::now();
    let says = |has_sessions: bool| {
        let mut app = at_start(now);
        app.action(Action::GetHelp, now);
        let reason = EndReason::HostDisconnected;
        app.event(HostEvent::SessionEnded { reason }, now);
        assert!(matches!(app.screen(), Screen::Starting));
        let error = reach_host::HostError::Randomness;
        app.report(Report::StartFailed(error), now);
        app.action(Action::BackToStart, now);
        if has_sessions {
            app.helper(listed(&["anna"]), now);
        }
        failed(app, now)
    };
    assert_eq!(says(true).heading, Text::NoSessionHeading);
    assert_eq!(format!("{:?}", says(true)), format!("{:?}", says(false)));
}
