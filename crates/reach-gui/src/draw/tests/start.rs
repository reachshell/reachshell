//! Start with both cards and the list of sessions, and the button that leads back to
//! it, at the smallest size of the window.

use std::time::Duration;

use egui::{Event, Key, Rect, vec2};
use reach_app::{
    Action, App, Elevation, Language, Report, Screen, SessionName, SessionState, Source, Text,
    Value, fill,
};

use super::setup::is_whole;
use super::{are, click};
use crate::draw::scripted::{
    SESSION, UNUSABLE_FILE, ended, finds, longest_relay, refused_by_the_relay, restarting,
    setup_for, started, started_with, with_an_unusable_file, with_sessions, without_a_relay,
};
use crate::draw::testing::{Drawn, LANGUAGES, Window};

/// More than are shown, by name.
fn many() -> Vec<String> {
    (0..40).map(|n| format!("anna-{n:02}")).collect()
}

fn all_active(names: &[String]) -> Vec<(&str, SessionState)> {
    let names = names.iter().map(String::as_str);
    names.map(|name| (name, SessionState::Active)).collect()
}

fn with_many(language: Language) -> App {
    with_sessions(language, false, &all_active(&many()))
}

fn ends(name: &str) -> Action {
    Action::EndSession(SessionName::parse(name).unwrap())
}

/// The buttons with these words, from top to bottom.
fn buttons(window: &Window, text: Text, language: Language) -> Vec<Drawn> {
    let mut controls = window.controls();
    controls.retain(|control| control.name == text.in_language(language));
    controls
}

/// The button in the row of this session.
fn in_row_of(window: &Window, name: &str, text: Text, language: Language) -> Drawn {
    let row = window.text(name).rect;
    let mut all = buttons(window, text, language);
    all.retain(|one| one.rect.y_range().intersects(row.y_range()));
    assert_eq!(all.len(), 1, "{name}");
    all.remove(0)
}

fn in_sight(window: &Window, text: Text, language: Language) -> Rect {
    let button = window.control(text.in_language(language)).rect;
    assert!(Window::window_rect().contains_rect(button), "{text:?}");
    button
}

#[test]
fn both_cards_and_a_session_are_whole_at_the_smallest_size() {
    for language in LANGUAGES {
        let say = |text: Text| text.in_language(language);
        for elevated in [false, true] {
            for (state, words) in [
                (SessionState::Pending, Text::SessionWaits),
                (SessionState::Active, Text::SessionConnected),
                (SessionState::Silent, Text::SessionSilent),
                (SessionState::Elevated, Text::SessionElevated),
            ] {
                let window = Window::of_app(with_sessions(language, elevated, &[(SESSION, state)]));
                let about = if elevated {
                    Text::GiveHelpElevated
                } else {
                    Text::GiveHelpAbout
                };
                for text in [
                    Text::StartHeading,
                    Text::GetHelpAbout,
                    about,
                    Text::SessionsHeading,
                    words,
                ] {
                    is_whole(&window, say(text));
                }
                is_whole(&window, "relay.example.org");
                is_whole(&window, SESSION);
                in_sight(&window, Text::GetHelp, language);
            }
        }
        // And what is said where there is no relay.
        let window = Window::of_app(without_a_relay(language));
        is_whole(&window, say(Text::NoRelayYet));
        let window = Window::of_app(with_an_unusable_file(language));
        for words in [
            UNUSABLE_FILE,
            say(Text::SettingNotRead),
            "permission denied",
        ] {
            is_whole(&window, words);
        }
    }
}

/// The two buttons are on one line and of one kind: neither side is the other's.
#[test]
fn the_two_cards_stand_side_by_side() {
    for language in LANGUAGES {
        for app in [started(language, false), without_a_relay(language)] {
            let window = Window::of_app(app);
            let [get, give] =
                [Text::GetHelp, Text::GiveHelp].map(|text| in_sight(&window, text, language));
            assert_eq!(get.y_range(), give.y_range());
            assert!(get.right() < give.left());
        }
    }
}

#[test]
fn a_session_can_be_ended_whatever_the_relay_is_called() {
    for language in LANGUAGES {
        let setup = setup_for(&longest_relay(), true);
        let mut app = started_with(language, false, &setup, Source::Stored);
        let all = many();
        finds(&mut app, &all_active(&all), std::time::Instant::now());
        let mut window = Window::of_app(app);
        is_whole(&window, &longest_relay());
        in_sight(&window, Text::GiveHelp, language);
        // Little of the list is left then, and it scrolls.
        window.press(Key::Tab);
        while window.focused().as_deref() != Some(Text::Disconnect.in_language(language)) {
            window.press(Key::Tab);
        }
        window.pass(1.0);
        let end = in_row_of(&window, &all[0], Text::Disconnect, language);
        window.click_at(end.rect.center());
        are(&window.actions(), &[ends(&all[0])]);
    }
}

#[test]
fn sessions_that_come_move_neither_card() {
    for language in LANGUAGES {
        let places = |app: App| {
            let window = Window::of_app(app);
            [Text::GetHelp, Text::GiveHelp, Text::Settings]
                .map(|text| in_sight(&window, text, language))
        };
        let without = places(started(language, false));
        let one = with_sessions(language, false, &[(SESSION, SessionState::Active)]);
        assert_eq!(places(one), without);
        assert_eq!(places(with_many(language)), without);
    }
}

/// Each row has buttons of its own. The last of them and the count of the rest are
/// reached with the wheel, and the buttons with the tab key too.
#[test]
fn every_session_of_a_long_list_can_be_reached() {
    for language in LANGUAGES {
        let all = many();
        let mut window = Window::of_app(with_many(language));
        assert_eq!(buttons(&window, Text::Disconnect, language).len(), 32);
        let second = in_row_of(&window, &all[1], Text::ShowSession, language);
        window.click_at(second.rect.center());
        let name = SessionName::parse(&all[1]).unwrap();
        are(&window.actions(), &[Action::ShowSession(name)]);

        // That led to the session.
        let mut window = Window::of_app(with_many(language));
        window.frame_with(vec![Event::PointerMoved(second.rect.center())]);
        window.frame_with(vec![super::rows::wheel(-9000.0)]);
        window.pass(1.0);
        let more = vec![("n", Value::Count(8))];
        is_whole(&window, &fill(&(Text::MoreSessions, more), language));
        is_whole(&window, &all[31]);
        let last = in_row_of(&window, &all[31], Text::Disconnect, language);
        window.click_at(last.rect.center());
        are(&window.actions(), &[ends(&all[31])]);

        let mut window = Window::of_app(with_many(language));
        let end = Text::Disconnect.in_language(language);
        let mut met = 0;
        while met < 20 {
            window.press(Key::Tab);
            met += usize::from(window.focused().as_deref() == Some(end));
        }
        window.pass(1.0);
        is_whole(&window, &all[19]);
        window.press(Key::Enter);
        are(&window.actions(), &[ends(&all[19])]);
    }
}

/// The state can change under the hand of the person. What they are about to press is
/// then still what it was.
#[test]
fn disconnect_of_a_session_stays_where_it_is_when_show_goes() {
    for language in LANGUAGES {
        let two = |state| [(SESSION, state), ("bert-1c2d", SessionState::Active)];
        let app = with_sessions(language, false, &two(SessionState::Active));
        let mut window = Window::of_app(app);
        let places = |window: &Window| {
            [SESSION, "bert-1c2d"]
                .map(|name| in_row_of(window, name, Text::Disconnect, language).rect)
        };
        let before = places(&window);
        for state in [SessionState::Silent, SessionState::Pending] {
            window.happens(|app, now| finds(app, &two(state), now));
            window.pass(0.5);
            assert_eq!(places(&window), before, "{state:?}");
        }
    }
}

/// So the model does not hold a press for it, also with a name that needs all the room.
#[test]
fn no_state_of_a_session_moves_the_row_below() {
    let long = "w".repeat(32);
    for language in LANGUAGES {
        for name in [SESSION, &long] {
            let two = |state| [(name, state), ("zoe-1c2d", SessionState::Active)];
            let place = |window: &Window| window.text("zoe-1c2d").rect;
            let app = with_sessions(language, false, &two(SessionState::Active));
            let mut window = Window::of_app(app);
            let before = place(&window);
            for state in [
                SessionState::Pending,
                SessionState::Silent,
                SessionState::Elevated,
                SessionState::Active,
            ] {
                window.happens(|app, now| finds(app, &two(state), now));
                window.pass(0.5);
                assert_eq!(place(&window), before, "{name}: {state:?}");
            }
            window.wait(Duration::from_secs(1));
            window.pass(1.1);
            let end = in_row_of(&window, name, Text::Disconnect, language);
            window.click_at(end.rect.center());
            are(&window.actions(), &[ends(name)]);
            is_whole(&window, Text::SessionBeingEnded.in_language(language));
            assert_eq!(place(&window), before, "{name} is being ended");
        }
    }
}

/// A sentence above the cards moves the list by nearly a row, so that the place of one
/// "Disconnect" is that of another.
#[test]
fn a_sentence_that_moves_the_list_lets_no_press_end_another_session() {
    let all = ["anna-3fa9", "bert-1c2d"];
    let both = all.map(|name| (name, SessionState::Active));
    for language in LANGUAGES {
        let mut app = restarting(language);
        finds(&mut app, &both, std::time::Instant::now());
        let mut window = Window::of_app(app);
        window.wait(Duration::from_secs(1));
        window.pass(1.1);
        let place =
            |window: &Window, name| in_row_of(window, name, Text::Disconnect, language).rect;
        let aimed_at = place(&window, all[1]).center();
        window.happens(|app, now| {
            let denied = Elevation::Failed("denied".to_owned());
            app.report(Report::Elevation(denied), now);
        });
        window.pass(0.1);
        assert!(place(&window, all[0]).contains(aimed_at));
        window.click_at(aimed_at);
        window.actions();
        let is_ending = |window: &Window| match window.screen() {
            Screen::Start(start) => start.sessions.iter().any(|row| row.ending),
            _ => panic!("not Start"),
        };
        assert!(!is_ending(&window));
        window.wait(Duration::from_secs(1));
        window.pass(1.1);
        window.click_at(aimed_at);
        window.actions();
        assert!(is_ending(&window));
    }
}

/// It takes the access away, and so it waits for nothing: not for the first second of
/// the screen, and not because the press before it was a moment ago.
#[test]
fn ending_a_session_takes_every_press() {
    let all = ["anna-3fa9", "bert-1c2d"];
    let both = all.map(|name| (name, SessionState::Active));
    let mut window = Window::quick(with_sessions(Language::En, false, &both));
    let places = all.map(|name| {
        let button = in_row_of(&window, name, Text::Disconnect, Language::En);
        button.rect.center()
    });
    click(&mut window, Text::Settings.in_language(Language::En));
    window.pass(1.1);
    window.actions();
    click(&mut window, Text::Back.in_language(Language::En));
    window.tap(places[0]);
    window.tap(places[1]);
    let expected = [Action::LeaveSettings, ends(all[0]), ends(all[1])];
    are(&window.actions(), &expected);
}

/// The longest name there can be, beside the longest state.
#[test]
fn a_long_name_of_a_session_leaves_its_buttons_alone() {
    let name = "w".repeat(32);
    for language in LANGUAGES {
        for state in [SessionState::Pending, SessionState::Silent] {
            let window = Window::of_app(with_sessions(language, false, &[(&name, state)]));
            is_whole(&window, &name);
            let text = window.text(&name).rect;
            let first = window.controls().into_iter().find(|one| {
                one.rect.y_range().intersects(text.y_range()) && one.rect.left() > text.left()
            });
            assert!(first.unwrap().rect.left() > text.right());
        }
    }
}

/// With everything that can stand beside it and above it.
#[test]
fn back_to_start_has_its_place_on_the_end_screen() {
    let now = std::time::Instant::now();
    for language in LANGUAGES {
        let mut everything = refused_by_the_relay(language);
        let gone = Err("it is gone".to_owned());
        everything.report(Report::FolderShown(gone), now);
        everything.driver_has_failed(now);
        for (app, works) in [
            (ended(language, "anna"), true),
            (refused_by_the_relay(language), true),
            (everything, false),
        ] {
            let mut window = Window::of_app(app);
            let back = in_sight(&window, Text::BackToStart, language);
            for other in window.controls() {
                let same = other.rect == back;
                let apart = !other.rect.expand2(vec2(5.0, 2.0)).intersects(back);
                assert!(same || apart, "{} lies over it", other.name);
                assert!(Window::window_rect().contains_rect(other.rect));
            }
            for text in window.painted() {
                let over = text.rect.intersect(text.clip).intersect(back).is_positive();
                let own = text.text == Text::BackToStart.in_language(language);
                assert!(!over || own, "{} lies over it", text.text);
            }
            click(&mut window, Text::BackToStart.in_language(language));
            let at_start = matches!(window.screen(), Screen::Start(_));
            assert_eq!(at_start, works);
            let expected: &[Action] = if works { &[Action::BackToStart] } else { &[] };
            are(&window.actions(), expected);
        }
    }
}
