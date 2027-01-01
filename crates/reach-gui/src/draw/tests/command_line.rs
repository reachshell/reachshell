//! The panels of "Set up command line".

use std::time::Instant;

use reach_app::{Action, App, CommandLine, Report, Text};

use super::{are, click};
use crate::draw::scripted::{self, LINE, settings_that_found};
use crate::draw::testing::{LANGUAGES, Window, frame_of, names};

/// Paths that need more room than the window has, and words of a system that do.
fn long_panels(language: reach_app::Language) -> Vec<App> {
    let now = Instant::now();
    let long = format!("/{}", "a long name with blanks/".repeat(150));
    let app = || {
        let long = std::path::Path::new(&long);
        let found = CommandLine::offered(long, long, true, true);
        settings_that_found(language, found)
    };
    let mut asking = app();
    asking.action(Action::SetUpCommandLine, now);
    let removes = |removed| {
        let mut app = app();
        app.action(Action::RemoveCommandLine, now);
        app.report(Report::CommandLineRemoved(removed), now);
        app
    };
    let other = removes(Ok(reach_app::Removed::OtherContent));
    vec![asking, other, removes(Err(long.clone()))]
}

/// However long it is, what is agreed to scrolls, and the way out stays in sight.
#[test]
fn a_long_path_moves_no_button_out() {
    for language in LANGUAGES {
        for app in long_panels(language) {
            let frame = frame_of(&app);
            let window = Window::of(frame.clone());
            for offer in &frame.offers {
                for name in names(*offer, &frame) {
                    let place = window.control(name).rect;
                    assert!(Window::window_rect().contains_rect(place), "{name}");
                }
            }
        }
    }
}

/// In the smallest window and at once: both paths, and every sentence above "Set up".
#[test]
fn what_will_happen_is_in_sight_above_the_button() {
    for language in LANGUAGES {
        for (name, app) in scripted::command_line(language) {
            let frame = frame_of(&app);
            let window = Window::of(frame);
            for text in window.painted() {
                let sight = text.clip.intersect(Window::window_rect());
                assert!(sight.contains_rect(text.rect), "{name}: {}", text.text);
            }
        }
    }
}

/// The panel comes by a press, and a second one out of habit agrees to nothing.
#[test]
fn a_panel_that_has_just_come_sets_nothing_up() {
    for language in LANGUAGES {
        let words = |text: Text| text.in_language(language);
        let found = settings_that_found(language, offered());
        let mut window = Window::quick(found);
        click(&mut window, words(Text::SetUpCommandLine));
        window.actions();
        let at = window.control(words(Text::SetUp)).rect.center();
        window.tap(at);
        are(&window.actions(), &[]);
        window.pass(0.6);
        window.tap(at);
        are(&window.actions(), &[Action::ConfirmSetUp]);
    }
}

/// A file came meanwhile, and the same panel now says that it is replaced. The second
/// press of a double click was not for that.
#[test]
fn a_panel_that_asks_again_has_just_come_too() {
    for language in LANGUAGES {
        let words = |text: Text| text.in_language(language);
        let mut window = Window::quick(settings_that_found(language, offered()));
        click(&mut window, words(Text::SetUpCommandLine));
        window.pass(0.6);
        let at = window.control(words(Text::SetUp)).rect.center();
        window.tap(at);
        are_last(&mut window, &[Action::ConfirmSetUp]);
        window.pass(0.4);
        window.happens(scripted::a_file_came);
        window.harness.step();
        assert!(window.has_text(words(Text::CommandLineReplaces)));
        window.tap(at);
        are(&window.actions(), &[]);
        window.pass(0.6);
        window.tap(at);
        are(&window.actions(), &[Action::ConfirmSetUp]);
    }
}

/// A late look finds something else than the settings show. What it takes away or brings
/// back moves the controls above, and nobody's hand is there by then.
#[test]
fn settings_that_a_look_has_changed_have_just_come_too() {
    let now = Instant::now();
    for language in LANGUAGES {
        let words = |text: Text| text.in_language(language);
        for [before, after] in [
            [offered(), CommandLine::NotShipped],
            [CommandLine::NotShipped, offered()],
        ] {
            let mut window = Window::quick(settings_that_found(language, before));
            window.happens(|app, _| {
                app.report(Report::CommandLineIs(after), now);
            });
            window.harness.step();
            let at = window.control(words(Text::ReplaceSetup)).rect.center();
            window.tap(at);
            are(&window.actions(), &[]);
            window.pass(0.6);
            window.tap(at);
            are(&window.actions(), &[Action::ReplaceSetup]);
        }
    }
}

/// Of what the person did so far, this was the last.
fn are_last(window: &mut Window, expected: &[Action]) {
    let actions = window.actions();
    are(&actions[actions.len() - expected.len()..], expected);
}

fn offered() -> CommandLine {
    let path = std::path::Path::new("/app/reachshell");
    CommandLine::offered(path, path, false, false)
}

/// It is the program's own, in the letters of what is typed into a terminal.
#[test]
fn the_line_is_drawn_as_it_is_to_be_typed() {
    for language in LANGUAGES {
        let screens = scripted::command_line(language);
        let (_, app) = screens
            .iter()
            .find(|(name, _)| *name == "Command line, done")
            .unwrap();
        let line = Window::of(frame_of(app)).text(LINE);
        assert!(line.monospace);
    }
}
