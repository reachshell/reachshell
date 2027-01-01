//! The wait for the end, and the end.

use reach_app::{Screen, Text};

use crate::draw::scripted::{closing, ended};
use crate::draw::testing::{LANGUAGES, Window, frame_of};

#[test]
fn the_closing_screen_offers_nothing_to_click() {
    for language in LANGUAGES {
        let window = Window::of_app(closing(language));
        assert!(window.has_text(Text::EndingTheSession.in_language(language)));
        let names: Vec<_> = window.controls().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["EN", "DE"]);
    }
}

#[test]
fn the_ended_screen_shows_the_log_as_a_path_on_its_own_row() {
    for language in LANGUAGES {
        let window = Window::of_app(ended(language, "anna"));
        let path = window.text("/logs/2026-12-31/one.jsonl");
        for other in window.painted() {
            let same_row = other.rect.y_range().intersects(path.rect.y_range());
            let name = Text::SummaryLog.in_language(language);
            assert!(
                !same_row || other.text == path.text || other.text == name,
                "{}",
                other.text
            );
        }
    }
}

/// What is known is on the screen, each on rows of its own; what is not known is
/// not there, and nothing says so.
#[test]
fn the_ended_screen_has_all_of_its_fields_and_makes_up_none() {
    for language in LANGUAGES {
        let mut app = ended(language, "anna");
        app.report(
            reach_app::Report::FolderShown(Err("it is gone".to_owned())),
            std::time::Instant::now(),
        );
        app.driver_has_failed(std::time::Instant::now());
        let mut frame = frame_of(&app);
        let Screen::Ended(screen) = &mut frame.screen else {
            panic!("not the end");
        };
        screen.reason = Some(Text::RelayConflict);
        screen.detail = screen.folder.as_ref().unwrap().rows.clone();
        screen.folder.as_mut().unwrap().rows.truncate(1);
        let words = |text: Text| text.in_language(language);
        let window = Window::tall(frame.clone());
        let mut above = f32::MIN;
        for text in [
            words(Text::EndedHeading),
            words(Text::EndHelperEnded),
            words(Text::RelayConflict),
            "it is gone",
            words(Text::NobodyHasAccess),
            words(Text::SummaryHelper),
            words(Text::FolderNotShown),
            words(Text::NoOtherInvite),
        ] {
            let rect = window.text(text).rect;
            assert!(rect.top() >= above, "{text}");
            above = rect.bottom();
        }

        let Screen::Ended(screen) = &mut frame.screen else {
            panic!("not the end");
        };
        screen.access = None;
        screen.no_other_invite = None;
        let window = Window::tall(frame);
        for text in [
            Text::NobodyHasAccess,
            Text::NobodyHadAccess,
            Text::NoOtherInvite,
        ] {
            assert!(!window.has_text(words(text)));
        }
    }
}

/// It is not why the host ended: it stands with the buttons, below a line, and a
/// good way from the sentence.
#[test]
fn why_there_is_no_other_invite_stands_apart_from_the_reason() {
    for language in LANGUAGES {
        let mut app = ended(language, "anna");
        app.driver_has_failed(std::time::Instant::now());
        let window = Window::of_app(app);
        let line = window.text(Text::NoOtherInvite.in_language(language));
        let sentence = window.text(Text::EndHelperEnded.in_language(language));
        let access = window.text(Text::NobodyHasAccess.in_language(language));
        let button = window.control(Text::NewInvite.in_language(language));
        assert!(sentence.rect.bottom() < access.rect.top());
        assert!(line.rect.top() > access.rect.bottom() + 40.0);
        assert!(button.rect.top() - line.rect.bottom() < 20.0);
    }
}
