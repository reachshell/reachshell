//! "Restart as administrator": where it is offered, and what comes of each answer.

use std::time::Instant;

use super::tests::{at_start, nothing, offer, on_every_screen, opens_settings, start};
use super::*;

const SAID: &str = "The system cannot find the file specified. (os error 2)";

/// Start on a Windows where the app runs without the rights.
fn can_restart(now: Instant) -> App {
    let can_elevate = true;
    App::new(
        Start {
            can_elevate,
            ..start()
        },
        now,
    )
}

/// The prompt is there.
fn asked(now: Instant) -> App {
    let mut app = can_restart(now);
    let effects = app.action(Action::RestartElevated, now);
    assert!(
        matches!(effects[..], [Effect::RestartElevated]),
        "{effects:?}"
    );
    app
}

fn at_start_screen(app: &App) -> &StartScreen {
    match app.screen() {
        Screen::Start(start) => start,
        other => panic!("not Start: {other:?}"),
    }
}

#[test]
fn restart_is_offered_on_start_only_and_only_when_not_elevated() {
    let now = Instant::now();
    let mut offered = 0;
    // A host that was cancelled can still be there behind Start.
    let mut cancelled = can_restart(now);
    cancelled.action(Action::GetHelp, now);
    cancelled.action(Action::Cancel, now);
    let screens = || on_every_screen(now).into_iter();
    for elevated in [false, true] {
        for can_elevate in [false, true] {
            for mut app in screens() {
                app.start.elevated = elevated;
                app.start.can_elevate = can_elevate;
                let is_start = matches!(app.screen(), Screen::Start(_));
                let expected = (is_start && can_elevate && !elevated).then_some(true);
                let offer = offer(&app, Control::RestartElevated);
                assert_eq!(offer, expected, "{:?}", app.screen());
                offered += usize::from(offer.is_some());
                if offer.is_none() {
                    nothing(&app.action(Action::RestartElevated, now));
                }
            }
        }
    }
    assert_eq!(offered, 1);
    assert!(matches!(cancelled.screen(), Screen::Start(_)));
    assert_eq!(cancelled.host, HostIs::Ending);
    assert_eq!(offer(&cancelled, Control::RestartElevated), Some(false));
    nothing(&cancelled.action(Action::RestartElevated, now));
    cancelled.report(Report::HostClosed { in_time: true }, now);
    assert_eq!(offer(&cancelled, Control::RestartElevated), Some(true));
}

#[test]
fn restart_is_not_offered_off_windows() {
    let now = Instant::now();
    let mut app = at_start(now);
    assert!(!app.start.can_elevate);
    assert_eq!(offer(&app, Control::RestartElevated), None);
    nothing(&app.action(Action::RestartElevated, now));
}

/// The lock that says that the app is open is given up meanwhile, and the prompt
/// would be for an app that has a session by then.
#[test]
fn nothing_is_started_while_the_prompt_is_there() {
    let now = Instant::now();
    let mut app = asked(now);
    for control in [Control::GetHelp, Control::RestartElevated] {
        assert_eq!(offer(&app, control), Some(false), "{control:?}");
    }
    nothing(&app.action(Action::GetHelp, now));
    nothing(&app.action(Action::RestartElevated, now));
    // Nor by the way over the settings.
    opens_settings(&mut app, now);
    assert_eq!(offer(&app, Control::ReplaceSetup), Some(false));
    nothing(&app.action(Action::LeaveSettings, now));
    nothing(&app.action(Action::GetHelp, now));
    assert!(matches!(app.screen(), Screen::Start(_)));
    // The window closes all the same.
    let effects = app.action(Action::CloseWindow, now);
    assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
}

#[test]
fn a_refused_prompt_leaves_the_app_as_it_was() {
    let now = Instant::now();
    let before = can_restart(now);
    let mut app = asked(now);
    let drawn = app.revision();
    nothing(&app.report(Report::Elevation(Elevation::Refused), now));
    assert!(app.revision() > drawn, "the window does not hear of it");
    assert!(at_start_screen(&app).problems.is_empty());
    assert_eq!(app.offers(), before.offers());
    let effects = app.action(Action::GetHelp, now);
    assert!(
        matches!(
            effects[..],
            [Effect::StartHost, Effect::Helper(HelperOrder::Polls(false))]
        ),
        "{effects:?}"
    );
}

#[test]
fn another_failure_is_shown_with_the_systems_words_on_their_own_row() {
    let now = Instant::now();
    let mut app = asked(now);
    let failed = || Report::Elevation(Elevation::Failed(SAID.to_owned()));
    nothing(&app.report(failed(), now));
    let [problem] = &at_start_screen(&app).problems[..] else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(problem.sentence, Text::RestartFailed);
    assert!(problem.of.is_none());
    let rows: Vec<&str> = problem.rows.iter().map(Shown::as_str).collect();
    assert_eq!(rows, [SAID]);
    // It can be tried again, and then that is no longer said.
    let effects = app.action(Action::RestartElevated, now);
    assert!(
        matches!(effects[..], [Effect::RestartElevated]),
        "{effects:?}"
    );
    assert!(at_start_screen(&app).problems.is_empty());
}

#[test]
fn started_exits() {
    let now = Instant::now();
    let mut app = asked(now);
    let effects = app.report(Report::Elevation(Elevation::Started), now);
    assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
    // The window takes a moment to close, and the lock is the other one's.
    nothing(&app.action(Action::GetHelp, now));
    nothing(&app.action(Action::RestartElevated, now));
    let effects = app.action(Action::CloseWindow, now);
    assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
}

/// Of what nobody asked for nothing is believed, and no session ends by it.
#[test]
fn an_answer_to_no_restart_changes_nothing() {
    let now = Instant::now();
    for at in 0..on_every_screen(now).len() {
        for answer in [
            Elevation::Started,
            Elevation::Refused,
            Elevation::Failed(SAID.to_owned()),
        ] {
            let mut app = on_every_screen(now).remove(at);
            let before = format!("{:?}", app.screen());
            nothing(&app.report(Report::Elevation(answer), now));
            assert_eq!(format!("{:?}", app.screen()), before);
        }
    }
}

/// The person can go to the settings while the prompt is there. What came of it is
/// said there, and on Start, where they asked for it, when they are back.
#[test]
fn an_answer_that_comes_on_the_settings_is_not_lost() {
    let now = Instant::now();
    let on_settings = |answer| {
        let mut app = asked(now);
        opens_settings(&mut app, now);
        nothing(&app.report(Report::Elevation(answer), now));
        app
    };
    let said = |problems: &[Problem]| -> Vec<Text> {
        problems.iter().map(|problem| problem.sentence).collect()
    };
    let mut app = on_settings(Elevation::Failed(SAID.to_owned()));
    let Screen::Settings(settings) = app.screen() else {
        panic!("not the settings: {:?}", app.screen());
    };
    assert_eq!(said(&settings.problems), [Text::RestartFailed]);
    nothing(&app.action(Action::LeaveSettings, now));
    let problems = &at_start_screen(&app).problems;
    assert_eq!(said(problems), [Text::RestartFailed]);
    assert_eq!(problems[0].rows[0].as_str(), SAID);
    // Once.
    opens_settings(&mut app, now);
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(at_start_screen(&app).problems.is_empty());

    let mut app = on_settings(Elevation::Refused);
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(at_start_screen(&app).problems.is_empty());
    assert_eq!(offer(&app, Control::GetHelp), Some(true));

    let mut app = asked(now);
    opens_settings(&mut app, now);
    let effects = app.report(Report::Elevation(Elevation::Started), now);
    assert!(matches!(effects[..], [Effect::Exit]), "{effects:?}");
}
