//! Where the folder of the logs is, in an app that does not open it because it runs
//! elevated on Windows.

use reach_app::{Action, App, Report, Text};

use super::click;
use super::rows::{numbers, scroll, view, write_lines};
use crate::draw::scripted::{command, ended, ended_elevated, live, live_elevated};
use crate::draw::testing::{LANGUAGES, Window};

const FOLDER: &str = "C:\\Users\\anna\\AppData\\Local\\reachshell\\host";

/// The bar and "Disconnect" are where they are without it, and the person can read
/// and scroll the rows, however long the path is.
#[test]
fn a_live_view_with_the_folder_leaves_the_rows_and_the_bar_as_they_were() {
    for language in LANGUAGES {
        let disconnect = Text::Disconnect.in_language(language);
        let without = Window::of_app(live(language, "anna"));
        for (folder, whole) in [
            (FOLDER.to_owned(), true),
            (format!("C:\\{}", "a long name\\".repeat(400)), false),
        ] {
            let mut app = live_elevated(language, &folder);
            command(&mut app, 1, "count");
            write_lines(&mut app, 1, 0..300);
            let mut window = Window::of_app(app);
            for up in [0.0, 300.0] {
                scroll(&mut window, up);
                let button = window.control(disconnect).rect;
                assert_eq!(button, without.control(disconnect).rect);
                let sentence = window.text(Text::FolderNotOpenedElevated.in_language(language));
                assert!(sentence.clip.contains_rect(sentence.rect));
                let path = window.text(&folder);
                // Below the sentence, in letters of its own, and its begin in sight.
                assert!(path.monospace && !sentence.monospace);
                let gap = path.lines[0] - sentence.rect.bottom();
                assert!((0.0..15.0).contains(&gap), "{gap}");
                assert!(path.lines[0] + 15.0 < path.clip.bottom());
                assert_eq!(path.clip.contains_rect(path.rect), whole);
                assert!(path.clip.bottom() < view(&window).bottom());
                assert!(numbers(&window).len() >= 4, "{}", numbers(&window).len());
            }
            let show = window.control(Text::ShowLogFolder.in_language(language));
            assert!(!show.enabled);
        }
    }
}

/// The end names the log of this session too. Each of the two stands with what it
/// is, and both are in sight.
#[test]
fn an_end_says_which_path_is_the_log_and_which_the_folder() {
    for language in LANGUAGES {
        let window = Window::of_app(ended_elevated(language, FOLDER));
        let log = window.text("/logs/2026-12-31/one.jsonl");
        let name = window.text(Text::SummaryLog.in_language(language));
        assert!((log.rect.center().y - name.rect.center().y).abs() < 4.0);
        let sentence = window.text(Text::FolderNotOpenedElevated.in_language(language));
        let folder = window.text(FOLDER);
        assert!(sentence.rect.top() > log.rect.bottom() + 5.0);
        assert!((0.0..15.0).contains(&(folder.rect.top() - sentence.rect.bottom())));
        for one in [&sentence, &folder] {
            assert!(one.clip.contains_rect(one.rect), "{one:?}");
        }
    }
}

/// On both screens and for both reasons the button is beside the path, in sight
/// however long that is, and copies on a press and not before.
#[test]
fn the_path_is_copied_on_a_press_and_nothing_moves() {
    let long = format!("C:\\{}", "ein langer Name ü\\".repeat(300));
    for language in LANGUAGES {
        let [copy, copied] = [Text::CopyPath, Text::Copied].map(|text| text.in_language(language));
        let now = std::time::Instant::now();
        let failed = |mut app: App| {
            app.report(Report::FolderShown(Err("a long reason ".repeat(200))), now);
            app
        };
        for app in [
            live_elevated(language, FOLDER),
            live_elevated(language, &long),
            ended_elevated(language, FOLDER),
            ended_elevated(language, &long),
            failed(live(language, "anna")),
            failed(ended(language, "anna")),
        ] {
            let mut window = Window::of_app(app);
            let places = |window: &Window| {
                let controls = window.controls().into_iter();
                controls.map(|one| one.rect).collect::<Vec<_>>()
            };
            let before = places(&window);
            let button = window.control(copy);
            assert!(button.enabled && !button.focused);
            assert!(Window::window_rect().contains_rect(button.rect));
            for text in window.painted() {
                let over = text.rect.intersect(text.clip).intersect(button.rect);
                assert!(!over.is_positive() || text.text == copy, "{}", text.text);
            }
            window.pass(3.0);
            assert!(!window.actions().contains(&Action::CopyPath));
            assert_eq!(window.focused(), None);

            click(&mut window, copy);
            let mut actions = window.actions();
            actions.retain(|action| *action != Action::ClickInWindow);
            super::are(&actions, &[Action::CopyPath]);
            assert_eq!(window.control(copied).rect, button.rect);
            assert_eq!(places(&window), before);
            window.wait(std::time::Duration::from_secs(3));
            window.pass(0.5);
            assert!(window.has_text(copy) && !window.has_text(copied));
        }
    }
}
