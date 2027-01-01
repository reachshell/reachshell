//! The approval: the code boxes, and who asks.

use std::time::Duration;

use egui::{Event, Key};
use reach_app::{Action, Control, KEYS_AFTER, Language, Screen, Text, Value, fill};
use reach_host::HostEvent;
use reach_proto::ids::DeviceKeyFingerprint;

use super::{are, boxes, click, key, tab_to};
use crate::draw::scripted::{
    ask, asked, asked_a_while_ago, can_restart, invited, longest_labels, started, with_digits,
};
use crate::draw::testing::{LANGUAGES, Window, frame_of};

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
fn the_fingerprint_is_shown_whole() {
    for language in LANGUAGES {
        for label in longest_labels().into_iter().chain(["anna".to_owned()]) {
            let frame = frame_of(&asked_a_while_ago(language, &label));
            let Screen::Approval(approval) = &frame.screen else {
                panic!("not the approval");
            };
            let device = approval.device.clone();
            assert_eq!(device, DeviceKeyFingerprint([7; 32]).to_string());
            let window = Window::of(frame);
            let painted = window.text(&device);
            assert!(painted.clip.contains_rect(painted.rect));
            // In two lines of whole groups, and the second says that it goes on.
            let halves = device.split_at(40);
            assert_eq!(painted.said, [halves.0, halves.1]);
            let signs = window.texts("+");
            assert_eq!(signs.len(), 1);
            assert_eq!(signs[0].at.y, painted.lines[1]);
            assert!(signs[0].rect.right() < painted.rect.left());
        }
    }
}

/// Six digits above the boxes for six digits could be typed into them (threat 24),
/// and who holds an invite can try keys until they like the digits.
#[test]
fn invariant_12_no_shown_fingerprint_has_a_digit() {
    let app = asked_a_while_ago(Language::En, "anna");
    let mut window = Window::of(frame_of(&app));
    let left = vec![("time", Value::Clock(Duration::ZERO))];
    let left = fill(&(Text::TimeToAnswer, left), Language::En);
    let mut check = |device: [u8; 32]| {
        let device = DeviceKeyFingerprint(device);
        let mut app = invited(Language::En);
        let event = HostEvent::ApprovalRequested {
            label: "anna".to_owned(),
            device,
            elevated: false,
        };
        app.event(event, std::time::Instant::now());
        let mut frame = frame_of(&app);
        if let Screen::Approval(approval) = &mut frame.screen {
            approval.left = Duration::ZERO;
        }
        window.harness.state_mut().frame = frame;
        window.harness.step();
        let painted = window.painted();
        // The time left is the program's, and the one thing here with digits.
        let digits = |text: &&str| text.contains(char::is_numeric) && *text != left;
        let texts = painted.iter().map(|one| one.text.as_str());
        assert_eq!(texts.filter(digits).collect::<Vec<_>>(), [""; 0]);
        assert!(!window.told().iter().any(|told| digits(&told.as_str())));
        let shown = window.text(&device.to_string());
        assert_eq!(shown.said.concat().parse(), Ok(device));
    };
    // Those that read "123456781234…" in base64, as digits in hex, or in ASCII.
    let base64 = [0xd7, 0x6d, 0xf8, 0xe7, 0xae, 0xfc];
    check(std::array::from_fn(|at| base64[at % 6]));
    check(std::array::from_fn(|at| [0x12, 0x34, 0x56][at % 3]));
    check(std::array::from_fn(|at| b"483921"[at % 6]));
    for byte in 0..=u8::MAX {
        check([byte; 32]);
    }
    // Keys as they come, the same in every run (xorshift).
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    for _ in 0..256 {
        check(std::array::from_fn(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        }));
    }
}

/// A box that looks as if the next digit went there takes it. Before that the
/// pointer over the boxes says that they are for typing and want a click.
#[test]
fn the_boxes_look_ready_only_with_the_focus() {
    let name = boxes(Language::En);
    for app in [
        asked(Language::En, "anna"),
        asked_a_while_ago(Language::En, "anna"),
        with_digits(asked_a_while_ago(Language::En, "anna"), 3),
    ] {
        let ready = !matches!(app.screen(), Screen::Approval(a) if !a.takes_keys);
        let mut window = Window::of_app(app);
        let rect = window.control(name).rect;
        assert!(window.thickest_frame(rect) < 2.0);
        assert_eq!(window.pointer_shape(), egui::CursorIcon::Default);
        window.frame_with(vec![Event::PointerMoved(rect.center())]);
        window.frame_with(vec![]);
        assert_eq!(window.pointer_shape(), egui::CursorIcon::Text);
        if ready {
            click(&mut window, name);
            assert!(window.focused().is_some());
            assert!(window.thickest_frame(rect) > 2.0);
        }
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

/// Beside what it changes, and never in an app that has the rights.
#[test]
fn restart_as_administrator_stands_beside_the_rights_on_start() {
    for language in LANGUAGES {
        let words = |text: Text| text.in_language(language);
        let restart = words(Text::RestartAsAdministrator);
        let window = Window::of_app(can_restart(language));
        let button = window.control(restart);
        assert!(button.enabled);
        let rights = window.text(words(Text::RunningAsUser));
        let settings = window.control(words(Text::Settings));
        assert!(rights.rect.right() < button.rect.left(), "{language:?}");
        assert!(button.rect.right() < settings.rect.left(), "{language:?}");
        for text in [&rights.rect, &settings.rect] {
            assert!(text.y_range().intersects(button.rect.y_range()));
        }
        // On one line.
        assert!(rights.rect.height() < 25.0, "{:?}", rights.rect);
        assert!(!window.control_is_there(words(Text::RunningAsAdministrator)));

        for app in [started(language, false), started(language, true)] {
            assert!(!Window::of_app(app).control_is_there(restart));
        }
    }
}

/// Nobody types into boxes that do not listen: the screen says how they come to.
/// It says so for as long as it is of use, and moves nothing by it.
#[test]
fn how_to_type_the_code_is_said_until_the_boxes_have_the_focus() {
    for language in LANGUAGES {
        let hint = Text::ClickTheBoxes.in_language(language);
        let mut window = Window::of_app(asked_a_while_ago(language, "anna"));
        let places = |window: &Window| {
            let controls = window.controls().into_iter();
            controls.map(|one| one.rect).collect::<Vec<_>>()
        };
        let before = places(&window);
        let boxes = window.control(Text::AskForCode.in_language(language)).rect;
        let said = window.text(hint);
        assert!(
            said.clip.contains_rect(said.rect) && boxes.y_range().contains(said.rect.center().y)
        );
        assert!(said.rect.left() > boxes.right() && said.rect.left() < boxes.right() + 24.0);

        window.click_at(boxes.center());
        assert!(!window.has_text(hint));
        assert_eq!(places(&window), before);
        window.type_text("12345");
        assert!(!window.has_text(hint));
        // The focus goes to another control, and the code is not whole.
        window.press(Key::Tab);
        assert!(window.has_text(hint));
        assert_eq!(places(&window), before);
    }
    // Full, or answered: there is nothing to type.
    for digits in [6, 5] {
        let mut app = with_digits(asked_a_while_ago(Language::En, "anna"), digits);
        if digits == 5 {
            app.action(Action::Deny, std::time::Instant::now() + KEYS_AFTER);
        }
        let window = Window::of_app(app);
        assert!(!window.has_text(Text::ClickTheBoxes.in_language(Language::En)));
    }
}

/// With the longest label there is, everything that has to be read before the
/// answer is in sight with it.
#[test]
fn the_hint_covers_nothing_and_pushes_nothing_out() {
    for language in LANGUAGES {
        for label in longest_labels() {
            for elevated in [false, true] {
                let mut app = invited(language);
                let now = std::time::Instant::now();
                ask(&mut app, &label, elevated, now);
                app.tick(now + KEYS_AFTER);
                let window = Window::of_app(app);
                let rights = if elevated {
                    Text::AdministratorRights
                } else {
                    Text::UserRights
                };
                let painted = window.painted();
                let hint = window.text(Text::ClickTheBoxes.in_language(language));
                for text in [
                    Text::ApprovalHeading,
                    Text::NotVerified,
                    Text::DeviceFingerprint,
                    rights,
                    Text::AiNotice,
                    Text::AskForCode,
                    Text::WrongCodeNote,
                    Text::ClickTheBoxes,
                ] {
                    let one = window.text(text.in_language(language));
                    assert!(
                        one.clip.contains_rect(one.rect),
                        "{text:?} of {}",
                        label.len()
                    );
                }
                let over = painted.iter().filter(|one| one.rect.intersects(hint.rect));
                assert_eq!(over.count(), 1);
            }
        }
    }
}
