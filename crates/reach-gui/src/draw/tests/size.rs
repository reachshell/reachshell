//! Where things stand when a note comes, on every screen, and in a window that is
//! smaller than the app wants it: a window manager may not ask.

use std::time::Instant;

use egui::{Rect, Vec2, vec2};
use reach_app::{Action, App, Frame, Language, Report, Screen, Text};

use super::rows::write_lines;
use super::{are, every_frame};
use crate::draw::scripted::{
    command, ended, ended_elevated, live, live_elevated, longest_labels, output,
};
use crate::draw::testing::{LANGUAGES, Window, frame_of};

/// What the page leaves free below it.
const BELOW: f32 = 14.0;

/// A folder with a short path, one that wraps, and one that has to scroll.
fn folders() -> [String; 3] {
    let user = r"C:\Users\Max Müller\AppData\Local\reachshell\Protokolle".to_owned();
    let long = format!("C:\\{}", "ein langer Name ü\\".repeat(300));
    ["/logs".to_owned(), user, long]
}

fn not_shown(mut app: App, why: &str) -> App {
    let now = Instant::now();
    app.report(Report::FolderShown(Err(why.to_owned())), now);
    app
}

/// The live view and the end, with each note about the folder, and with the line
/// about a failure of the program.
fn with_folder(language: Language) -> Vec<(&'static str, App)> {
    let mut apps = Vec::new();
    for folder in folders() {
        apps.push(("Live, elevated", live_elevated(language, &folder)));
        apps.push(("Ended, elevated", ended_elevated(language, &folder)));
        apps.push(("Live, a note", not_shown(live(language, "anna"), &folder)));
        apps.push(("Ended, a note", not_shown(ended(language, "anna"), &folder)));
        for end in [ended_elevated(language, &folder), ended(language, "anna")] {
            let mut end = not_shown(end, &folder);
            end.driver_has_failed(Instant::now());
            apps.push(("Ended, a note, the driver failed", end));
        }
    }
    apps
}

fn every_frame_and_folder(language: Language) -> Vec<(&'static str, Frame)> {
    let apps = with_folder(language).into_iter();
    let folders = apps.map(|(name, app)| (name, frame_of(&app)));
    every_frame(language).into_iter().chain(folders).collect()
}

#[test]
fn the_foot_of_every_screen_ends_at_the_same_height() {
    let edge = Window::window_rect().bottom() - BELOW;
    for language in LANGUAGES {
        for (name, frame) in every_frame_and_folder(language) {
            let has_buttons = match &frame.screen {
                Screen::Closing => false,
                Screen::SessionEnding(ending) => ending.may_go_back,
                _ => true,
            };
            let window = Window::of(frame);
            let bottoms = window.controls().into_iter().map(|one| one.rect.bottom());
            let last = bottoms.fold(f32::MIN, f32::max);
            assert!(
                !has_buttons || (last - edge).abs() < 0.1,
                "{name}, {language:?}: {last} and not {edge}"
            );
            for text in window.painted() {
                let seen = text.rect.intersect(text.clip);
                assert!(
                    !seen.is_positive() || seen.bottom() <= edge + 0.1,
                    "{name}, {language:?}: {} ends at {}",
                    text.text.chars().take(40).collect::<String>(),
                    seen.bottom()
                );
            }
        }
    }
}

/// What stands above the buttons stands apart from them, and from each other.
#[test]
fn nothing_in_the_foot_of_the_end_lies_over_another() {
    for language in LANGUAGES {
        for (name, app) in with_folder(language) {
            let window = Window::of_app(app);
            let show = window.control(Text::ShowLogFolder.in_language(language));
            let mut above = f32::MIN;
            for text in [Text::FolderNotShown, Text::NoOtherInvite] {
                let words = text.in_language(language);
                for text in window.texts(words) {
                    let seen = text.rect.intersect(text.clip);
                    assert!(seen.top() > above, "{name}: {words}");
                    above = seen.bottom();
                }
            }
            let copy = window.control(Text::CopyPath.in_language(language));
            assert!(copy.rect.bottom() + 5.0 < show.rect.top(), "{name}");
            assert!(above + 5.0 < show.rect.top(), "{name}");
        }
    }
}

/// A person who is about to press "Close" presses it.
#[test]
fn a_note_about_the_folder_moves_no_button_of_the_end() {
    let long = "a long reason ".repeat(200);
    for language in LANGUAGES {
        for driver_fails in [false, true] {
            for why in ["gone", &long] {
                let mut app = ended(language, "anna");
                if driver_fails {
                    app.driver_has_failed(Instant::now());
                }
                let mut window = Window::of_app(app);
                let places = |window: &Window| {
                    [Text::ShowLogFolder, Text::Close, Text::NewInvite]
                        .map(|text| window.control(text.in_language(language)).rect)
                };
                let before = places(&window);
                window.happens(|app, now| {
                    app.report(Report::FolderShown(Err(why.to_owned())), now);
                });
                window.pass(1.0);
                assert!(window.has_text(Text::FolderNotShown.in_language(language)));
                assert_eq!(places(&window), before, "{language:?}");
            }
        }
    }
}

/// The part of the harness that a window has, resized.
pub(super) fn resize(window: &mut Window, size: Vec2) {
    // The harness keeps 8 points free on each side.
    window.harness.set_size(size + vec2(16.0, 16.0));
    window.harness.step();
    window.harness.step();
}

const FULL: Vec2 = vec2(640.0, 480.0);

/// Heights and widths down to one point, by themselves and together.
fn sizes() -> Vec<Vec2> {
    let small = [
        1.0, 2.0, 5.0, 9.0, 14.0, 20.0, 27.0, 28.0, 33.0, 47.0, 48.0, 49.0, 60.0, 80.0, 100.0,
        130.0, 160.0, 200.0, 244.0, 260.0, 300.0, 400.0,
    ];
    let low = small.map(|height| vec2(FULL.x, height));
    let narrow = small.map(|width| vec2(width, FULL.y));
    let both = small.map(|side| vec2(side, side));
    [low, narrow, both].concat()
}

/// A live view with everything it can have: rows to scroll, output above them, and
/// where the folder is.
fn full_live(language: Language, elevated: bool) -> App {
    let mut app = if elevated {
        live_elevated(language, &folders()[2])
    } else {
        live(language, &longest_labels()[0])
    };
    command(&mut app, 1, "older");
    command(&mut app, 2, "count");
    write_lines(&mut app, 2, 0..300);
    output(&mut app, 1, false, "above\n");
    app
}

/// A panic would take the live view from the person.
#[test]
fn no_window_is_too_small_to_draw() {
    for language in LANGUAGES {
        let mut frames = every_frame_and_folder(language);
        // One of them for all sentences: they differ in nothing else.
        frames.dedup_by_key(|(name, _)| *name);
        for (_, frame) in frames {
            let mut window = Window::of(frame);
            for size in sizes() {
                resize(&mut window, size);
            }
        }
        for elevated in [false, true] {
            let mut window = Window::of_app(full_live(language, elevated));
            for size in sizes() {
                resize(&mut window, size);
                let middle = window.harness.ctx.content_rect().center();
                // Wheel, bar and keys count there too.
                for up in [30.0, -9000.0] {
                    window.frame_with(vec![egui::Event::PointerMoved(middle)]);
                    window.frame_with(vec![super::rows::wheel(up)]);
                }
                let right = middle + vec2(size.x / 2.0 - 29.0, 0.0);
                window.tap(right);
                window.pointer(right, true);
                window.frame_with(vec![egui::Event::PointerMoved(right + vec2(0.0, 5.0))]);
                window.pointer(right, false);
                for key in [egui::Key::Home, egui::Key::PageDown, egui::Key::End] {
                    window.frame_with(vec![super::key(key), super::let_go(key)]);
                }
            }
        }
    }
}

/// Whether nothing lies over this button but its own words.
fn is_free(window: &Window, words: &str, button: Rect) {
    for text in window.painted() {
        let over = text.rect.intersect(text.clip).intersect(button);
        let over = over.is_positive() && text.text != words;
        assert!(!over, "{} over {words} at {button:?}", text.text);
    }
}

/// In a low window what is above the buttons gives way to them.
#[test]
fn nothing_lies_over_the_buttons_at_the_bottom_of_a_low_window() {
    for language in LANGUAGES {
        let mut frames = every_frame_and_folder(language);
        frames.dedup_by_key(|(name, _)| *name);
        frames.push(("Live, rows", frame_of(&full_live(language, true))));
        for (_, frame) in frames {
            let mut window = Window::of(frame);
            for height in [140.0, 160.0, 180.0, 200.0, 230.0, 260.0, 300.0] {
                resize(&mut window, vec2(FULL.x, height));
                let lowest = Window::window_rect().top() + height - BELOW;
                let controls = window.controls().into_iter();
                for last in controls.filter(|one| (one.rect.bottom() - lowest).abs() < 0.1) {
                    is_free(&window, &last.name, last.rect);
                }
            }
        }
    }
}

/// Also in a view too low for the least of it.
#[test]
fn the_handle_of_the_bar_stays_within_it() {
    let mut window = Window::of_app(full_live(Language::En, false));
    let mut lowest = f32::MAX;
    for height in 120..300_u16 {
        resize(&mut window, vec2(FULL.x, f32::from(height)));
        if let Some(handle) = window.scroll_bar() {
            let way = window.scroll_way();
            assert!(way.contains_rect(handle), "{way:?} {handle:?}");
            assert!(handle.height() <= way.height() / 2.0 + 0.1);
            lowest = lowest.min(way.height());
        }
    }
    assert!(lowest < 20.0, "{lowest}");
}

/// It keeps its place to the upper and the right edge, and nothing lies over it.
#[test]
fn disconnect_stays_where_it_is_as_long_as_the_window_has_room_for_it() {
    for language in LANGUAGES {
        for (elevated, note) in [(false, false), (false, true), (true, false)] {
            let mut app = full_live(language, elevated);
            if note {
                app = not_shown(app, &folders()[2]);
            }
            let mut window = Window::of_app(app);
            let words = Text::Disconnect.in_language(language);
            let first = window.control(words).rect;
            for size in sizes() {
                resize(&mut window, size);
                let whole = Rect::from_min_size(Window::window_rect().min, size);
                let place = first.translate(vec2(size.x - FULL.x, 0.0));
                if !whole.contains_rect(place) {
                    continue;
                }
                let button = window.control(words);
                assert_eq!(button.rect, place, "{size:?}");
                is_free(&window, words, place);
                let inner = place.shrink(1.0);
                for at in [inner.left_top(), inner.center(), inner.right_bottom()] {
                    window.actions();
                    window.pointer(at, true);
                    window.pointer(at, false);
                    let mut actions = window.actions();
                    actions.retain(|action| {
                        !matches!(action, Action::ClickInWindow | Action::Scrolled { .. })
                    });
                    are(&actions, &[Action::Disconnect]);
                    window.turn_to(full_live(language, elevated));
                }
            }
        }
    }
}
