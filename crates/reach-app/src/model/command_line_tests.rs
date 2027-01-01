//! "Set up command line": what is asked first, and what comes of each answer.

use std::time::Instant;

use super::tests::{at_start, nothing, offer, on_every_screen, opens_settings, start};
use super::*;

const SAID: &str = "Access is denied. (os error 5)";
const SHIPPED: &str = "/app/reachshell";
const TARGET: &str = "/home/bin/reachshell";
const LINE: &str = "a line";
const BY_HAND: SearchPath = SearchPath::ByHand {
    line: LINE,
    note: Text::CommandLineAddLineMac,
};

fn offered(replaces: bool, set_up_already: bool) -> CommandLine {
    let (shipped, target) = (Path::new(SHIPPED), Path::new(TARGET));
    CommandLine::offered(shipped, target, replaces, set_up_already)
}

/// The settings of an app that found this.
fn settings_with(command_line: CommandLine, now: Instant) -> App {
    let start = Start {
        command_line,
        ..start()
    };
    settings_of(start, now)
}

fn settings_of(start: Start, now: Instant) -> App {
    let elevated = start.elevated;
    let mut app = App::new(start, now);
    if elevated {
        // There is nothing to look at for it.
        nothing(&app.action(Action::OpenSettings, now));
    } else {
        opens_settings(&mut app, now);
    }
    app
}

fn command_line(app: &App) -> &CommandLine {
    match app.screen() {
        Screen::Settings(settings) => &settings.command_line,
        other => panic!("not the settings: {other:?}"),
    }
}

/// The controls of the screen but for the language, with whether each can be used.
fn controls(app: &App) -> Vec<(Control, bool)> {
    let offers = app.offers().into_iter().skip(1);
    offers.map(|one| (one.control, one.enabled)).collect()
}

/// "Set up" was pressed.
fn setting_up(start: Start, now: Instant) -> App {
    let mut app = settings_of(start, now);
    nothing(&app.action(Action::SetUpCommandLine, now));
    let effects = app.action(Action::ConfirmSetUp, now);
    assert!(
        matches!(
            effects[..],
            [Effect::SetUpCommandLine { may_replace: false }]
        ),
        "{effects:?}"
    );
    app
}

/// "Remove command line" was pressed, with something there.
fn removing(now: Instant) -> App {
    let mut app = settings_with(offered(true, true), now);
    let effects = app.action(Action::RemoveCommandLine, now);
    let asked_of_ours = Effect::RemoveCommandLine {
        although_other: false,
    };
    assert_eq!(format!("{effects:?}"), format!("{:?}", [asked_of_ours]));
    app
}

fn is_usual(app: &App) -> bool {
    matches!(command_line(app), CommandLine::Offered { .. })
}

#[test]
fn nothing_happens_before_the_panel_is_confirmed() {
    let now = Instant::now();
    let mut app = settings_with(offered(false, false), now);
    // Not by an action that no button there gives.
    for early in [Action::ConfirmSetUp, Action::ConfirmRemove] {
        nothing(&app.action(early, now));
        assert!(is_usual(&app));
    }
    nothing(&app.action(Action::SetUpCommandLine, now));
    assert!(matches!(command_line(&app), CommandLine::Asking { .. }));
    assert_eq!(
        controls(&app),
        [(Control::Cancel, true), (Control::ConfirmSetUp, true)]
    );
    // Cancelled: no host is told anything, and the settings are as before.
    nothing(&app.action(Action::Cancel, now));
    assert!(is_usual(&app));
    assert_eq!(app.host, HostIs::Absent);
    nothing(&app.action(Action::ConfirmSetUp, now));
    nothing(&app.action(Action::SetUpCommandLine, now));
    let effects = app.action(Action::ConfirmSetUp, now);
    assert!(
        matches!(
            effects[..],
            [Effect::SetUpCommandLine { may_replace: false }]
        ),
        "{effects:?}"
    );
    // Once.
    nothing(&app.action(Action::ConfirmSetUp, now));
}

#[test]
fn the_panel_names_both_paths_and_says_when_a_file_is_replaced() {
    let now = Instant::now();
    for is_there in [false, true] {
        for (search_path, expected) in [
            (SearchPath::Changed, Text::CommandLineChangesPath),
            (BY_HAND, Text::CommandLineChangesNoFiles),
        ] {
            let mut app = settings_of(
                Start {
                    command_line: offered(is_there, false),
                    search_path,
                    ..start()
                },
                now,
            );
            app.action(Action::SetUpCommandLine, now);
            let CommandLine::Asking {
                shipped,
                target,
                replaces,
                changes,
            } = command_line(&app)
            else {
                panic!("{:?}", app.screen());
            };
            assert_eq!((shipped.as_str(), target.as_str()), (SHIPPED, TARGET));
            assert_eq!(*replaces, is_there);
            assert_eq!(*changes, expected);
        }
    }
}

/// Of an app that is elevated nothing is believed: not what it was started with, nor
/// what is reported later.
#[test]
fn it_is_not_offered_when_elevated() {
    let now = Instant::now();
    let mut app = settings_of(
        Start {
            elevated: true,
            command_line: offered(true, true),
            ..start()
        },
        now,
    );
    app.report(Report::CommandLineIs(offered(true, true)), now);
    app.action(Action::LeaveSettings, now);
    app.action(Action::OpenSettings, now);
    assert!(matches!(command_line(&app), CommandLine::Elevated));
    for (control, action) in [
        (Control::SetUpCommandLine, Action::SetUpCommandLine),
        (Control::ConfirmSetUp, Action::ConfirmSetUp),
        (Control::RemoveCommandLine, Action::RemoveCommandLine),
        (Control::ConfirmRemove, Action::ConfirmRemove),
    ] {
        assert_eq!(offer(&app, control), None);
        nothing(&app.action(action, now));
    }
}

/// The sentence is drawn for this state (`reach-gui`).
#[test]
fn without_the_shipped_program_the_button_is_drawn_disabled_and_says_why() {
    let now = Instant::now();
    let mut app = settings_with(CommandLine::NotShipped, now);
    assert_eq!(offer(&app, Control::SetUpCommandLine), Some(false));
    assert_eq!(offer(&app, Control::RemoveCommandLine), None);
    nothing(&app.action(Action::SetUpCommandLine, now));
    nothing(&app.action(Action::ConfirmSetUp, now));
    assert!(matches!(command_line(&app), CommandLine::NotShipped));
}

#[test]
fn it_is_offered_in_the_settings_only() {
    let now = Instant::now();
    for mut app in on_every_screen(now) {
        let in_settings = matches!(app.screen(), Screen::Settings(_)).then_some(true);
        assert_eq!(offer(&app, Control::SetUpCommandLine), in_settings);
        if in_settings.is_none() {
            nothing(&app.action(Action::SetUpCommandLine, now));
        }
    }
}

/// A part of it is enough: an entry in the search path that was left alone.
#[test]
fn it_can_be_removed_when_something_of_it_is_there() {
    let now = Instant::now();
    for replaces in [false, true] {
        for set_up_already in [false, true] {
            let app = settings_with(offered(replaces, set_up_already), now);
            assert_eq!(offer(&app, Control::SetUpCommandLine), Some(true));
            let something = (replaces || set_up_already).then_some(true);
            assert_eq!(offer(&app, Control::RemoveCommandLine), something);
        }
    }
}

#[test]
fn on_unix_the_line_to_add_is_shown_with_copy() {
    let now = Instant::now();
    let search_path = BY_HAND;
    let mut app = setting_up(
        Start {
            search_path,
            ..start()
        },
        now,
    );
    nothing(&app.report(Report::CommandLineSetUp(Ok(SetUp::Done)), now));
    let is_copied = |app: &App| {
        let CommandLine::Done {
            done: Some(Text::CommandLineDone),
            line_to_add,
            note,
            copied,
        } = command_line(app)
        else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(*line_to_add, Some(LINE));
        assert_eq!(*note, Some(Text::CommandLineAddLineMac));
        *copied
    };
    assert!(!is_copied(&app));
    assert_eq!(
        controls(&app),
        [(Control::CopyLine, true), (Control::Back, true)]
    );
    let effects = app.action(Action::CopyLine, now);
    assert!(
        matches!(effects[..], [Effect::CopyText(LINE)]),
        "{effects:?}"
    );
    assert!(is_copied(&app));
    app.tick(now + COPIED_FOR);
    assert!(!is_copied(&app), "it is said for a moment");
    // Back is to the settings, and not past them.
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(is_usual(&app));
}

#[test]
fn on_windows_there_is_no_line_to_add() {
    let now = Instant::now();
    let mut app = setting_up(start(), now);
    app.report(Report::CommandLineSetUp(Ok(SetUp::Done)), now);
    assert!(matches!(
        command_line(&app),
        CommandLine::Done {
            line_to_add: None,
            note: Some(Text::CommandLineOpenTerminal),
            ..
        }
    ));
    assert_eq!(controls(&app), [(Control::Back, true)]);
    nothing(&app.action(Action::CopyLine, now));
}

/// The app lies where the copy would go. What is left to do is the same.
#[test]
fn nothing_is_said_to_be_copied_if_nothing_was() {
    let now = Instant::now();
    let mut app = setting_up(start(), now);
    app.report(Report::CommandLineSetUp(Ok(SetUp::WasThere)), now);
    assert!(matches!(
        command_line(&app),
        CommandLine::Done {
            done: None,
            note: Some(Text::CommandLineOpenTerminal),
            ..
        }
    ));
}

#[test]
fn a_failure_comes_back_and_is_shown() {
    let now = Instant::now();
    let is_said = |app: &App, expected: Text| {
        let CommandLine::Failed(Note { sentence, rows }) = command_line(app) else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(*sentence, expected);
        let rows: Vec<&str> = rows.iter().map(Shown::as_str).collect();
        assert_eq!(rows, [SAID]);
        assert_eq!(controls(app), [(Control::Back, true)]);
    };
    let mut app = setting_up(start(), now);
    nothing(&app.report(Report::CommandLineSetUp(Err(SAID.to_owned())), now));
    is_said(&app, Text::CommandLineFailed);
    let mut app = removing(now);
    nothing(&app.report(Report::CommandLineRemoved(Err(SAID.to_owned())), now));
    is_said(&app, Text::CommandLineNotRemoved);
    nothing(&app.action(Action::LeaveSettings, now));
    assert!(is_usual(&app));
}

#[test]
fn other_content_asks_a_second_time_naming_the_file() {
    let now = Instant::now();
    let mut app = removing(now);
    let other = || Report::CommandLineRemoved(Ok(Removed::OtherContent));
    nothing(&app.report(other(), now));
    let CommandLine::AskingToRemoveOther { target } = command_line(&app) else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(target.as_str(), TARGET);
    assert_eq!(
        controls(&app),
        [(Control::Cancel, true), (Control::ConfirmRemove, true)]
    );
    nothing(&app.action(Action::Cancel, now));
    assert!(is_usual(&app));
    nothing(&app.action(Action::ConfirmRemove, now));

    let mut app = removing(now);
    app.report(other(), now);
    let effects = app.action(Action::ConfirmRemove, now);
    let of_any = Effect::RemoveCommandLine {
        although_other: true,
    };
    assert_eq!(format!("{effects:?}"), format!("{:?}", [of_any]));
    nothing(&app.report(Report::CommandLineRemoved(Ok(Removed::Gone)), now));
    assert!(matches!(command_line(&app), CommandLine::Removed));
}

/// The person agreed to a copy where nothing was. They are asked about the file, and the
/// advice to end a running program, which is none for this, is not given.
#[test]
fn a_file_that_came_since_is_asked_about() {
    let now = Instant::now();
    let came = || Report::CommandLineSetUp(Ok(SetUp::FileCame));
    let mut app = setting_up(start(), now);
    nothing(&app.report(Report::CommandLineIs(offered(true, false)), now));
    nothing(&app.report(came(), now));
    let asks = command_line(&app);
    assert!(
        matches!(asks, CommandLine::Asking { replaces: true, .. }),
        "{asks:?}"
    );
    let effects = app.action(Action::ConfirmSetUp, now);
    assert!(
        matches!(
            effects[..],
            [Effect::SetUpCommandLine { may_replace: true }]
        ),
        "{effects:?}"
    );

    // The program beside the app went in the same moment: nothing to agree to.
    let mut app = setting_up(start(), now);
    app.report(Report::CommandLineIs(CommandLine::NotShipped), now);
    app.report(came(), now);
    assert!(matches!(command_line(&app), CommandLine::NotShipped));

    // Who went on is not left to think that it was done.
    let late = now + DISK_ANSWERS_WITHIN;
    let mut app = setting_up(start(), now);
    app.tick(late);
    app.action(Action::Cancel, late);
    app.action(Action::LeaveSettings, late);
    app.report(came(), late);
    let Screen::Start(start) = app.screen() else {
        panic!("not Start: {:?}", app.screen());
    };
    assert_eq!(start.problems[0].sentence, Text::CommandLineFailed);
}

/// What is offered next is what is there by then.
#[test]
fn the_settings_follow_what_was_found() {
    let now = Instant::now();
    let mut app = setting_up(start(), now);
    nothing(&app.report(Report::CommandLineIs(offered(true, true)), now));
    // The panel stays until the answer.
    assert!(matches!(command_line(&app), CommandLine::Asking { .. }));
    app.report(Report::CommandLineSetUp(Ok(SetUp::Done)), now);
    app.action(Action::LeaveSettings, now);
    assert_eq!(offer(&app, Control::RemoveCommandLine), Some(true));
    app.action(Action::SetUpCommandLine, now);
    let asks = command_line(&app);
    assert!(
        matches!(asks, CommandLine::Asking { replaces: true, .. }),
        "{asks:?}"
    );
}

/// Opening them asks for a look, and what comes of it is there at once. A panel stays.
#[test]
fn the_settings_look_again_when_they_are_opened() {
    let now = Instant::now();
    let mut app = settings_with(offered(true, true), now);
    for (found, can_remove) in [
        (offered(false, false), None),
        (offered(true, false), Some(true)),
        (CommandLine::NotShipped, None),
        (offered(false, false), None),
    ] {
        app.action(Action::LeaveSettings, now);
        opens_settings(&mut app, now);
        let revision = app.revision();
        let can_set_up = matches!(found, CommandLine::Offered { .. });
        nothing(&app.report(Report::CommandLineIs(found), now));
        assert_eq!(offer(&app, Control::RemoveCommandLine), can_remove);
        assert_eq!(offer(&app, Control::SetUpCommandLine), Some(can_set_up));
        assert!(app.revision() > revision, "the window is not told");
    }
}

/// A look can take its time on a slow disk, and the person be at the panel by then. A file
/// that it finds is not what they agreed to have replaced.
#[test]
fn only_what_the_panel_said_may_be_replaced() {
    let now = Instant::now();
    for said in [false, true] {
        let mut app = settings_with(offered(said, false), now);
        nothing(&app.action(Action::SetUpCommandLine, now));
        nothing(&app.report(Report::CommandLineIs(offered(!said, false)), now));
        assert!(
            matches!(command_line(&app), CommandLine::Asking { replaces, .. } if *replaces == said)
        );
        let effects = app.action(Action::ConfirmSetUp, now);
        assert!(
            matches!(effects[..], [Effect::SetUpCommandLine { may_replace }] if may_replace == said),
            "{effects:?}"
        );
    }
}

#[test]
fn while_it_is_done_nothing_else_can_be() {
    let now = Instant::now();
    let app = setting_up(start(), now);
    assert_eq!(
        controls(&app),
        [(Control::Cancel, false), (Control::ConfirmSetUp, false)]
    );
    let app = removing(now);
    for (control, enabled) in controls(&app) {
        let of_the_folder = matches!(control, Control::CopyPath | Control::ShowLogFolder);
        assert_eq!(enabled, of_the_folder, "{control:?}");
    }
    let mut app = removing(now);
    let other = Report::CommandLineRemoved(Ok(Removed::OtherContent));
    nothing(&app.report(other, now));
    assert_eq!(app.action(Action::ConfirmRemove, now).len(), 1);
    nothing(&app.action(Action::ConfirmRemove, now));
    assert_eq!(
        controls(&app),
        [(Control::Cancel, false), (Control::ConfirmRemove, false)]
    );
}

/// A disk that does not answer holds nobody, and a failure finds them.
#[test]
fn a_late_answer_is_said_where_the_person_is() {
    let now = Instant::now();
    let late = now + DISK_ANSWERS_WITHIN;
    let gone_to_start = || {
        let mut app = setting_up(start(), now);
        app.tick(late);
        let Screen::Settings(settings) = app.screen() else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(settings.problems[0].sentence, Text::DiskIsLate);
        nothing(&app.action(Action::Cancel, late));
        nothing(&app.action(Action::LeaveSettings, late));
        assert_eq!(offer(&app, Control::GetHelp), Some(false));
        app
    };
    let said = |app: &App| -> Vec<Text> {
        match app.screen() {
            Screen::Start(start) => start.problems.iter().map(|one| one.sentence).collect(),
            other => panic!("not Start: {other:?}"),
        }
    };
    let mut app = gone_to_start();
    assert_eq!(said(&app), [Text::DiskIsLate]);
    app.report(Report::CommandLineSetUp(Err(SAID.to_owned())), late);
    assert_eq!(said(&app), [Text::CommandLineFailed]);
    assert_eq!(offer(&app, Control::GetHelp), Some(true));
    let mut app = gone_to_start();
    app.report(Report::CommandLineSetUp(Ok(SetUp::Done)), late);
    assert_eq!(said(&app), Vec::<Text>::new());
}

#[test]
fn an_answer_that_nobody_waits_for_changes_no_screen() {
    let now = Instant::now();
    let answers = || {
        [
            Report::CommandLineSetUp(Ok(SetUp::Done)),
            Report::CommandLineSetUp(Ok(SetUp::FileCame)),
            Report::CommandLineSetUp(Err(SAID.to_owned())),
            Report::CommandLineRemoved(Ok(Removed::Gone)),
            Report::CommandLineRemoved(Ok(Removed::OtherContent)),
            Report::CommandLineRemoved(Err(SAID.to_owned())),
        ]
    };
    for at in 0..on_every_screen(now).len() {
        for answer in answers() {
            let mut app = on_every_screen(now).remove(at);
            let before = format!("{:?}", app.screen());
            nothing(&app.report(answer, now));
            assert_eq!(format!("{:?}", app.screen()), before);
        }
    }
    // Nor is one taken for the other.
    let mut app = setting_up(start(), now);
    app.report(Report::CommandLineRemoved(Ok(Removed::Gone)), now);
    assert!(matches!(command_line(&app), CommandLine::Asking { .. }));
}

/// The prompt can be there still, and the lock of the app is given up.
#[test]
fn nothing_is_set_up_while_the_app_is_being_restarted() {
    let now = Instant::now();
    let mut app = at_start(now);
    app.start.can_elevate = true;
    app.action(Action::RestartElevated, now);
    app.action(Action::OpenSettings, now);
    assert_eq!(offer(&app, Control::SetUpCommandLine), Some(false));
    nothing(&app.action(Action::SetUpCommandLine, now));
}
