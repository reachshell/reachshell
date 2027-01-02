//! The moment in which a screen comes: what was meant for the one before, or for
//! another program, does nothing on it.

use std::time::Duration;

use egui::{Event, Key, Modifiers};
use reach_app::{Action, App, KEYS_AFTER, Language, Screen, Text};

use super::{are, boxes, click, key, let_go, tab_to};
use crate::draw::scripted::{
    asked, asked_a_while_ago, can_restart, connecting, ended, every_screen, invite_ends, invited,
    live, relay_is_called, started, starting, with_digits,
};
use crate::draw::testing::{LANGUAGES, ROWS, Window, button, frame_of};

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

/// It was made before the person could see the request, so it is neither a click
/// on what is there now nor a reason to take keys.
#[test]
fn a_click_in_the_frame_of_the_raise_counts_for_nothing() {
    for name in [boxes(Language::En), Text::Deny.in_language(Language::En)] {
        let next = frame_of(&asked(Language::En, "anna"));
        let at = Window::of(next).control(name).rect.center();
        let mut window = Window::of_app(invited(Language::En));
        window.asked_by("anna");
        window.frame_with(vec![
            Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ]);
        window.wait(KEYS_AFTER);
        window.type_text("1");
        assert_eq!(window.focused(), None);
        are(&window.actions(), &[]);
    }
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

/// Ends a screen with an invite, and stands on the one after it.
fn at_the_end(language: Language) -> Window {
    let mut app = invited(language);
    invite_ends(&mut app, std::time::Instant::now());
    Window::quick(app)
}

fn place(window: &Window, text: Text, language: Language) -> egui::Pos2 {
    window.control(text.in_language(language)).rect.center()
}

/// "Cancel" lies where "New invite" was a moment ago.
#[test]
fn a_double_click_on_new_invite_starts_one_host_and_does_not_cancel_it() {
    for language in LANGUAGES {
        let mut window = at_the_end(language);
        let at = place(&window, Text::NewInvite, language);
        window.tap(at);
        window.tap(at);
        window.pass(2.0);
        are(&window.actions(), &[Action::NewInvite]);
        assert!(
            window
                .control(Text::Cancel.in_language(language))
                .rect
                .contains(at)
        );
    }
}

/// Presses there so many seconds after `first`, the time of another click.
fn tap_after(window: &mut Window, at: egui::Pos2, first: f64, apart: f64) {
    // `tap` presses in the second of its three frames.
    const FRAME: f64 = 0.02;
    window.pass_until(first + apart - 2.5 * FRAME);
    window.tap(at);
    let took = window.time() - FRAME - first;
    assert!((took - apart).abs() < FRAME, "{took} and not {apart}");
}

/// Systems let a double click be slower than the toolkit does: 0.4 seconds for GNOME, 0.5
/// for Windows.
#[test]
fn a_slow_double_click_on_new_invite_does_not_cancel_it_either() {
    for language in LANGUAGES {
        for apart in [0.35, 0.45, 0.55] {
            let mut window = at_the_end(language);
            let at = place(&window, Text::NewInvite, language);
            window.tap(at);
            let changed = window.time();
            tap_after(&mut window, at, changed, apart);
            are(&window.actions(), &[Action::NewInvite]);
            tap_after(&mut window, at, changed, 0.7);
            are(&window.actions(), &[Action::Cancel]);
        }
    }
}

/// Whatever screen comes: a button of it is not pressed by the second press of a slow
/// double click whose first met a button of another screen in that place, and is by one
/// that comes later. For each button one other screen is tried, the first that has one
/// there; all pairs take minutes (they held on 2027-01-01). "Disconnect" and "Deny" take
/// every press.
#[test]
fn no_slow_double_click_presses_what_the_next_screen_has_in_its_place() {
    let words = |text: Text| text.in_language(Language::En);
    let no_buttons = [
        "EN",
        "DE",
        ROWS,
        boxes(Language::En),
        words(Text::SetupFieldHint),
        words(Text::RelayAddress),
        words(Text::AccessToken),
        words(Text::WhoYouHelp),
        words(Text::InviteFieldHint),
        words(Text::YourName),
    ];
    // No action comes of this one.
    let paste = words(Text::PasteFromClipboard);
    let buttons = |app: App| {
        let mut controls = Window::quick(app).controls();
        controls.retain(|one| {
            let name = one.name.as_str();
            one.enabled && !no_buttons.contains(&name) && name != paste
        });
        controls
    };
    let screen = |at: usize| every_screen(Language::En).swap_remove(at);
    let all: Vec<_> = (0..every_screen(Language::En).len())
        .map(|at| buttons(screen(at).1))
        .collect();
    let mut checked = 0;
    for (next, controls) in all.iter().enumerate() {
        for control in controls {
            if [Text::Disconnect, Text::Deny]
                .map(words)
                .contains(&&*control.name)
            {
                continue;
            }
            let mut others = all.iter().enumerate().filter(|(other, _)| *other != next);
            let before = others.find_map(|(before, controls)| {
                let met = controls.iter().map(|one| one.rect.intersect(control.rect));
                let met = met.filter(|met| met.width() > 2.0 && met.height() > 2.0);
                Some((before, met.map(|met| met.center()).next()?))
            });
            let Some((before, at)) = before else {
                continue;
            };
            checked += 1;
            let (from, app) = screen(before);
            let (to, next) = screen(next);
            let what = format!("{from}, then {} on {to}", control.name);
            let mut window = Window::quick(app);
            window.tap(at);
            assert!(!window.actions().is_empty(), "nothing was pressed: {what}");
            let changed = window.time();
            window.turn_to(next);
            tap_after(&mut window, at, changed, 0.55);
            let mut actions = window.actions();
            actions.retain(|action| *action != Action::ClickInWindow);
            assert!(actions.is_empty(), "{what}: {actions:?}");
            window.pass(1.1);
            window.tap(at);
            assert!(!window.actions().is_empty(), "not pressed later: {what}");
        }
    }
    assert!(checked > 30, "only {checked}");
}

/// The host can be over at once, and the button there again.
#[test]
fn a_double_click_on_new_invite_starts_one_host_also_if_that_one_fails_at_once() {
    let mut app = invited(Language::En);
    invite_ends(&mut app, std::time::Instant::now());
    let mut window = Window::quick_and_still(&app);
    let at = place(&window, Text::NewInvite, Language::En);
    window.tap(at);
    window.tap(at);
    are(&window.actions(), &[Action::NewInvite]);
    window.pass(1.1);
    window.tap(at);
    are(&window.actions(), &[Action::NewInvite]);
}

/// Whoever holds the invite can choose the moment in which it is spent.
#[test]
fn a_click_that_was_meant_for_the_screen_before_starts_no_host() {
    for language in LANGUAGES {
        for aimed_at in [Text::Cancel, Text::AllowConnection] {
            for frames in [0, 1, 10, 40] {
                let mut window = Window::quick(if aimed_at == Text::Cancel {
                    invited(language)
                } else {
                    with_digits(asked_a_while_ago(language, "anna"), 6)
                });
                let at = place(&window, aimed_at, language);
                window.happens(invite_ends);
                window.harness.run_steps(1 + frames);
                assert!(matches!(window.screen(), Screen::Ended(_)));
                let new = window.control(Text::NewInvite.in_language(language));
                assert!(new.rect.contains(at), "the two are not in one place");
                assert!(new.enabled, "it is not shown as disabled");
                window.tap(at);
                window.pass(2.0);
                are(&window.actions(), &[]);
                window.tap(at);
                are(&window.actions(), &[Action::NewInvite]);
            }
        }
    }
}

/// What counts is when the press began, and the keyboard is no way around it.
#[test]
fn a_press_that_begins_in_the_first_second_starts_nothing() {
    let new = Text::NewInvite.in_language(Language::En);
    let mut window = Window::quick(invited(Language::En));
    window.happens(invite_ends);
    window.harness.run_steps(5);
    let at = window.control(new).rect.center();
    window.frame_with(vec![Event::PointerMoved(at)]);
    window.pass(0.7);
    window.frame_with(vec![button(at, true)]);
    window.pass(0.4);
    window.frame_with(vec![button(at, false)]);
    are(&window.actions(), &[]);

    let mut window = Window::quick(invited(Language::En));
    window.happens(invite_ends);
    window.harness.step();
    for _ in 0..6 {
        window.frame_with(vec![key(Key::Tab)]);
    }
    assert_eq!(window.focused().as_deref(), Some(new));
    window.frame_with(vec![key(Key::Enter)]);
    window.frame_with(vec![key(Key::Space)]);
    are(&window.actions(), &[]);
    window.frame_with(vec![let_go(Key::Enter), let_go(Key::Space)]);
    window.pass(1.0);
    window.frame_with(vec![key(Key::Enter)]);
    are(&window.actions(), &[Action::NewInvite]);
}

/// A slow frame can have the release of one click and the press of the next. Each
/// click goes by its own press, whichever of the two the toolkit reports.
#[test]
fn a_click_is_dated_by_its_own_press_also_with_the_next_one_in_its_frame() {
    let new = Text::NewInvite.in_language(Language::En);
    for whole_second_click in [false, true] {
        let mut app = invited(Language::En);
        invite_ends(&mut app, std::time::Instant::now());
        let mut window = Window::quick_and_still(&invited(Language::En));
        window.harness.state_mut().frame = frame_of(&app);
        window.harness.step();
        let at = window.control(new).rect.center();
        window.frame_with(vec![Event::PointerMoved(at)]);
        window.pass(0.8);
        window.frame_with(vec![button(at, true)]);
        window.pass(0.3);
        let mut events = vec![button(at, false), button(at, true)];
        if whole_second_click {
            events.push(button(at, false));
        }
        window.frame_with(events);
        are(&window.actions(), &[]);
        if !whole_second_click {
            // The second click is as good as any.
            window.frame_with(vec![button(at, false)]);
            are(&window.actions(), &[Action::NewInvite]);
        }
    }
}

/// A key that is held repeats. It was pressed once, and that is when it counts.
#[test]
fn a_held_enter_starts_and_allows_nothing_once_the_second_is_over() {
    let start = || started(Language::En, false);
    let six = || with_digits(asked_a_while_ago(Language::En, "anna"), 6);
    let end = || {
        let mut app = invited(Language::En);
        invite_ends(&mut app, std::time::Instant::now());
        app
    };
    let words = |text: Text| text.in_language(Language::En);
    let allow = words(Text::AllowConnection);
    let screens: [(&dyn Fn() -> App, _, _); 4] = [
        (&start, words(Text::GetHelp), Action::GetHelp),
        (&end, words(Text::NewInvite), Action::NewInvite),
        (&six, allow, Action::Allow),
        (&six, boxes(Language::En), Action::Allow),
    ];
    for (next, name, action) in screens {
        for held in [Key::Enter, Key::Space] {
            if held == Key::Space && name == boxes(Language::En) {
                continue;
            }
            let mut window = Window::quick(invited(Language::En));
            window.turn_to(next());
            for _ in 0..8 {
                if window.focused().as_deref() != Some(name) {
                    window.frame_with(vec![key(Key::Tab)]);
                    window.frame_with(vec![let_go(Key::Tab)]);
                }
            }
            assert_eq!(window.focused().as_deref(), Some(name));
            // As a system sends it: the press again and again.
            for _ in 0..80 {
                window.frame_with(vec![key(held)]);
            }
            are(&window.actions(), &[]);
            window.frame_with(vec![let_go(held)]);
            window.frame_with(vec![key(held)]);
            are(&window.actions(), std::slice::from_ref(&action));
        }
    }
}

/// A click that is good by itself does not make the held key good that is in its
/// frame.
#[test]
fn a_held_enter_is_not_helped_by_a_click_in_its_frame() {
    let six = || with_digits(asked_a_while_ago(Language::En, "anna"), 6);
    let words = |text: Text| text.in_language(Language::En);
    for name in [boxes(Language::En), words(Text::AllowConnection)] {
        let mut window = Window::quick(invited(Language::En));
        window.turn_to(six());
        for _ in 0..8 {
            if window.focused().as_deref() != Some(name) {
                window.frame_with(vec![key(Key::Tab)]);
                window.frame_with(vec![let_go(Key::Tab)]);
            }
        }
        let mut held = || window.frame_with(vec![key(Key::Enter)]);
        (0..70).for_each(|_| held());
        // On the control itself, so that it keeps the focus, but no click: the
        // pointer has moved too far for one.
        let rect = window.control(name).rect;
        let [from, to] = [rect.left_center(), rect.right_center()];
        let [from, to] = [from + egui::vec2(3.0, 0.0), to - egui::vec2(3.0, 0.0)];
        window.frame_with(vec![Event::PointerMoved(from), button(from, true)]);
        window.frame_with(vec![Event::PointerMoved(to), key(Key::Enter)]);
        window.frame_with(vec![button(to, false), key(Key::Enter)]);
        assert_eq!(window.focused().as_deref(), Some(name));
        are(&window.actions(), &[]);
    }
}

/// Not even a key that repeats is held back from a way out.
#[test]
fn a_held_enter_never_holds_back_a_way_out() {
    for (next, text, action) in [
        (
            asked_a_while_ago(Language::En, "anna"),
            Text::Deny,
            Action::Deny,
        ),
        (
            live(Language::En, "anna"),
            Text::Disconnect,
            Action::Disconnect,
        ),
        (ended(Language::En, "anna"), Text::Close, Action::Close),
    ] {
        let name = text.in_language(Language::En);
        let mut window = Window::quick_and_still(&next);
        // Held since before the focus came to the button.
        window.frame_with(vec![key(Key::Enter)]);
        tab_to(&mut window, name);
        window.actions();
        window.frame_with(vec![key(Key::Enter)]);
        are(&window.actions(), &[action]);
    }
}

/// They take the access away. Each press counts, and in the frame in which it ends.
#[test]
fn no_double_click_holds_back_disconnect_or_deny() {
    for (app, text, action) in [
        (
            live(Language::En, "anna"),
            Text::Disconnect,
            Action::Disconnect,
        ),
        (
            asked_a_while_ago(Language::En, "anna"),
            Text::Deny,
            Action::Deny,
        ),
    ] {
        // The button stays there, as it would if the first press was lost.
        let mut window = Window::quick_and_still(&app);
        let at = place(&window, text, Language::En);
        for _ in 0..4 {
            window.tap(at);
            are(&window.actions(), std::slice::from_ref(&action));
        }
    }
}

/// The helper can go in the moment in which it is let in. "Close" lies there then, on
/// an end that nobody has read.
#[test]
fn a_double_click_on_allow_does_not_close_the_app() {
    for language in LANGUAGES {
        let six = with_digits(asked_a_while_ago(language, "anna"), 6);
        let mut window = Window::quick(six);
        let next = frame_of(&ended(language, "anna"));
        let close = Text::Close.in_language(language);
        let allow = window
            .control(Text::AllowConnection.in_language(language))
            .rect;
        let both = allow.intersect(Window::of(next).control(close).rect);
        assert!(both.is_positive(), "the two are not in one place");
        window.tap(both.center());
        window.turn_to(ended(language, "anna"));
        window.tap(both.center());
        are(&window.actions(), &[Action::Allow]);
        window.pass(0.6);
        window.tap(both.center());
        are(&window.actions(), &[Action::Close]);
    }
}

/// A way out waits for the double click that brought it and not for a person who goes
/// on clicking.
#[test]
fn whoever_goes_on_clicking_gets_to_the_way_out() {
    let mut window = at_the_end(Language::En);
    let at = place(&window, Text::NewInvite, Language::En);
    for _ in 0..12 {
        window.tap(at);
    }
    let actions = window.actions();
    let [Action::NewInvite, Action::Cancel, ..] = &actions[..] else {
        panic!("{actions:?}");
    };
}

/// "Settings" lies on Start where "Cancel" was.
#[test]
fn a_double_click_on_cancel_does_not_open_the_settings() {
    for language in LANGUAGES {
        let mut window = Window::quick(invited(language));
        let at = place(&window, Text::Cancel, language);
        window.tap(at);
        window.happens(|app, now| {
            app.report(reach_app::Report::HostClosed { in_time: true }, now);
        });
        window.harness.step();
        assert!(matches!(window.screen(), Screen::Start(_)));
        let settings = window.control(Text::Settings.in_language(language));
        assert!(settings.rect.contains(at) && settings.enabled);
        window.tap(at);
        are(&window.actions(), &[Action::Cancel]);
    }
}

/// A slow frame can have the second press of a double click and a whole click beside
/// it. The toolkit does not say which of the two pressed the button.
#[test]
fn a_double_click_is_held_back_also_with_another_click_in_its_frame() {
    for begun_before in [false, true] {
        for beside_first in [false, true] {
            let mut window = Window::quick(invited(Language::En));
            let at = place(&window, Text::Cancel, Language::En);
            window.tap(at);
            window.happens(|app, now| {
                app.report(reach_app::Report::HostClosed { in_time: true }, now);
            });
            window.harness.step();
            window.actions();
            let settings = window.control(Text::Settings.in_language(Language::En));
            assert!(settings.rect.contains(at) && settings.enabled);
            let beside = settings.rect.left_center() + egui::vec2(3.0, 0.0);
            assert!(beside.distance(at) > 10.0);
            let [first, second] = if beside_first {
                [beside, at]
            } else {
                [at, beside]
            };
            let mut events = vec![Event::PointerMoved(first), button(first, true)];
            if begun_before {
                window.frame_with(std::mem::take(&mut events));
            }
            events.extend([
                button(first, false),
                Event::PointerMoved(second),
                button(second, true),
                button(second, false),
            ]);
            window.frame_with(events);
            are(&window.actions(), &[]);
        }
    }
}

/// It brings up a prompt of the system, which nobody is to answer out of habit.
#[test]
fn a_restart_takes_no_press_on_a_start_that_has_just_come() {
    for language in LANGUAGES {
        let mut window = Window::quick(invited(language));
        window.turn_to(can_restart(language));
        let at = place(&window, Text::RestartAsAdministrator, language);
        window.pass(0.4);
        window.tap(at);
        are(&window.actions(), &[]);
        window.pass(0.6);
        window.tap(at);
        window.tap(at);
        are(&window.actions(), &[Action::RestartElevated]);
    }
}

/// "Get help" and "Allow connection" are held back as "New invite" is.
#[test]
fn nothing_is_started_or_allowed_in_the_first_second() {
    let six = || with_digits(asked_a_while_ago(Language::En, "anna"), 6);
    for (next, text, action) in [
        (started(Language::En, false), Text::GetHelp, Action::GetHelp),
        (six(), Text::AllowConnection, Action::Allow),
    ] {
        let mut window = Window::quick(invited(Language::En));
        window.turn_to(next);
        let at = place(&window, text, Language::En);
        window.tap(at);
        are(&window.actions(), &[]);
        window.pass(1.0);
        window.tap(at);
        are(&window.actions(), &[action]);
    }
    // Enter in the code boxes is the same as the button.
    let mut window = Window::quick(invited(Language::En));
    window.turn_to(six());
    let at = window.control(boxes(Language::En)).rect.center();
    window.tap(at);
    window.frame_with(vec![]);
    assert!(window.focused().is_some());
    window.frame_with(vec![key(Key::Enter), let_go(Key::Enter)]);
    are(&window.actions(), &[]);
    window.pass(1.0);
    window.frame_with(vec![key(Key::Enter)]);
    are(&window.actions(), &[Action::Allow]);
}

/// With the first input after its screen was drawn once, and at any time after that:
/// what holds the other buttons back for a moment does not hold these.
#[test]
fn every_way_out_works_from_the_first_frame_of_its_screen() {
    for language in LANGUAGES {
        let ways: [(&dyn Fn() -> App, Text, Action); 5] = [
            (&|| starting(language), Text::Cancel, Action::Cancel),
            (&|| invited(language), Text::Cancel, Action::Cancel),
            (&|| asked(language, "anna"), Text::Deny, Action::Deny),
            (
                &|| live(language, "anna"),
                Text::Disconnect,
                Action::Disconnect,
            ),
            (&|| ended(language, "anna"), Text::Close, Action::Close),
        ];
        for (next, text, action) in ways {
            for after in [0.0, 0.1, 0.3, 0.45, 0.55] {
                let mut window = Window::quick(started(language, false));
                window.turn_to(next());
                window.pass(after);
                let at = place(&window, text, language);
                // Moved, pressed and released in one frame.
                window.frame_with(vec![
                    Event::PointerMoved(at),
                    button(at, true),
                    button(at, false),
                ]);
                let mut actions = window.actions();
                actions.retain(|action| *action != Action::ClickInWindow);
                are(&actions, std::slice::from_ref(&action));
            }
        }
    }
}

/// Only the second click of that double click is held back.
#[test]
fn a_deliberate_click_on_cancel_after_new_invite_cancels() {
    let mut window = at_the_end(Language::En);
    let at = place(&window, Text::NewInvite, Language::En);
    // Later than a double click.
    window.tap(at);
    window.pass(0.6);
    window.tap(at);
    are(&window.actions(), &[Action::NewInvite, Action::Cancel]);

    // As soon as that, but in another place.
    let mut window = at_the_end(Language::En);
    window.tap(at);
    window.harness.step();
    let cancel = window.control(Text::Cancel.in_language(Language::En)).rect;
    window.tap(at + egui::vec2(-10.0, 0.0));
    assert!(cancel.contains(at + egui::vec2(-10.0, 0.0)));
    are(&window.actions(), &[Action::NewInvite, Action::Cancel]);

    // After a click on something else.
    let mut window = Window::quick(starting(Language::En));
    let at = place(&window, Text::Cancel, Language::En);
    window.happens(|app, now| relay_is_called(app, "relay.example:443", now));
    window.tap(at);
    are(&window.actions(), &[Action::Cancel]);
}
