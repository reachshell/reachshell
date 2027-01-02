//! The helper's side on Start, and the way back to it: the list of sessions, when it
//! is asked for, and that nothing of it reaches into the time of a host.

use std::time::{Duration, Instant};

use reach_host::SpendReason;

use super::tests::{
    at_approval, at_end, at_invite, at_live, at_start, nothing, offer, on_every_screen,
    opens_settings, start,
};
use super::*;
use crate::helping::LIST_HOLDS_PRESSES;
use crate::{Listed, SessionState};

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
