//! The drawn screens, at the smallest size of the window. Here is what the files
//! share.

mod above;
mod approval;
mod command_line;
mod ended;
mod every_screen;
mod folder;
mod helper_relay;
mod invite;
mod rows;
mod says;
mod setup;
mod shape;
mod size;
mod start;
mod turn;

use egui::{Event, Key, Modifiers};
use reach_app::{Action, Frame, Language, Screen, Text};

use crate::draw::scripted::{
    ended, every_screen, settings_with_each_problem, setup_with_each_problem,
};
use crate::draw::testing::{Window, frame_of};

/// Whether these are exactly the actions, without saying which digits.
fn are(actions: &[Action], expected: &[Action]) {
    assert!(
        actions == expected,
        "{} actions, {actions:?} and not {expected:?}",
        actions.len()
    );
}

fn key(key: Key) -> Event {
    key_event(key, true)
}

/// The end of [`key`].
fn let_go(key: Key) -> Event {
    key_event(key, false)
}

fn key_event(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn tab_to(window: &mut Window, name: &str) {
    for _ in 0..10 {
        window.press(Key::Tab);
        if window.focused().as_deref() == Some(name) {
            return;
        }
    }
    panic!("the tab key does not reach {name}");
}

fn boxes(language: Language) -> &'static str {
    Text::AskForCode.in_language(language)
}

fn click(window: &mut Window, name: &str) {
    let at = window.control(name).rect.center();
    window.click_at(at);
}

/// Every end screen there can be, by its sentence: over a session, without one,
/// and with the line for a failure of the program.
fn every_end(language: Language) -> Vec<(&'static str, Frame)> {
    let frame = frame_of(&ended(language, "anna"));
    let Screen::Ended(screen) = &frame.screen else {
        panic!("not the end");
    };
    let sentences = [
        Text::EndYouDisconnected,
        Text::EndDisconnectedHere,
        Text::EndHelperEnded,
        Text::EndConnectionLost,
        Text::EndHelperStalled,
        Text::EndTooManyRefusals,
        Text::EndNoLog,
        Text::EndLogFailed,
        Text::EndWindowCouldNotShow,
        Text::EndProgramError,
        Text::SpentYouRefused,
        Text::SpentYouDisconnected,
        Text::SpentNotAnswered,
        Text::SpentRefused,
        Text::SpentWrongCode,
        Text::SpentTooManyFailures,
        Text::SpentExpired,
        Text::SpentHelperLeft,
        Text::SpentConnectionLost,
        Text::SpentLogFailed,
        Text::SpentWindowCouldNotShow,
        Text::RelayRefusedAccess,
        Text::RelayNotReached,
        Text::StartAuditDir,
        Text::StartRunner,
        Text::StartRandomness,
        Text::NotClosedInTime,
    ];
    let with = |sentence| {
        let mut frame = frame.clone();
        let mut screen = screen.clone();
        screen.sentence = sentence;
        screen.reason = Some(Text::TroubleCertificateNotTrusted);
        frame.screen = Screen::Ended(screen);
        ("Ended, each sentence", frame)
    };
    sentences.into_iter().map(with).collect()
}

fn every_frame(language: Language) -> Vec<(&'static str, Frame)> {
    let screens = every_screen(language).into_iter();
    let mut frames: Vec<_> = screens.map(|(name, app)| (name, frame_of(&app))).collect();
    let setups = setup_with_each_problem(language, "/config/reachshell/relay_setup");
    let setups = setups.into_iter().map(|app| ("Setup, each problem", app));
    let settings = settings_with_each_problem(language).into_iter();
    let problems = setups.chain(settings.map(|app| ("Settings, each problem", app)));
    frames.extend(problems.map(|(name, app)| (name, frame_of(&app))));
    frames.extend(every_end(language));
    frames
}
