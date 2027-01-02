//! The helper's side on Start, and the way back to it: the list of sessions, when it
//! is asked for, and that nothing of it reaches into the time of a host. Then the
//! helper's relay, which is asked before it is stored.

use std::time::{Duration, Instant};

use reach_client::Checked;
use reach_host::SpendReason;
use reach_proto::ids::{AccessToken, RelayUrl};

use super::tests::{
    at_approval, at_end, at_invite, at_live, at_start, nothing, offer, on_every_screen,
    opens_settings, start,
};
use super::*;
use crate::helping::{LIST_HOLDS_PRESSES, MOST_ENTERED};
use crate::screen::{CameFrom, HelperRelayScreen, PrepareScreen, RelayEntry, relay_of};
use crate::{Listed, PROJECT_RELAY, SessionState};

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

/// The order itself comes with the code that ends a session.
#[test]
fn ending_a_session_on_start_stays_on_start_and_marks_the_row() {
    let now = Instant::now();
    let mut app = with_sessions(&["anna", "bert"], now);
    let before = app.revision();
    nothing(&app.action(Action::EndSession(named("anna")), now));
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
    let only_back = [(Control::LanguageSwitch, true), (Control::Back, true)];
    assert_eq!(controls(&app), only_back);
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
