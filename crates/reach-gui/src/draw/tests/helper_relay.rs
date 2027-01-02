//! What is entered at the helper's relay on its way through the window. How the screen
//! looks is not tested, since it is not drawn yet.

use egui::{Event, ViewportCommand};
use reach_app::{Action, App, Checked, Language, PROJECT_RELAY, RelayEntry, Screen, Text};

use super::{are, click, tab_to};
use crate::draw::scripted::{
    NOT_ASKED, OWN_RELAY, TOKEN, an_invite, asks_the_relay, at_the_helpers_relay, preparing,
    setup_for, the_relay_says,
};
use crate::draw::testing::Window;

const EN: Language = Language::En;

fn words(text: Text) -> &'static str {
    text.in_language(EN)
}

fn paste(window: &mut Window, text: &str) {
    window.frame_with(vec![Event::Paste(text.to_owned())]);
    window.harness.step();
}

/// Presses "Continue", and looks at what it hands on.
#[track_caller]
fn hands_on(window: &mut Window, address: &str, token: &str) {
    window.actions();
    click(window, words(Text::Continue));
    let expected = Action::ContinueRelay {
        address: address.to_owned(),
        token: token.to_owned().into(),
    };
    are(&window.actions(), &[expected]);
}

/// Nothing of this is painted, told to a screen reader or kept in the toolkit's input.
#[track_caller]
fn says_nothing_of(window: &Window, secret: &str) {
    let painted = window.painted().into_iter().map(|painted| painted.text);
    for said in painted.chain(window.told()) {
        assert!(!said.contains(secret), "a secret is said");
    }
    window.harness.ctx.input(|input| {
        for event in input.events.iter().chain(&input.raw.events) {
            let holds = matches!(event, Event::Text(_) | Event::Paste(_));
            assert!(!holds, "the toolkit keeps what was typed");
        }
    });
}

#[track_caller]
fn entry(window: &Window) -> (&str, &RelayEntry) {
    match window.screen() {
        Screen::HelperRelay(relay) => (&relay.address, &relay.state),
        other => panic!("not the helper's relay: {other:?}"),
    }
}

#[track_caller]
fn prepare(window: &Window) -> &reach_app::PrepareScreen {
    match window.screen() {
        Screen::Prepare(screen) => screen,
        other => panic!("not Prepare: {other:?}"),
    }
}

/// Presses "Connect", and looks at what it hands on.
#[track_caller]
fn connects_with(window: &mut Window, invite: &str) {
    window.pass(1.1);
    window.actions();
    click(window, words(Text::Connect));
    let invite = invite.to_owned().into();
    are(&window.actions(), &[Action::Connect { invite }]);
}

/// The relay could not be asked, and what was entered is with the helper's task still.
fn not_asked() -> App {
    let now = std::time::Instant::now();
    let mut app = at_the_helpers_relay(EN);
    let number = asks_the_relay(&mut app, TOKEN, now).unwrap();
    the_relay_says(&mut app, number, NOT_ASKED, now);
    app
}

#[test]
fn the_token_is_typed_or_pasted_behind_dots_and_handed_on_once() {
    for by_keys in [true, false] {
        let mut window = Window::of_app(at_the_helpers_relay(EN));
        if by_keys {
            click(&mut window, words(Text::AccessToken));
            window.type_text(TOKEN);
        } else {
            // Wherever the focus is, as long as the address does not have it.
            paste(&mut window, TOKEN);
        }
        says_nothing_of(&window, TOKEN);
        assert!(window.has_text(&"\u{2022}".repeat(TOKEN.len())));
        hands_on(&mut window, PROJECT_RELAY, TOKEN);
        says_nothing_of(&window, TOKEN);
        // It is being asked. After that the field is empty.
        assert_eq!(entry(&window).1, &RelayEntry::Checking);
        click(&mut window, words(Text::Cancel));
        window.pass(1.1);
        assert!(window.has_text(words(Text::AccessToken)));
        hands_on(&mut window, PROJECT_RELAY, "");
    }
}

#[test]
fn the_button_pastes_into_the_token_field_also_from_the_address() {
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    click(&mut window, words(Text::RelayAddress));
    let at = window
        .control(words(Text::PasteFromClipboard))
        .rect
        .center();
    window.pointer(at, true);
    window.pointer(at, false);
    let commands = window.commands().iter();
    let asks = commands.filter(|one| matches!(one, ViewportCommand::RequestPaste));
    assert_eq!(asks.count(), 1);
    // Where the next letter goes is where the token will be.
    assert_eq!(window.focused().as_deref(), Some(words(Text::AccessToken)));
    paste(&mut window, TOKEN);
    assert_eq!(entry(&window).0, PROJECT_RELAY);
    says_nothing_of(&window, TOKEN);
    hands_on(&mut window, PROJECT_RELAY, TOKEN);
}

/// The field has an address in it from the first.
#[test]
fn an_address_is_pasted_in_the_place_of_what_is_there_and_typed_into_it() {
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    click(&mut window, words(Text::RelayAddress));
    paste(&mut window, OWN_RELAY);
    assert_eq!(entry(&window).0, OWN_RELAY);
    assert!(window.has_text(OWN_RELAY));
    window.press(egui::Key::End);
    window.type_text("/a");
    assert_eq!(entry(&window).0, format!("{OWN_RELAY}/a"));
    hands_on(&mut window, &format!("{OWN_RELAY}/a"), "");
}

/// It has a token in it, and this field shows what it holds.
#[test]
fn a_setup_text_pasted_for_the_address_is_never_drawn() {
    let text = setup_for("own.example", true).encode();
    for middle in [false, true] {
        let mut window = Window::of_app(at_the_helpers_relay(EN));
        click(&mut window, words(Text::RelayAddress));
        let at = window.control(words(Text::RelayAddress)).rect.center();
        let text = text.to_string();
        let event = if middle {
            Event::MiddleClickPaste { pos: at, text }
        } else {
            Event::Paste(text)
        };
        window.frame_with(vec![event]);
        for _ in 0..3 {
            says_nothing_of(&window, "rss1.");
            window.harness.step();
        }
        let wrong = Some(Text::RelayIsASetupText);
        let expected = RelayEntry::Entering { wrong };
        assert_eq!(entry(&window), (PROJECT_RELAY, &expected));
    }
}

/// "Store anyway" is of what was entered, and not of what stands there by now.
#[test]
fn a_change_of_the_token_takes_store_anyway_away() {
    let mut window = Window::of_app(not_asked());
    assert!(window.control_is_there(words(Text::StoreAnyway)));
    tab_to(&mut window, words(Text::AccessToken));
    window.actions();
    window.type_text("x");
    are(
        &window.actions(),
        &[Action::RelayAddressIs(OWN_RELAY.to_owned())],
    );
    assert!(!window.control_is_there(words(Text::StoreAnyway)));
    // The focus stays, and so does what was typed.
    window.type_text("y");
    hands_on(&mut window, OWN_RELAY, "xy");
    // Another one of the same length is another one too.
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    for token in ["one", "two"] {
        window.actions();
        paste(&mut window, token);
        are(
            &window.actions(),
            &[Action::RelayAddressIs(PROJECT_RELAY.to_owned())],
        );
    }
}

/// Setup has a field of its own for a secret.
#[test]
fn what_was_typed_for_the_token_goes_with_the_screen() {
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    paste(&mut window, TOKEN);
    click(&mut window, words(Text::HaveSetupText));
    window.pass(1.1);
    assert!(matches!(window.screen(), Screen::Setup(_)));
    assert!(window.has_text(words(Text::SetupFieldHint)));
    paste(&mut window, "hello");
    click(&mut window, words(Text::Back));
    window.pass(1.1);
    hands_on(&mut window, PROJECT_RELAY, "");
}

/// The relay of a setup text is asked only from the screen that shows its address.
#[test]
fn a_setup_text_fills_the_two_fields_and_a_double_click_asks_nobody() {
    let setup = setup_for("stranger.example", true);
    let mut window = Window::quick(at_the_helpers_relay(EN));
    click(&mut window, words(Text::HaveSetupText));
    window.pass(1.1);
    paste(&mut window, &setup.encode());
    window.actions();
    let at = window.control(words(Text::Continue)).rect.center();
    window.tap(at);
    window.tap(at);
    are(&window.actions(), &[Action::PasteSetup(setup.encode())]);
    let token = setup.access_token.as_ref().unwrap().expose();
    let none = RelayEntry::Entering { wrong: None };
    assert_eq!(entry(&window), (setup.relay.as_str(), &none));
    assert!(window.has_text(setup.relay.as_str()));
    assert!(window.has_text(&"\u{2022}".repeat(token.len())));
    says_nothing_of(&window, token);
    says_nothing_of(&window, "rss1.");
    // What is asked is what stands there, and it is not there a second time.
    window.pass(1.1);
    hands_on(&mut window, setup.relay.as_str(), token);
    assert_eq!(entry(&window).1, &RelayEntry::Checking);
    click(&mut window, words(Text::Cancel));
    window.pass(1.1);
    hands_on(&mut window, setup.relay.as_str(), "");
    // One without a token leaves none of what was typed before.
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    paste(&mut window, TOKEN);
    click(&mut window, words(Text::HaveSetupText));
    window.pass(1.1);
    let setup = setup_for("open.example", false);
    paste(&mut window, &setup.encode());
    click(&mut window, words(Text::Continue));
    window.pass(1.1);
    hands_on(&mut window, setup.relay.as_str(), "");
}

/// Where "Cancel" was there is another button once the relay has answered.
#[test]
fn a_press_meant_for_cancel_does_not_continue() {
    let now = std::time::Instant::now();
    let mut app = at_the_helpers_relay(EN);
    let number = asks_the_relay(&mut app, TOKEN, now).unwrap();
    let mut window = Window::quick(app);
    window.happens(|app, now| the_relay_says(app, number, Checked::Unauthorized, now));
    window.harness.step();
    let at = window.control(words(Text::Continue)).rect.center();
    window.actions();
    window.tap(at);
    are(&window.actions(), &[]);
    assert!(window.control(words(Text::Continue)).enabled);
}

/// A slow frame can have both.
#[test]
fn what_was_pasted_in_the_frame_of_continue_counts() {
    let mut window = Window::of_app(at_the_helpers_relay(EN));
    click(&mut window, words(Text::RelayAddress));
    let at = window.control(words(Text::Continue)).rect.center();
    window.pointer(at, true);
    window.actions();
    let released = Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    };
    window.frame_with(vec![Event::Paste(OWN_RELAY.to_owned()), released]);
    let expected = [
        Action::RelayAddressIs(OWN_RELAY.to_owned()),
        Action::ContinueRelay {
            address: OWN_RELAY.to_owned(),
            token: String::new().into(),
        },
    ];
    are(&window.actions(), &expected);
}

/// Accepted or refused, the field is empty after that.
#[test]
fn the_invite_is_behind_dots_and_handed_on_once() {
    let whole = an_invite().encode();
    for (text, is_taken) in [(whole.as_str(), true), ("rs1.AAAAAAAAAAAA", false)] {
        for around in ["", "\r\n"] {
            let mut window = Window::of_app(preparing(EN));
            paste(&mut window, &format!("{text}{around}"));
            // The field says itself what an invite begins with.
            says_nothing_of(&window, &text[4..12]);
            connects_with(&mut window, &format!("{text}{around}"));
            says_nothing_of(&window, &text[4..12]);
            if is_taken {
                assert!(matches!(window.screen(), Screen::Connecting(_)));
                click(&mut window, words(Text::Cancel));
            }
            connects_with(&mut window, "");
        }
    }
}

#[test]
fn what_was_pasted_for_the_invite_goes_with_the_screen() {
    let mut window = Window::of_app(preparing(EN));
    paste(&mut window, &an_invite().encode());
    click(&mut window, words(Text::ChangeRelay));
    window.pass(1.1);
    click(&mut window, words(Text::Back));
    connects_with(&mut window, "");
}

/// The fields for the two names show what they hold, and stand beside that of the invite.
#[test]
fn an_invite_pasted_for_a_name_is_never_drawn_and_a_name_goes_where_it_was_pasted() {
    for of in [Text::WhoYouHelp, Text::YourName] {
        for middle in [false, true] {
            let pastes = |window: &mut Window, text: &str| {
                let pos = window.control(words(of)).rect.center();
                let text = text.to_owned();
                window.frame_with(vec![if middle {
                    Event::MiddleClickPaste { pos, text }
                } else {
                    Event::Paste(text)
                }]);
            };
            let mut window = Window::of_app(preparing(EN));
            click(&mut window, words(of));
            pastes(&mut window, &an_invite().encode());
            for _ in 0..3 {
                says_nothing_of(&window, &an_invite().encode()[4..12]);
                window.harness.step();
            }
            assert!(prepare(&window).person.is_empty() && prepare(&window).own_name.is_empty());
            pastes(&mut window, "Anna");
            window.type_text("s");
            let screen = prepare(&window);
            let (person, own_name) = (screen.person.clone(), screen.own_name.clone());
            let holds = if of == Text::WhoYouHelp {
                assert_eq!(own_name, "");
                person
            } else {
                assert_eq!(person, "");
                own_name
            };
            assert!(["Annas", "sAnna"].contains(&&*holds), "{holds}");
            // Nothing of it is in the field for the invite.
            connects_with(&mut window, "");
        }
    }
}

#[test]
fn the_button_pastes_into_the_invite_field_also_from_a_name() {
    let mut window = Window::of_app(preparing(EN));
    click(&mut window, words(Text::WhoYouHelp));
    let at = window
        .control(words(Text::PasteFromClipboard))
        .rect
        .center();
    window.pointer(at, true);
    window.pointer(at, false);
    let commands = window.commands().iter();
    let asks = commands.filter(|one| matches!(one, ViewportCommand::RequestPaste));
    assert_eq!(asks.count(), 1);
    let whole = an_invite().encode();
    paste(&mut window, &whole);
    assert_eq!(prepare(&window).person, "");
    connects_with(&mut window, &whole);
}

/// Later than what every button of a new screen waits for, and still too soon to start
/// something.
#[test]
fn connect_waits_for_a_second_on_a_new_screen() {
    let mut window = Window::quick(at_the_helpers_relay(EN));
    window.turn_to(preparing(EN));
    let whole = an_invite().encode();
    paste(&mut window, &whole);
    window.pass(0.7);
    window.actions();
    let at = window.control(words(Text::Connect)).rect.center();
    window.tap(at);
    are(&window.actions(), &[]);
    assert!(matches!(window.screen(), Screen::Prepare(_)));
    window.pass(1.0);
    window.tap(at);
    // The press that did not count has left the invite where it was.
    are(&window.actions(), &[Action::Connect { invite: whole }]);
    assert!(matches!(window.screen(), Screen::Connecting(_)));
}

/// "Cancel" comes in the place of "Connect".
#[test]
fn a_double_click_on_connect_starts_once_and_does_not_cancel() {
    let mut window = Window::quick(preparing(EN));
    let whole = an_invite().encode();
    paste(&mut window, &whole);
    window.pass(1.1);
    window.actions();
    let at = window.control(words(Text::Connect)).rect.center();
    window.tap(at);
    window.tap(at);
    let invite = whole.clone();
    are(&window.actions(), &[Action::Connect { invite }]);
    assert!(matches!(window.screen(), Screen::Connecting(_)));
}
