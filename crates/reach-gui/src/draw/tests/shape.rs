//! Where things are and in what colours, as far as a person needs it to press the
//! right thing and to read what is there.

use egui::{Color32, Rect, vec2};
use reach_app::{Frame, Language, Text};

use super::every_frame;
use crate::draw::look;
use crate::draw::testing::{Drawn, LANGUAGES, Window};

fn is_switch(control: &Drawn) -> bool {
    let words = |text: Text| text.in_language(Language::En);
    [words(Text::LanguageEn), words(Text::LanguageDe)].contains(&control.name.as_str())
}

fn between(one: Rect, other: Rect) -> f32 {
    let apart = |a: egui::Rangef, b: egui::Rangef| (a.min - b.max).max(b.min - a.max).max(0.0);
    let x = apart(one.x_range(), other.x_range());
    vec2(x, apart(one.y_range(), other.y_range())).length()
}

/// Whoever wants to change the language does not end a session, nor allow one.
#[test]
fn the_language_switch_keeps_its_distance_from_what_decides() {
    let decides = [
        Text::Cancel,
        Text::Deny,
        Text::Disconnect,
        Text::Disconnecting,
        Text::Close,
        Text::AllowConnection,
    ];
    let mut seen = 0;
    for language in LANGUAGES {
        let decides = decides.map(|text| text.in_language(language));
        for (name, frame) in every_frame(language) {
            let controls = Window::of(frame).controls();
            for switch in controls.iter().filter(|control| is_switch(control)) {
                for control in &controls {
                    if decides.contains(&control.name.as_str()) {
                        seen += 1;
                        let far = between(switch.rect, control.rect);
                        assert!(far >= 12.0, "{name}: {far} to {}", control.name);
                    }
                }
            }
        }
    }
    assert!(seen > 20);
}

/// Whoever copies the path does not end the session, nor close the window.
#[test]
fn copy_path_keeps_its_distance_from_every_way_out() {
    let ways_out = [Text::Disconnect, Text::Disconnecting, Text::Close];
    let mut seen = 0;
    for language in LANGUAGES {
        let [copy, copied] = [Text::CopyPath, Text::Copied].map(|text| text.in_language(language));
        let ways_out = ways_out.map(|text| text.in_language(language));
        for (name, frame) in every_frame(language) {
            let has_folder = frame
                .offers
                .iter()
                .any(|one| one.control == reach_app::Control::CopyPath);
            let controls = Window::of(frame).controls();
            let is_copy = |one: &&Drawn| has_folder && [copy, copied].contains(&one.name.as_str());
            for copy in controls.iter().filter(is_copy) {
                for control in &controls {
                    if ways_out.contains(&control.name.as_str()) {
                        seen += 1;
                        let far = between(copy.rect, control.rect);
                        assert!(far >= 12.0, "{name}: {far} to {}", control.name);
                    }
                }
            }
        }
    }
    // The live view and the end, in both languages.
    assert!(seen >= 4, "{seen}");
}

/// The buttons at the right end stand where the cards, the lines and the bar end.
#[test]
fn what_stands_at_the_right_ends_at_the_margin_of_the_page() {
    let mut seen = 0;
    for language in LANGUAGES {
        let at_the_right = [
            Text::Cancel,
            Text::ShowLogFolder,
            Text::AllowConnection,
            Text::NewInvite,
            Text::Disconnect,
            Text::CopyPath,
            Text::Continue,
            Text::Settings,
        ];
        let at_the_right = at_the_right.map(|text| text.in_language(language));
        for (name, frame) in every_frame(language) {
            let margin = Window::window_rect().right() - 24.0;
            for control in Window::of(frame).controls() {
                let right = control.rect.right();
                // On the end screen the log folder is the button at the left.
                if at_the_right.contains(&control.name.as_str()) && right > 400.0 {
                    seen += 1;
                    let off = margin - right;
                    assert!(off.abs() <= 1.0, "{name}: {} is {off} off", control.name);
                }
            }
        }
    }
    assert!(seen > 20);
}

#[test]
fn the_words_of_a_button_are_in_its_middle() {
    let mut seen = 0;
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            let window = Window::of(frame);
            let hints = [
                Text::SetupFieldHint,
                Text::RelayAddress,
                Text::AccessToken,
                Text::WhoYouHelp,
                Text::InviteFieldHint,
                Text::YourName,
            ];
            let hints = hints.map(|hint| hint.in_language(language));
            let controls = window.controls().into_iter();
            for control in controls.filter(|control| !hints.contains(&&*control.name)) {
                let inside = |text: &crate::draw::testing::Painted| {
                    text.text == control.name && control.rect.contains_rect(text.place)
                };
                if let Some(words) = window.painted().into_iter().find(inside) {
                    seen += 1;
                    let off = words.place.center() - control.rect.center();
                    assert!(off.length() < 0.8, "{name}: {} by {off:?}", control.name);
                }
            }
        }
    }
    assert!(seen > 50);
}

/// The contrast of two colours as the WCAG count it, 1 to 21.
fn contrast(one: Color32, other: Color32) -> f32 {
    let light = |color: Color32| {
        let [r, g, b, _] = egui::Rgba::from(color).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (one, other) = (light(one), light(other));
    one.max(other) / one.min(other)
}

#[test]
fn everything_can_be_read_in_both_themes() {
    // Known values, so that the measure is right.
    assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 0.1);
    assert!((contrast(Color32::from_gray(119), Color32::WHITE) - 4.48).abs() < 0.03);
    for draw in [Window::of as fn(Frame) -> Window, Window::dark] {
        for (name, frame) in every_frame(Language::En) {
            let window = draw(frame);
            let quiet = look::quiet_colors();
            let controls = window.controls();
            for text in window.painted() {
                let button = controls.iter().find(|control| {
                    control.name == text.text && control.rect.contains_rect(text.rect)
                });
                if button.is_some_and(|button| !button.enabled) {
                    continue;
                }
                let sign = [">", "!", "+", "^"].contains(&text.text.as_str());
                let secondary = quiet.contains(&text.color) && !text.monospace;
                let least = if sign || secondary || button.is_some() {
                    4.5
                } else {
                    7.0
                };
                // What is on the screen is this colour and not a part of it.
                assert_eq!(text.color.a(), 255, "{name}: {:?}", text.text);
                let has = contrast(text.color, text.ground);
                assert!(has >= least, "{name}: {has} for {:?}", text.text);
            }
        }
    }
}

/// By more than the sign in the margin: the colours are not nearly the same.
#[test]
fn a_command_and_its_output_have_colours_of_their_own() {
    use crate::draw::scripted::with_rows;
    use crate::draw::testing::frame_of;
    for draw in [Window::of as fn(Frame) -> Window, Window::dark] {
        let window = draw(frame_of(&with_rows(Language::En)));
        let color = |text: &str| window.text(text).color;
        assert!(contrast(color("x"), color("one")) > 1.5);
        assert_ne!(color("one"), color("two"));
    }
}
