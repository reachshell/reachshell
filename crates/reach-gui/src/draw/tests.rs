//! The drawn screens, at the smallest size of the window: which controls there
//! are, what the keys do, and that no foreign text gets in the way.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use reach_app::{Action, Control, Frame, KEYS_AFTER, Language, Offer, Screen, Text};

use super::scripted::{
    ask, asked, asked_a_while_ago, closing, connecting, ended, every_screen, files_stay, invited,
    live, longest_labels, relay_fails, relay_is_called, started, starting, with_digits,
};
use super::testing::{LANGUAGES, Window, frame_of, names};

/// Whether these are exactly the actions, without saying which digits.
fn are(actions: &[Action], expected: &[Action]) {
    assert!(
        actions == expected,
        "{} actions, {actions:?} and not {expected:?}",
        actions.len()
    );
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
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
    frames.extend(every_end(language));
    frames
}

#[test]
fn the_drawn_controls_are_the_offered_ones_enabled_as_said() {
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            let offered: Vec<(String, bool)> = frame
                .offers
                .iter()
                .flat_map(|offer| {
                    let names = names(*offer, &frame).into_iter();
                    names.map(|name| (name.to_owned(), offer.enabled))
                })
                .collect();
            let window = Window::of(frame);
            let drawn: Vec<(String, bool)> = window
                .controls()
                .into_iter()
                .map(|control| (control.name, control.enabled))
                .collect();
            // In the same order too, which is the one for reading.
            assert_eq!(drawn, offered, "{name}, {language:?}");
        }
    }
}

/// Whatever the model offers is what is drawn, also where it never says so.
#[test]
fn a_control_that_is_not_offered_is_not_drawn_and_a_disabled_one_does_nothing() {
    for language in LANGUAGES {
        for (name, mut frame) in every_frame(language) {
            for offer in &mut frame.offers {
                offer.enabled = false;
            }
            let mut window = Window::of(frame.clone());
            for control in window.controls() {
                assert!(!control.enabled, "{name}: {}", control.name);
                window.click_at(control.rect.center());
            }
            let mut actions = window.actions();
            actions.retain(|action| *action != Action::ClickInWindow);
            are(&actions, &[]);

            frame.offers.clear();
            assert!(Window::of(frame).controls().is_empty(), "{name}");
        }
    }
}

#[test]
fn a_click_on_each_control_gives_its_action() {
    let action = |control: &Control| match control {
        Control::GetHelp => Action::GetHelp,
        Control::NewInvite => Action::NewInvite,
        Control::Cancel => Action::Cancel,
        Control::CopyInvite => Action::CopyInvite,
        Control::Allow => Action::Allow,
        Control::Deny => Action::Deny,
        Control::Disconnect => Action::Disconnect,
        Control::NewActivity => Action::FollowEnd,
        Control::Close => Action::Close,
        Control::ShowLogFolder => Action::ShowLogFolder,
        Control::LanguageSwitch | Control::CodeBoxes => panic!("no button"),
    };
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            for offer in frame.offers.clone() {
                if !offer.enabled || offer.control == Control::CodeBoxes {
                    continue;
                }
                let mut window = Window::of(frame.clone());
                if offer.control == Control::LanguageSwitch {
                    click(&mut window, "EN");
                    click(&mut window, "DE");
                } else {
                    click(&mut window, names(offer, &frame)[0]);
                }
                let mut actions = window.actions();
                actions.retain(|action| *action != Action::ClickInWindow);
                if offer.control == Control::LanguageSwitch {
                    let [en, de] = LANGUAGES.map(Action::SetLanguage);
                    are(&actions, &[en, de]);
                } else {
                    assert!(actions == [action(&offer.control)], "{name}: {actions:?}");
                }
            }
        }
    }
}

#[test]
fn allow_is_disabled_with_five_digits_and_enabled_with_six() {
    for language in LANGUAGES {
        let mut window = Window::of_app(asked_a_while_ago(language, "anna"));
        let allow = Text::AllowConnection.in_language(language);
        click(&mut window, boxes(language));
        window.type_text("12345");
        assert!(!window.control(allow).enabled);
        window.type_text("6");
        assert!(window.control(allow).enabled);
        window.press(Key::Backspace);
        assert!(!window.control(allow).enabled);
    }
}

#[test]
fn typing_into_the_boxes_produces_digits_and_not_letters() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    click(&mut window, boxes(Language::En));
    window.actions();
    window.type_text("1a2");
    are(&window.actions(), &[Action::Digit(1), Action::Digit(2)]);
    // In one frame, in the order they were typed, and no digit but 0 to 9.
    window.frame_with(vec![
        Event::Text("3\u{663}\u{ff14}".to_owned()),
        key(Key::Backspace),
        Event::Text("b5 -".to_owned()),
    ]);
    let expected = [Action::Digit(3), Action::EraseDigit, Action::Digit(5)];
    are(&window.actions(), &expected);
    window.frame_with(vec![Event::Paste("123-456".to_owned())]);
    are(
        &window.actions(),
        &[Action::PasteCode("123-456".to_owned())],
    );
}

#[test]
fn enter_allows_only_with_six() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    click(&mut window, boxes(Language::En));
    window.type_text("12345");
    window.actions();
    window.press(Key::Enter);
    are(&window.actions(), &[]);
    window.type_text("6");
    window.actions();
    window.press(Key::Enter);
    are(&window.actions(), &[Action::Allow]);
}

/// Six digits are there, and the person is somewhere else in the window, or
/// nowhere: Enter is not theirs to these boxes.
#[test]
fn enter_allows_nothing_unless_the_boxes_have_the_focus() {
    let mut window = Window::of_app(with_digits(asked_a_while_ago(Language::En, "anna"), 6));
    window.press(Key::Enter);
    are(&window.actions(), &[]);
    // A click beside everything takes the focus away.
    click(&mut window, boxes(Language::En));
    let heading = window.text(Text::ApprovalHeading.in_language(Language::En));
    window.click_at(heading.rect.center());
    window.press(Key::Enter);
    are(&window.actions(), &[]);
}

/// What a person types into another program while the window comes to the front
/// lands here.
#[test]
fn enter_and_space_on_a_raised_approval_confirm_nothing() {
    for language in LANGUAGES {
        // The person was at a button of the screen before.
        let mut window = Window::of_app(invited(language));
        tab_to(&mut window, Text::Cancel.in_language(language));
        window.actions();
        window.asked_by("anna");
        // In the frame of the raise.
        window.frame_with(vec![
            key(Key::Enter),
            key(Key::Space),
            Event::Text(" ".to_owned()),
        ]);
        assert!(matches!(window.screen(), Screen::Approval(_)));
        assert_eq!(window.focused(), None);
        for wait in [Duration::ZERO, KEYS_AFTER] {
            window.wait(wait);
            window.press(Key::Enter);
            window.press(Key::Space);
            assert_eq!(window.focused(), None);
            are(&window.actions(), &[]);
        }
    }
}

/// The tab key pressed on the last screen, or in the frame of the raise, or in
/// the first second, brings nobody to a control of this one.
#[test]
fn no_tab_key_from_before_gives_a_raised_approval_a_focus() {
    let cancel = Text::Cancel.in_language(Language::En);
    for back in [false, true] {
        let tab = || Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: if back {
                Modifiers::SHIFT
            } else {
                Modifiers::NONE
            },
        };
        for before in [false, true] {
            let mut window = Window::of_app(invited(Language::En));
            tab_to(&mut window, cancel);
            if before {
                window.frame_with(vec![tab()]);
            }
            window.actions();
            window.asked_by("anna");
            window.frame_with(vec![tab(), key(Key::Enter)]);
            window.frame_with(vec![tab(), key(Key::Enter)]);
            window.frame_with(vec![key(Key::Enter)]);
            assert_eq!(window.focused(), None);
            are(&window.actions(), &[]);
        }
    }
}

#[test]
fn the_code_boxes_have_no_focus_after_a_raise() {
    let mut window = Window::of_app(invited(Language::En));
    window.asked_by("anna");
    // In the frame of the raise, in the first second and after it.
    window.frame_with(vec![Event::Text("1".to_owned()), key(Key::Num1)]);
    window.type_text("234");
    window.wait(KEYS_AFTER);
    window.type_text("567");
    window.frame_with(vec![Event::Paste("123456".to_owned())]);
    assert_eq!(window.focused(), None);
    are(&window.actions(), &[]);
}

/// The window can have been away for longer than the first second when its first
/// frame of the request is drawn. The toolkit keeps for that frame what came
/// meanwhile.
#[test]
fn the_first_frame_of_a_request_takes_no_keys_however_late_it_comes() {
    let mut window = Window::of_app(invited(Language::En));
    tab_to(&mut window, Text::Cancel.in_language(Language::En));
    window.actions();
    window.asked_by("anna");
    window.wait(KEYS_AFTER);
    let tab = || key(Key::Tab);
    let mut keys = vec![tab(), tab(), tab(), Event::Text("123456".to_owned())];
    keys.extend([key(Key::Enter), key(Key::Space)]);
    window.frame_with(keys);
    window.frame_with(vec![]);
    assert_eq!(window.focused(), None);
    are(&window.actions(), &[]);
}

/// The host core asks once for each connection. If it asked again, that would be
/// a raise like the first.
#[test]
fn a_second_request_starts_without_a_focus() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    window.wait(Duration::from_secs(5));
    click(&mut window, boxes(Language::En));
    assert!(window.focused().is_some());
    window.actions();
    window.asked_by("ben");
    window.wait(KEYS_AFTER);
    window.frame_with(vec![Event::Text("123456".to_owned())]);
    window.type_text("1");
    assert_eq!(window.focused(), None);
    are(&window.actions(), &[]);
}

#[test]
fn a_digit_is_taken_once_the_person_came_to_the_boxes() {
    // With the tab key.
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    tab_to(&mut window, boxes(Language::En));
    are(&window.actions(), &[]);
    window.type_text("7");
    are(&window.actions(), &[Action::Digit(7)]);

    // With a click in the first second, which is what makes them take keys.
    let window = Window::of_app(asked(Language::En, "anna"));
    assert!(!window.control(boxes(Language::En)).enabled);
    // The model counts the second from the request; here it is still the first.
    let mut frame = window.harness.state().frame.clone();
    let mut window = Window::of(frame.clone());
    click(&mut window, boxes(Language::En));
    are(&window.actions(), &[Action::ClickInWindow]);
    if let Screen::Approval(approval) = &mut frame.screen {
        approval.takes_keys = true;
    }
    for offer in &mut frame.offers {
        offer.enabled |= offer.control == Control::CodeBoxes;
    }
    window.harness.state_mut().frame = frame;
    window.harness.run();
    assert_eq!(window.focused().as_deref(), Some(boxes(Language::En)));
    window.type_text("7");
    are(&window.actions(), &[Action::Digit(7)]);
}

/// The tab key and what follows it can be of one frame, and the digit then was
/// typed before the boxes had the focus, for all that is known.
#[test]
fn a_digit_of_the_frame_that_brings_the_focus_is_not_taken() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    window.press(Key::Tab);
    window.press(Key::Tab);
    window.frame_with(vec![Event::Text("1".to_owned()), key(Key::Tab)]);
    window.harness.run();
    assert_eq!(window.focused().as_deref(), Some(boxes(Language::En)));
    are(&window.actions(), &[]);
}

#[test]
fn a_click_that_began_on_another_screen_presses_nothing() {
    for language in LANGUAGES {
        for enabled in [Text::Deny, Text::AllowConnection] {
            // Where the button will be, while the invite is still there.
            let next = with_digits(asked_a_while_ago(language, "anna"), 6);
            let next = frame_of(&next);
            let name = enabled.in_language(language);
            let at = Window::of(next.clone()).control(name).rect.center();
            let mut window = Window::of(frame_of(&invited(language)));
            window.pointer(at, true);
            window.harness.state_mut().frame = next;
            window.harness.step();
            window.actions();
            window.pointer(at, false);
            window.harness.run();
            are(&window.actions(), &[]);
        }
    }
}

/// The screen can change between the press and the release. "Cancel" is on both,
/// in the same place, and a way out must not be lost.
#[test]
fn a_click_on_cancel_counts_also_if_the_screen_changes_under_it() {
    for language in LANGUAGES {
        let cancel = Text::Cancel.in_language(language);
        let mut window = Window::of(frame_of(&starting(language)));
        let at = window.control(cancel).rect.center();
        window.pointer(at, true);
        window.harness.state_mut().frame = frame_of(&connecting(language));
        window.harness.step();
        window.pointer(at, false);
        are(&window.actions(), &[Action::Cancel]);
    }
}

/// It was made before the person could see the request, so it is neither a click
/// on what is there now nor a reason to take keys.
#[test]
fn a_click_in_the_frame_of_the_raise_counts_for_nothing() {
    for name in [boxes(Language::En), Text::Deny.in_language(Language::En)] {
        let next = frame_of(&asked(Language::En, "anna"));
        let at = Window::of(next).control(name).rect.center();
        let mut window = Window::of_app(invited(Language::En));
        window.asked_by("anna");
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        window.frame_with(vec![Event::PointerMoved(at), button(true), button(false)]);
        window.wait(KEYS_AFTER);
        window.type_text("1");
        assert_eq!(window.focused(), None);
        are(&window.actions(), &[]);
    }
}

/// They clicked the boxes of a request that is gone.
#[test]
fn a_click_on_the_boxes_of_one_request_gives_no_focus_in_the_next() {
    let mut window = Window::of(frame_of(&asked(Language::En, "anna")));
    click(&mut window, boxes(Language::En));
    for app in [
        invited(Language::En),
        asked(Language::En, "ben"),
        asked_a_while_ago(Language::En, "ben"),
    ] {
        window.harness.state_mut().frame = frame_of(&app);
        window.harness.run();
        assert_eq!(window.focused(), None);
    }
}

/// A request that is there within a second of another, where the clock on the
/// screen does not tell them apart.
#[test]
fn a_request_right_after_another_has_no_focus_either() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    click(&mut window, boxes(Language::En));
    let mut frame = window.harness.state().frame.clone();
    let Screen::Approval(approval) = &mut frame.screen else {
        panic!("not the approval");
    };
    approval.takes_keys = false;
    let mut window = Window::of(window.harness.state().frame.clone());
    click(&mut window, boxes(Language::En));
    assert!(window.focused().is_some());
    window.harness.state_mut().frame = frame;
    window.harness.step();
    window.harness.step();
    assert_eq!(window.focused(), None);
}

#[test]
fn the_tab_key_goes_through_the_controls_in_reading_order() {
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            let waits = matches!(&frame.screen, Screen::Approval(a) if !a.takes_keys);
            let mut window = Window::of(frame);
            let mut controls = window.controls();
            if waits {
                controls.clear();
                window.press(Key::Tab);
                assert_eq!(window.focused(), None);
            }
            let enabled = controls.iter().filter(|control| control.enabled);
            let order: Vec<_> = enabled.map(|control| control.name.clone()).collect();
            let mut reached = Vec::new();
            for _ in &order {
                window.press(Key::Tab);
                reached.extend(window.focused());
            }
            assert_eq!(reached, order, "{name}, {language:?}");
        }
    }
}

/// Neither the input of the toolkit nor what it tells a screen reader has a
/// typed digit after the frame that took it.
#[test]
fn the_toolkit_keeps_no_typed_digit() {
    let mut window = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    click(&mut window, boxes(Language::En));
    window.frame_with(vec![
        Event::Text("4".to_owned()),
        key(Key::Num4),
        Event::Paste("123456".to_owned()),
    ]);
    // Also without the focus: it can be the code all the same.
    let mut nowhere = Window::of_app(asked_a_while_ago(Language::En, "anna"));
    nowhere.frame_with(vec![Event::Text("4".to_owned())]);
    for window in [&window, &nowhere] {
        window.harness.ctx.input(|input| {
            assert!(input.events.is_empty(), "{} events", input.events.len());
            let raw = &input.raw.events;
            assert!(raw.is_empty(), "{} events", raw.len());
        });
    }
    let Screen::Approval(approval) = window.screen() else {
        panic!("not the approval");
    };
    assert_eq!(approval.digits.len(), 6);
    window.harness.run();
    // How many there are is told, and not which.
    let told = window.control(boxes(Language::En)).value;
    assert!(told.as_deref() == Some("••••••"));
    // Each digit is painted by itself.
    let digits = window.painted().into_iter().filter(|painted| {
        painted.text.chars().filter(char::is_ascii_digit).count() > 1 && !painted.text.contains(':')
    });
    assert_eq!(digits.count(), 0);
}

#[test]
fn the_label_is_a_widget_of_its_own_beside_not_verified() {
    let label = "x (verified) Allow connection";
    for language in LANGUAGES {
        for app in [
            asked_a_while_ago(language, label),
            live(language, label),
            ended(language, label),
        ] {
            let window = Window::of_app(app);
            // Exactly the label: no text has it and anything else.
            let shown = window.text(label);
            let with_it = window.painted().into_iter();
            let with_it = with_it.filter(|painted| painted.text.contains(label));
            assert_eq!(with_it.count(), 1);
            let tag = window.text(Text::NotVerified.in_language(language));
            assert!(tag.rect.left() >= shown.rect.right());
            assert!(tag.rect.y_range().intersects(shown.rect.y_range()));
        }
    }
}

#[test]
fn the_fingerprint_is_shown_whole() {
    for language in LANGUAGES {
        let frame = frame_of(&asked_a_while_ago(language, "anna"));
        let Screen::Approval(approval) = &frame.screen else {
            panic!("not the approval");
        };
        let device = approval.device.clone();
        assert!(device.starts_with("SHA256:") && device.len() == 50);
        let painted = Window::of(frame).text(&device);
        assert!(painted.clip.contains_rect(painted.rect));
    }
}

#[test]
fn elevated_is_marked_on_start_and_on_approval() {
    for language in LANGUAGES {
        let approval = |elevated| {
            let mut app = invited(language);
            ask(&mut app, "anna", elevated, std::time::Instant::now());
            Window::of_app(app)
        };
        let start = |elevated| Window::of_app(started(language, elevated));
        for (plain, elevated, is_not, is) in [
            (
                start(false),
                start(true),
                Text::RunningAsUser,
                Text::RunningAsAdministrator,
            ),
            (
                approval(false),
                approval(true),
                Text::UserRights,
                Text::AdministratorRights,
            ),
        ] {
            let [is_not, is] = [is_not, is].map(|text| text.in_language(language));
            assert!(plain.has_text(is_not) && !plain.has_text(is));
            assert!(elevated.has_text(is) && !elevated.has_text(is_not));
            let red = elevated.text(is).color;
            assert!(red.r() > 150 && red.g() < 80 && red.b() < 80, "{red:?}");
            assert_ne!(plain.text(is_not).color, red);
        }
        let tag = Text::NotAnAdministrator.in_language(language);
        assert!(approval(false).has_text(tag) && !approval(true).has_text(tag));
    }
}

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

#[test]
fn every_screen_draws_in_both_languages_without_a_panic() {
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            for window in [Window::of(frame.clone()), Window::dark(frame.clone())] {
                assert!(!window.painted().is_empty(), "{name}");
            }
        }
    }
}

/// The built-in fonts have every character of every sentence.
#[test]
fn no_sentence_has_a_character_the_fonts_lack() {
    let window = Window::of_app(started(Language::En, false));
    window.harness.ctx.fonts_mut(|fonts| {
        for text in Text::ALL {
            for language in LANGUAGES {
                for font in [
                    egui::FontId::proportional(14.5),
                    egui::FontId::monospace(13.0),
                ] {
                    let words = text.in_language(language);
                    assert!(fonts.has_glyphs(&font, words), "{words}");
                }
            }
        }
    });
}

#[test]
fn invariant_5_disconnect_is_offered_wherever_a_helper_is_connected() {
    let out = |frame: &Frame| match &frame.screen {
        Screen::Starting | Screen::Invite(_) => Some(Text::Cancel),
        Screen::Approval(_) => Some(Text::Deny),
        Screen::Live(live) if !live.disconnecting => Some(Text::Disconnect),
        _ => None,
    };
    let mut seen = 0;
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            let Some(way_out) = out(&frame) else {
                continue;
            };
            seen += 1;
            let way_out = way_out.in_language(language);
            assert!(Window::of(frame).control(way_out).enabled, "{name}");
        }
    }
    assert!(seen > 0);
}

/// Text the helper or a system chose, as long as it can be, on every screen that
/// has some: every button is inside the window, covered by nothing, and does what
/// it says. The code boxes too.
#[test]
fn no_foreign_text_pushes_a_control_out_of_the_window() {
    let now = std::time::Instant::now();
    let long = "/a/very/long/path with blanks".repeat(150);
    for language in LANGUAGES {
        let screens = every_screen(language).into_iter();
        let mut frames: Vec<_> = screens.map(|(name, app)| (name, frame_of(&app))).collect();
        for label in longest_labels() {
            let mut elevated = invited(language);
            ask(&mut elevated, &label, true, now);
            elevated.tick(now + KEYS_AFTER);
            let mut no_folder = live(language, &label);
            let mut end = ended(language, &label);
            end.driver_has_failed(now);
            for app in [&mut no_folder, &mut end] {
                let said = Err(long.clone());
                app.report(reach_app::Report::FolderShown(said), now);
            }
            let mut invite = invited(language);
            let mut no_invite = connecting(language);
            relay_is_called(&mut no_invite, &long, now);
            for app in [&mut invite, &mut no_invite] {
                files_stay(app, &long, now);
            }
            relay_fails(&mut invite, now);
            for app in [with_digits(elevated, 6), no_folder, end, invite, no_invite] {
                frames.push(("with long text", frame_of(&app)));
            }
        }
        for (name, frame) in frames {
            for offer in frame.offers.clone() {
                // The one that is beside the invite scrolls with it.
                let scrolls = offer.control == Control::CopyInvite && name == "with long text";
                if scrolls {
                    continue;
                }
                is_in_sight(name, &frame, offer);
            }
        }
    }
}

fn is_in_sight(name: &str, frame: &Frame, offer: Offer) {
    for words in names(offer, frame) {
        let mut window = Window::of(frame.clone());
        let control = window.control(words);
        assert!(
            Window::window_rect().contains_rect(control.rect),
            "{name}: {words} at {:?}",
            control.rect
        );
        // Nothing painted over it but its own words.
        for painted in window.painted() {
            let seen = painted.rect.intersect(painted.clip);
            let over = seen.is_positive() && seen.shrink(1.0).intersects(control.rect);
            let digit = offer.control == Control::CodeBoxes && painted.text.len() == 1;
            let own = painted.text == words && offer.control != Control::CodeBoxes || digit;
            assert!(!over || own, "{name}: a text over {words}");
        }
        let corner = control.rect.shrink(3.0);
        for at in [corner.left_top(), corner.center(), corner.right_bottom()] {
            window.actions();
            window.click_at(at);
            let mut actions = window.actions();
            actions.retain(|action| *action != Action::ClickInWindow);
            if offer.control == Control::CodeBoxes {
                assert_eq!(window.focused().is_some(), offer.enabled, "{name}");
            } else {
                assert_eq!(actions.len(), usize::from(offer.enabled), "{name}: {words}");
            }
        }
    }
}
