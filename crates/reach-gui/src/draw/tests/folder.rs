//! Where the folder of the logs is, in an app that does not open it because it runs
//! elevated on Windows.

use reach_app::Text;

use super::rows::{numbers, scroll, view, write_lines};
use crate::draw::scripted::{command, ended_elevated, live, live_elevated};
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
