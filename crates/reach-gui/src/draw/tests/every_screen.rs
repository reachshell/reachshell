//! What holds on every screen: which controls there are, in which order, and that
//! no foreign text gets in their way.

use egui::Key;
use reach_app::{Action, Control, Frame, KEYS_AFTER, Language, Offer, Screen, Text};

use super::{are, click, every_frame};
use crate::draw::scripted::{
    ask, asked_a_while_ago, connecting, ended, every_screen, files_stay, invited, live,
    longest_labels, relay_fails, relay_is_called, started, with_digits,
};
use crate::draw::testing::{LANGUAGES, ROWS, Window, frame_of, names};

#[test]
fn the_drawn_controls_are_the_offered_ones_enabled_as_said() {
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            let mut offered: Vec<(String, bool)> = frame
                .offers
                .iter()
                .flat_map(|offer| {
                    let names = names(*offer, &frame).into_iter();
                    names.map(|name| (name.to_owned(), offer.enabled))
                })
                .collect();
            if !frame.rows.is_empty() {
                // They have the focus for the keys that scroll.
                // After the bar, and the folder if it is named above them.
                let folder = frame
                    .offers
                    .iter()
                    .any(|one| one.control == Control::CopyPath);
                offered.insert(3 + usize::from(folder), (ROWS.to_owned(), true));
            }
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
                let rows = control.name == ROWS;
                assert!(!control.enabled || rows, "{name}: {}", control.name);
                window.click_at(control.rect.center());
            }
            let mut actions = window.actions();
            actions.retain(|action| *action != Action::ClickInWindow);
            are(&actions, &[]);

            frame.offers.clear();
            let mut left = Window::of(frame).controls();
            left.retain(|control| control.name != ROWS);
            assert!(left.is_empty(), "{name}");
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
        Control::CopyPath => Action::CopyPath,
        Control::ShowLogFolder => Action::ShowLogFolder,
        Control::LanguageSwitch | Control::CodeBoxes => panic!("no button"),
        other => panic!("not drawn yet: {other:?}"),
    };
    for language in LANGUAGES {
        for (name, frame) in every_frame(language) {
            for offer in frame.offers.clone() {
                let is_drawn = !names(offer, &frame).is_empty();
                if !offer.enabled || offer.control == Control::CodeBoxes || !is_drawn {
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
        // Not cut off where the part of the page ends that it is in.
        if offer.control != Control::CodeBoxes {
            let painted = window.painted().into_iter();
            let mut own = painted.filter(|own| own.text == words);
            let own = own.find(|own| control.rect.contains_rect(own.rect));
            let clip = own.expect(words).clip;
            assert!(
                clip.contains_rect(control.rect),
                "{name}: {words} is cut off"
            );
        }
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

/// What the threat model says of text from outside: what the fonts have can stand
/// in it as what it is, and what they lack is a box.
#[test]
fn the_fonts_have_the_signs_and_lack_the_scripts_that_the_threat_model_names() {
    let window = Window::of_app(started(Language::En, false));
    window.harness.ctx.fonts_mut(|fonts| {
        let font = egui::FontId::monospace(13.0);
        for c in "aßλжԱა➡→│█▶●∑".chars() {
            assert!(fonts.has_glyph(&font, c), "{c}");
        }
        for c in "אبก漢あ😀".chars() {
            assert!(!fonts.has_glyph(&font, c), "{c}");
        }
    });
}
