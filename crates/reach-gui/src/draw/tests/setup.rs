//! The setup text on its way through the window, the relay that Start names, and the
//! settings.

use egui::{Event, ImeEvent, Key, Modifiers, ViewportCommand};
use reach_app::{
    Action, App, Control, Language, Problem, RelayAtStart, Screen, Source, Text, fill,
};
use reach_proto::limits::MAX_SETUP_TEXT_LEN;
use reach_proto::setup::RelaySetup;

use super::{are, click, every_frame, key, let_go, tab_to};
use crate::draw::scripted::{
    TOKEN, at_settings, every_screen, invited, is_stored, longest_relay, refused, replacing,
    setting_up, settings_with_each_problem, setup_for, setup_with_each_problem, started,
    started_with, without_a_host_and_long,
};
use crate::draw::testing::{LANGUAGES, Window, frame_of, names};

const EN: Language = Language::En;

fn new_setup() -> RelaySetup {
    setup_for("new.example.org", true)
}

fn hint(language: Language) -> &'static str {
    Text::SetupFieldHint.in_language(language)
}

/// How many characters there are in the field, by the dots.
fn dots(window: &Window) -> usize {
    let painted = window.painted().into_iter();
    let is_dots = |text: &String| !text.is_empty() && text.chars().all(|c| c == '\u{2022}');
    let mut dots = painted.map(|painted| painted.text).filter(is_dots);
    let count = dots.next().map_or(0, |dots| dots.chars().count());
    assert_eq!(dots.next(), None);
    // Either they are there or the hint.
    assert_eq!(window.has_text(hint(EN)), count == 0);
    count
}

fn is_asked_for(window: &Window) -> usize {
    let commands = window.commands().iter();
    let asks = |one: &&ViewportCommand| matches!(one, ViewportCommand::RequestPaste);
    commands.filter(asks).count()
}

/// What the system answers to it, in a frame of its own.
fn paste(window: &mut Window, text: &str) {
    window.frame_with(vec![Event::Paste(text.to_owned())]);
    window.harness.step();
}

/// Neither says which text it was.
fn is_handed_on(window: &mut Window, text: &str) {
    are(
        &window.actions(),
        &[Action::PasteSetup(text.to_owned().into())],
    );
}

/// Nothing of the token or the setup text is painted, told to a screen reader, put
/// on the clipboard, or kept by the toolkit in the input of the last frame.
#[track_caller]
fn says_no_secret(window: &Window, secrets: &[&str]) {
    let painted = window.painted().into_iter().map(|painted| painted.text);
    for said in painted.chain(window.told()) {
        for secret in secrets {
            assert!(!said.contains(secret), "a secret is said");
        }
    }
    let output = &window.harness.output().platform_output;
    assert!(output.commands.is_empty(), "something is copied");
    window.harness.ctx.input(|input| {
        for event in input.events.iter().chain(&input.raw.events) {
            let holds = matches!(event, Event::Text(_) | Event::Paste(_));
            assert!(!holds, "the toolkit keeps what was typed");
        }
    });
}

#[test]
fn after_a_setup_text_is_accepted_undo_leaves_the_field_empty() {
    let text = new_setup().encode();
    let mut window = Window::of_app(setting_up(EN));
    click(&mut window, hint(EN));
    window.type_text(&text);
    // So long that the toolkit takes a step to go back to.
    window.pass(3.0);
    assert_eq!(dots(&window), text.len());
    window.actions();
    click(&mut window, Text::Continue.in_language(EN));
    is_handed_on(&mut window, &text);
    assert_eq!(dots(&window), 0);
    window.happens(|app, now| is_stored(app, &new_setup(), now));
    window.pass(1.0);
    assert!(window.has_text("new.example.org"));
    click(&mut window, Text::Settings.in_language(EN));
    click(&mut window, Text::ReplaceSetup.in_language(EN));
    click(&mut window, hint(EN));
    for (modifiers, key) in [
        (Modifiers::COMMAND, Key::Z),
        (Modifiers::COMMAND, Key::Z),
        (Modifiers::COMMAND | Modifiers::SHIFT, Key::Z),
        (Modifiers::COMMAND, Key::Y),
    ] {
        window.harness.key_press_modifiers(modifiers, key);
        window.harness.run();
        assert_eq!(dots(&window), 0, "{key:?}");
        says_no_secret(&window, &[TOKEN, &text]);
    }
}

/// Also where the person has not left the field: a refused text is gone as well.
#[test]
fn whatever_was_handed_on_is_gone_from_the_field() {
    for (text, _) in refused() {
        let mut window = Window::of_app(setting_up(EN));
        click(&mut window, hint(EN));
        window.type_text("abc");
        window.pass(3.0);
        paste(&mut window, &text);
        assert_eq!(dots(&window), text.len());
        window.actions();
        tab_to(&mut window, Text::Continue.in_language(EN));
        window.press(Key::Enter);
        is_handed_on(&mut window, &text);
        assert_eq!(dots(&window), 0);
        click(&mut window, hint(EN));
        window
            .harness
            .key_press_modifiers(Modifiers::COMMAND, Key::Z);
        window.harness.run();
        assert_eq!(dots(&window), 0);
    }
}

/// Nor does it copy the dots. That it is one for a password is what an input method is
/// told too.
#[test]
fn nothing_can_be_copied_out_of_the_field() {
    let mut window = Window::of_app(setting_up(EN));
    let password = window.names_of(egui::accesskit::Role::PasswordInput);
    assert_eq!(password, [hint(EN)]);
    paste(&mut window, "secret");
    click(&mut window, hint(EN));
    for event in [Event::Copy, Event::Cut] {
        window
            .harness
            .key_press_modifiers(Modifiers::COMMAND, Key::A);
        window.harness.run();
        window.frame_with(vec![event]);
        says_no_secret(&window, &["secret"]);
    }
    window.harness.step();
    assert_eq!(dots(&window), 0, "nothing was selected");
}

/// What a person typed and did not hand on goes with the screen.
#[test]
fn what_was_not_handed_on_goes_with_the_screen() {
    let mut window = Window::of_app(replacing(EN));
    paste(&mut window, "abc");
    assert_eq!(dots(&window), 3);
    click(&mut window, Text::Back.in_language(EN));
    click(&mut window, Text::ReplaceSetup.in_language(EN));
    assert_eq!(dots(&window), 0);
    window.actions();
    click(&mut window, Text::Continue.in_language(EN));
    is_handed_on(&mut window, "");
}

#[test]
fn the_token_is_never_drawn() {
    let text = new_setup().encode();
    let shown = &text[..12];
    let secrets = [TOKEN, shown];
    for language in LANGUAGES {
        let words = |text: Text| text.in_language(language);
        let mut window = Window::of_app(setting_up(language));
        // In quick succession, so that every frame is looked at.
        for c in text.chars() {
            if window.focused().is_none() {
                click(&mut window, hint(language));
            }
            window.frame_with(vec![Event::Text(c.to_string())]);
            says_no_secret(&window, &secrets);
        }
        window.frame_with(vec![Event::Paste(text.to_string())]);
        says_no_secret(&window, &secrets);
        for (modifiers, key) in [(Modifiers::COMMAND, Key::A), (Modifiers::NONE, Key::Home)] {
            window.harness.key_press_modifiers(modifiers, key);
            window.harness.step();
            says_no_secret(&window, &secrets);
        }
        for event in [Event::Copy, Event::Cut] {
            window
                .harness
                .key_press_modifiers(Modifiers::COMMAND, Key::A);
            window.frame_with(vec![event]);
            says_no_secret(&window, &secrets);
        }
        window.frame_with(vec![Event::Paste(text.to_string())]);
        window.actions();
        click(&mut window, words(Text::Continue));
        says_no_secret(&window, &secrets);
        is_handed_on(&mut window, &text);
        window.happens(|app, now| is_stored(app, &new_setup(), now));
        window.pass(1.5);
        assert!(window.has_text("new.example.org"));
        says_no_secret(&window, &secrets);
        click(&mut window, words(Text::Settings));
        assert!(window.has_text(words(Text::AuditLogs)));
        says_no_secret(&window, &secrets);
    }
    let mut frames = every_frame(EN);
    frames.push(("Invite", frame_of(&invited(EN))));
    for (name, frame) in frames {
        let window = Window::of(frame);
        let painted = window.painted().into_iter().map(|painted| painted.text);
        for said in painted.chain(window.told()) {
            assert!(!said.contains(TOKEN), "{name}");
        }
    }
}

/// The history that the toolkit keeps for "undo" has dots in it and no letter.
#[test]
fn the_toolkit_gets_dots_for_what_is_in_the_field() {
    let mut window = Window::of_app(setting_up(EN));
    click(&mut window, hint(EN));
    window.type_text("rss1.secret");
    window.pass(3.0);
    window.type_text("more");
    window.pass(3.0);
    let ctx = &window.harness.ctx;
    let field = ctx.memory(|memory| memory.focused()).unwrap();
    let state = egui::TextEdit::load_state(ctx, field).unwrap();
    let mut now = (egui::text::CCursorRange::default(), String::new());
    let mut steps = 0;
    let mut undoer = state.undoer();
    while let Some(before) = undoer.undo(&now) {
        now = before.clone();
        steps += 1;
        assert!(now.1.chars().all(|c| c == '\u{2022}'), "a letter is kept");
    }
    assert!(steps > 0, "there is no history to look at");
}

#[test]
fn paste_from_clipboard_takes_the_clipboard_once() {
    let mut window = Window::of_app(setting_up(EN));
    let button = Text::PasteFromClipboard.in_language(EN);
    // Not by itself, nor because the field is used.
    for _ in 0..3 {
        window.harness.step();
        assert_eq!(is_asked_for(&window), 0);
    }
    click(&mut window, hint(EN));
    assert_eq!(is_asked_for(&window), 0);
    for text in ["first", "second one"] {
        let at = window.control(button).rect.center();
        window.tap(at);
        assert_eq!(is_asked_for(&window), 1);
        window.frame_with(vec![Event::Paste(text.to_owned())]);
        assert_eq!(is_asked_for(&window), 0);
        // In the place of what was there.
        assert_eq!(dots(&window), text.len());
        window.harness.step();
        assert_eq!(is_asked_for(&window), 0);
    }
    // Nothing is handed on before the person says so.
    are(&window.actions(), &[]);
    click(&mut window, Text::Continue.in_language(EN));
    is_handed_on(&mut window, "second one");
    // While the disk is asked it reads nothing, and takes nothing either.
    window.happens(|app, now| {
        app.action(Action::PasteSetup(new_setup().encode()), now);
    });
    window.harness.step();
    assert!(!window.control(button).enabled);
    let at = window.control(button).rect.center();
    window.tap(at);
    assert_eq!(is_asked_for(&window), 0);
    paste(&mut window, "third");
    assert_eq!(dots(&window), 0);
}

/// Of megabytes only four times what a setup text can have is kept, and no letter of
/// it is laid out.
#[test]
fn a_paste_is_bounded_before_it_is_laid_out() {
    let long = "a".repeat(8 << 20);
    let marks = "\u{202e}\n\r\t\u{1b}[2J\u{0}\u{7}אבג\u{200b}".repeat(1 << 16);
    for text in [&long, &marks] {
        let mut window = Window::of_app(setting_up(EN));
        paste(&mut window, text);
        let kept = dots(&window);
        assert!(kept > MAX_SETUP_TEXT_LEN && kept <= 4 * MAX_SETUP_TEXT_LEN);
        window.actions();
        click(&mut window, Text::Continue.in_language(EN));
        let actions = window.actions();
        let [Action::PasteSetup(handed_on)] = &actions[..] else {
            panic!("{actions:?}");
        };
        assert!(text.starts_with(&***handed_on));
        // Nor does more come in by the keys.
        click(&mut window, hint(EN));
        window.frame_with(vec![Event::Text(long.clone())]);
        window.harness.step();
        assert!(dots(&window) <= 4 * MAX_SETUP_TEXT_LEN);
    }
}

/// As a chat hands it on: with line breaks, and signs around it.
#[test]
fn a_text_that_a_chat_wrapped_is_taken() {
    let text = new_setup().encode();
    let (begin, end) = text.split_at(20);
    let wrapped = format!("\u{201c}{begin}\r\n{end}\u{201d}\n");
    let mut window = Window::of_app(setting_up(EN));
    paste(&mut window, &wrapped);
    click(&mut window, Text::Continue.in_language(EN));
    window.happens(|app, now| is_stored(app, &new_setup(), now));
    window.pass(1.0);
    assert!(window.has_text("new.example.org"), "it was not taken");
}

/// Whatever moves in the field and changes it, the text and its dots stay together.
#[test]
fn the_field_can_be_edited() {
    let mut window = Window::of_app(setting_up(EN));
    click(&mut window, hint(EN));
    window.type_text("aücd");
    for key in [Key::ArrowLeft, Key::ArrowLeft, Key::Backspace] {
        window.press(key);
    }
    window.type_text("€x");
    window.press(Key::End);
    window.press(Key::Delete);
    window.type_text("e");
    // Not a way to press "Continue", and no letter either.
    window.press(Key::Enter);
    assert_eq!(window.focused().as_deref(), Some(hint(EN)));
    assert_eq!(dots(&window), 6);
    window.actions();
    click(&mut window, Text::Continue.in_language(EN));
    is_handed_on(&mut window, "a€xcde");
}

#[test]
fn each_setup_error_has_its_sentence_in_both_languages() {
    use reach_proto::setup::SetupError;
    let sentence = |error: &SetupError| match error {
        SetupError::AnInvite => Text::SetupAnInvite,
        SetupError::NotASetupText => Text::SetupNotOne,
        SetupError::Damaged => Text::SetupDamaged,
        SetupError::UnsupportedVersion(_) => Text::SetupNewer,
        SetupError::TooLong => Text::SetupTooLong,
        SetupError::BadRelay(_) => Text::SetupBadRelay,
    };
    let file = "/config/reachshell/relay_setup";
    for language in LANGUAGES {
        for (text, error) in refused() {
            let mut window = Window::of_app(setting_up(language));
            paste(&mut window, &text);
            click(&mut window, Text::Continue.in_language(language));
            assert!(window.has_text(sentence(&error).in_language(language)));
        }
        // Of the files too, in sight without scrolling and with all that belongs to
        // the problem.
        let mut said = 0;
        for app in setup_with_each_problem(language, file) {
            let Screen::Setup(setup) = app.screen() else {
                panic!("not Setup");
            };
            let problem = setup.problems[0].clone();
            let window = Window::of_app(app);
            for words in words_of(&problem, language) {
                is_whole(&window, &words);
                said += 1;
            }
        }
        assert!(said > 30, "{said}");
    }
}

fn words_of(problem: &Problem, language: Language) -> Vec<String> {
    use reach_app::SettingsFile::{BesideProgram, Stored};
    let file = problem.of.as_ref().map(|file| match file {
        Stored(path) => path.as_str().to_owned(),
        BesideProgram => Text::BesideUnusable.in_language(language).to_owned(),
    });
    let sentence = problem.sentence.in_language(language).to_owned();
    let rows = problem.rows.iter().map(|row| row.as_str().to_owned());
    file.into_iter().chain([sentence]).chain(rows).collect()
}

/// All of this text is in sight, once.
#[track_caller]
pub(super) fn is_whole(window: &Window, words: &str) {
    let text = window.text(words);
    let sight = text.clip.intersect(Window::window_rect());
    assert!(sight.contains_rect(text.rect), "{words} is cut off");
}

/// Setup with this in the field, in frames as short as those of a screen.
fn quick_with(app: App, text: &str) -> Window {
    let mut window = Window::quick(app);
    paste(&mut window, text);
    window.actions();
    window
}

fn denied(app: &mut App, now: std::time::Instant) {
    let denied = Err("denied".to_owned());
    app.report(reach_app::Report::SetupStored(denied), now);
}

/// The first press empties the field. The second would hand on nothing, and "This is
/// not a setup text" would stand where it said that this is an invite.
#[test]
fn a_double_click_on_continue_leaves_the_reason_there() {
    for language in LANGUAGES {
        for app in [setting_up(language), replacing(language)] {
            let mut window = quick_with(app, "rs1.AAAA");
            let at = window
                .control(Text::Continue.in_language(language))
                .rect
                .center();
            for _ in 0..3 {
                window.tap(at);
            }
            is_handed_on(&mut window, "rs1.AAAA");
            assert!(window.has_text(Text::SetupAnInvite.in_language(language)));
            // It is only the double click that is held back.
            window.pass(0.6);
            window.tap(at);
            is_handed_on(&mut window, "");
            assert!(window.has_text(Text::SetupAnInvite.in_language(language)));
        }
    }
}

#[test]
fn a_double_click_on_continue_leaves_the_reason_of_the_disk_there() {
    let text = new_setup().encode();
    let mut window = quick_with(replacing(EN), &text);
    let at = window.control(Text::Continue.in_language(EN)).rect.center();
    window.tap(at);
    window.happens(denied);
    window.tap(at);
    is_handed_on(&mut window, &text);
    assert!(window.has_text(Text::SetupNotStored.in_language(EN)));
    assert!(window.has_text("denied"));
}

/// "Settings" lies on Start where "Continue" was, and Start is the screen that names
/// the relay. Nor does a third press come through or any that follows as fast, also if
/// the second met a button that was disabled.
#[test]
fn a_double_click_on_continue_does_not_pass_start_by() {
    let text = new_setup().encode();
    for language in LANGUAGES {
        for before in 1..=2 {
            let mut window = quick_with(setting_up(language), &text);
            let words = Text::Continue.in_language(language);
            let at = window.control(words).rect.center();
            for _ in 0..before {
                window.tap(at);
            }
            window.happens(|app, now| is_stored(app, &new_setup(), now));
            window.harness.step();
            let settings = window.control(Text::Settings.in_language(language));
            assert!(settings.rect.contains(at) && settings.enabled);
            // Together longer than one double click may take.
            for _ in 0..8 {
                window.tap(at);
            }
            is_handed_on(&mut window, &text);
            assert!(matches!(window.screen(), Screen::Start(_)));
            window.pass(0.6);
            window.tap(at);
            are(&window.actions(), &[Action::OpenSettings]);
        }
    }
}

/// Two clicks on "Continue" so far apart, with the answer of the disk between them. The
/// first finds the button as it is, or disabled because an earlier one was taken.
#[track_caller]
fn does_not_pass_start_by(apart: f64, disabled: bool) {
    // `tap` presses in the second of its three frames.
    const FRAME: f64 = 0.02;
    let text = new_setup().encode();
    for language in LANGUAGES {
        let mut window = quick_with(setting_up(language), &text);
        let words = Text::Continue.in_language(language);
        let at = window.control(words).rect.center();
        window.tap(at);
        if disabled {
            window.pass(2.0);
            assert!(!window.control(words).enabled);
            window.tap(at);
        }
        let first = window.time() - FRAME;
        window.happens(|app, now| is_stored(app, &new_setup(), now));
        window.pass_until(first + apart - 2.5 * FRAME);
        let settings = window.control(Text::Settings.in_language(language));
        assert!(settings.rect.contains(at) && settings.enabled);
        window.tap(at);
        let took = window.time() - FRAME - first;
        assert!((took - apart).abs() < FRAME, "{took} and not {apart}");
        is_handed_on(&mut window, &text);
        assert!(matches!(window.screen(), Screen::Start(_)));
        window.pass(0.6);
        window.tap(at);
        are(&window.actions(), &[Action::OpenSettings]);
    }
}

/// For the toolkit a double click takes at most 0.3 seconds, for Windows 0.5.
#[test]
fn a_click_on_continue_and_one_after_0_35_seconds_do_not_pass_start_by() {
    does_not_pass_start_by(0.35, false);
}

#[test]
fn a_click_on_continue_and_one_after_0_45_seconds_do_not_pass_start_by() {
    does_not_pass_start_by(0.45, false);
}

#[test]
fn a_click_on_continue_and_one_after_0_55_seconds_do_not_pass_start_by() {
    does_not_pass_start_by(0.55, false);
}

/// A click on a disabled button does nothing, so the next one is not its second.
#[test]
fn a_click_on_the_disabled_continue_and_one_right_after_do_not_pass_start_by() {
    for apart in [0.1, 0.35, 0.45, 0.55] {
        does_not_pass_start_by(apart, true);
    }
}

/// The same with the keys: pressed twice, and held.
#[test]
fn the_keys_on_continue_take_no_reason_away_and_do_not_pass_start_by() {
    let words = Text::Continue.in_language(EN);
    let text = new_setup().encode();
    for with in [Key::Enter, Key::Space] {
        for held in [false, true] {
            let again = |window: &mut Window| {
                for _ in 0..40 {
                    if !held {
                        window.frame_with(vec![let_go(with)]);
                    }
                    window.frame_with(vec![key(with)]);
                }
            };
            let mut window = quick_with(setting_up(EN), "rs1.AAAA");
            tab_to(&mut window, words);
            again(&mut window);
            assert!(window.has_text(Text::SetupAnInvite.in_language(EN)));
            let handed_on = window.actions().len();
            assert_eq!(handed_on, if held { 1 } else { 40 });

            for fails in [true, false] {
                let mut window = quick_with(replacing(EN), &text);
                tab_to(&mut window, words);
                window.frame_with(vec![key(with)]);
                again(&mut window);
                if fails {
                    window.happens(denied);
                } else {
                    window.happens(|app, now| is_stored(app, &new_setup(), now));
                }
                again(&mut window);
                if fails {
                    assert!(window.has_text("denied"));
                } else {
                    is_handed_on(&mut window, &text);
                    assert!(matches!(window.screen(), Screen::Start(_)));
                }
            }
        }
    }
}

/// In a window of some height "Paste from clipboard" lies where "Replace setup text"
/// was. The clipboard is read when a person asks for it and not else.
#[test]
fn a_double_click_on_replace_does_not_read_the_clipboard() {
    let mut met = 0;
    for language in LANGUAGES {
        let paste = Text::PasteFromClipboard.in_language(language);
        let there = Window::of_app(replacing(language)).control(paste).rect;
        for app in std::iter::once(at_settings(started(language, false)))
            .chain(settings_with_each_problem(language))
        {
            let replace = Text::ReplaceSetup.in_language(language);
            let mut window = Window::quick(app);
            let button = window.control(replace).rect;
            let both = button.intersect(there);
            if !both.is_positive() {
                continue;
            }
            met += 1;
            let at = both.center();
            window.tap(at);
            assert!(matches!(window.screen(), Screen::Setup(_)));
            window.tap(at);
            assert_eq!(is_asked_for(&window), 0);
            window.pass(0.6);
            window.tap(at);
            assert_eq!(is_asked_for(&window), 1);
        }
    }
    assert!(met > 0, "the two are nowhere in one place");
}

/// A late answer of the disk can give Start another relay under the eyes of the
/// person, and enable "Get help" with it.
#[test]
fn get_help_waits_when_the_relay_that_start_names_changes() {
    let get_help = Text::GetHelp.in_language(EN);
    // Each differs in one thing from what was named before.
    let answers = [
        ("new.example.org", true, Source::Stored),
        ("relay.example.org", false, Source::Stored),
        ("relay.example.org", true, Source::BesideProgram),
    ];
    for (relay, has_token, source) in answers {
        let late = every_screen(EN).into_iter();
        let mut late = late.filter(|(name, _)| *name == "Start, the disk is late");
        let mut window = Window::quick(late.next().unwrap().1);
        window.pass(2.0);
        let Screen::Start(start) = window.screen() else {
            panic!("not Start");
        };
        let RelayAtStart::Ready(named) = &start.relay else {
            panic!("no relay");
        };
        assert_eq!(named.host_and_port.as_str(), "relay.example.org");
        assert!(named.has_token && named.source == Source::Stored);
        let at = window.control(get_help).rect.center();
        let answered = |app: &mut App, now| {
            let setup = setup_for(relay, has_token);
            let next = started_with(EN, false, &setup, source);
            let Screen::Start(start) = next.screen() else {
                panic!("not Start");
            };
            let RelayAtStart::Ready(relay) = start.relay.clone() else {
                panic!("no relay");
            };
            let setup = reach_app::SetupAtStart::Ready(relay);
            let report = reach_app::Report::SetupForgotten {
                failed: None,
                setup,
                beside: Vec::new(),
            };
            app.report(report, now);
        };
        window.happens(answered);
        window.harness.step();
        // The card has moved up: the sentence above it is gone.
        let now = window.control(get_help);
        assert!(now.enabled);
        assert!(window.has_text(relay));
        let at = if now.rect.contains(at) {
            at
        } else {
            now.rect.center()
        };
        window.tap(at);
        are(&window.actions(), &[]);
        window.pass(1.1);
        window.tap(at);
        are(&window.actions(), &[Action::GetHelp]);
    }
}

/// Behind dots nobody sees a letter that is in the wrong place.
#[test]
fn after_a_paste_the_cursor_stands_at_the_end() {
    let pasted = || Event::Paste("pasted".to_owned());
    let typed = |text: &str| Event::Text(text.to_owned());
    let preedit = |text: &str| {
        Event::Ime(ImeEvent::Preedit {
            text: text.to_owned(),
            active_range_chars: None,
        })
    };
    let commit = |text: &str| Event::Ime(ImeEvent::Commit(text.to_owned()));
    let cases = [
        (
            "paste, type",
            vec![vec![pasted()], vec![typed("x")]],
            "pastedx",
        ),
        (
            "type, paste, Backspace",
            vec![
                vec![typed("abc")],
                vec![pasted()],
                vec![key(Key::Backspace)],
            ],
            "paste",
        ),
        // In one frame they count in the order in which they came.
        (
            "in one frame",
            vec![vec![
                typed("abc"),
                key(Key::Backspace),
                pasted(),
                typed("x"),
            ]],
            "pastedx",
        ),
        (
            "in a composition",
            vec![
                vec![preedit("ab")],
                vec![pasted()],
                vec![commit("")],
                vec![typed("x")],
            ],
            "pastedx",
        ),
        (
            "in the frame of a composition",
            vec![
                vec![preedit("ab")],
                vec![preedit("abc"), pasted(), commit("abc")],
            ],
            "pasted",
        ),
    ];
    for (name, frames, expected) in cases {
        let mut window = Window::of_app(setting_up(EN));
        click(&mut window, hint(EN));
        for events in frames {
            let pastes = events.iter().any(|event| matches!(event, Event::Paste(_)));
            window.frame_with(events);
            if pastes {
                let ime = window.harness.output().platform_output.ime;
                assert!(
                    ime.is_some_and(|ime| ime.should_interrupt_composition),
                    "{name}"
                );
            }
        }
        window.actions();
        click(&mut window, Text::Continue.in_language(EN));
        let actions = window.actions();
        let [Action::PasteSetup(text)] = &actions[..] else {
            panic!("{actions:?}");
        };
        assert_eq!(text.as_str(), expected, "{name}");
    }
}

/// A paste drops what was typed into the field before it, and no key that was meant for
/// a button.
#[test]
fn a_paste_takes_no_key_from_a_button() {
    let mut window = Window::of_app(replacing(EN));
    tab_to(&mut window, Text::Back.in_language(EN));
    window.actions();
    window.frame_with(vec![key(Key::Enter), Event::Paste("pasted".to_owned())]);
    are(&window.actions(), &[Action::LeaveSettings]);
}

/// "relay.example.org." at the end of a line looks like a whole name. So a line that
/// goes on has the sign of the live view before it, in a margin of the program's.
#[test]
fn a_relay_name_that_wraps_says_so_on_each_line() {
    let long = format!(
        "{}.{}.a-stranger.example",
        "relay.example.org",
        "w".repeat(60)
    );
    for relay in [long, longest_relay()] {
        for source in [Source::Stored, Source::BesideProgram] {
            let start = || started_with(EN, false, &setup_for(&relay, true), source);
            for app in [start(), at_settings(start())] {
                let window = Window::of_app(app);
                let name = window.text(&relay);
                let signs = window.texts("+");
                assert!(name.lines.len() > 1);
                let at: Vec<f32> = signs.iter().map(|sign| sign.at.y).collect();
                assert_eq!(at, name.lines[1..], "{relay}");
                for sign in &signs {
                    assert!(sign.rect.right() < name.rect.left());
                }
            }
        }
    }
    let window = Window::of_app(started(EN, false));
    assert!(window.texts("+").is_empty(), "nothing goes on there");
}

/// The margin takes width, so a name can need a line more than without it. What scrolls
/// above the card gives the room for that, and "Get help" stays where it is.
#[test]
fn a_relay_name_that_wraps_moves_no_button() {
    let get_help = Text::GetHelp.in_language(EN);
    let mut places = Vec::new();
    for length in 1..=60 {
        let name = format!("{}.{}.example", "w".repeat(63), "w".repeat(length));
        let app = started_with(EN, false, &setup_for(&name, false), Source::Stored);
        let Screen::Start(start) = without_a_host_and_long(EN, &"why ".repeat(500))[0]
            .screen()
            .clone()
        else {
            panic!("not Start");
        };
        let mut frame = frame_of(&app);
        let Screen::Start(now) = &mut frame.screen else {
            panic!("not Start");
        };
        now.problems = start.problems;
        places.push(Window::of(frame).control(get_help).rect.bottom());
    }
    assert!(places.iter().all(|at| *at == places[0]), "{places:?}");
}

/// Everything a relay can be called, with and without a token, from each source,
/// and as much above it as there can be.
fn starts(language: Language) -> Vec<(String, App)> {
    let longest = longest_relay();
    let deceives = "relay.example.org.a-stranger.example";
    let mut starts = Vec::new();
    for relay in [
        "relay.example.org",
        "[2001:db8::1]:8443",
        deceives,
        &longest,
    ] {
        for has_token in [true, false] {
            for source in [Source::Stored, Source::BesideProgram] {
                let setup = setup_for(relay, has_token);
                let app = started_with(language, has_token, &setup, source);
                starts.push((relay.to_owned(), app));
            }
        }
    }
    // With as much above it as a system can say.
    let [with_problem, ..] = without_a_host_and_long(language, &"a long reason ".repeat(200));
    starts.push((longest, with_problem));
    starts
}

fn how(app: &App) -> String {
    let Screen::Start(start) = app.screen() else {
        panic!("not Start");
    };
    let language = app.language();
    let RelayAtStart::Ready(relay) = &start.relay else {
        panic!("no relay");
    };
    let access = relay.access().in_language(language);
    let source = relay.source.text().in_language(language);
    format!("{access} \u{b7} {source}")
}

/// Threat 27: by the time the host runs, its relay knows the address of this
/// computer. At the smallest size that the app asks for, and in every lower or
/// narrower window as long as any of the button is in sight.
#[test]
fn start_names_the_relay_wherever_get_help_can_be_pressed() {
    let low = (90..480).step_by(20).map(|height| (640, height));
    let narrow = (90..640).step_by(30).map(|width| (width, 480));
    let sizes: Vec<(u16, u16)> = low.chain(narrow).collect();
    for language in LANGUAGES {
        let get_help = Text::GetHelp.in_language(language);
        for (relay, app) in starts(language) {
            let how = how(&app);
            let mut window = Window::of_app(app);
            is_whole(&window, &relay);
            is_whole(&window, &how);
            assert!(window.text(&relay).monospace, "not as foreign text");
            let button = window.control(get_help);
            assert!(button.enabled);
            assert!(Window::window_rect().contains_rect(button.rect));
            assert!(window.text(&how).rect.bottom() < button.rect.top());
            let mut seen = 0;
            for (width, height) in &sizes {
                let size = egui::vec2(f32::from(*width), f32::from(*height));
                super::size::resize(&mut window, size);
                let sight = egui::Rect::from_min_size(Window::window_rect().min, size);
                // The button is the blue thing of the page.
                let is_button = |color| color == egui::Color32::from_rgb(31, 111, 235);
                let shapes = &window.harness.output().shapes;
                let is_seen = shapes.iter().any(|one| match &one.shape {
                    egui::Shape::Rect(rect) if is_button(rect.fill) => {
                        let seen = rect.rect.intersect(one.clip_rect).intersect(sight);
                        seen.is_positive()
                    }
                    _ => false,
                });
                if !is_seen {
                    continue;
                }
                seen += 1;
                for named in [&relay, &how] {
                    let named = window.texts(named);
                    let [named] = &named[..] else {
                        panic!("{size:?}: {relay} is not there");
                    };
                    let seen = named.clip.intersect(sight);
                    assert!(
                        seen.contains_rect(named.rect),
                        "{size:?}: {relay} is cut off"
                    );
                }
            }
            assert!(seen > 5, "the button was not found");
        }
    }
}

#[test]
fn settings_show_host_and_port_and_with_or_without_token() {
    for language in LANGUAGES {
        for (relay, app) in starts(language) {
            let how = how(&app);
            let window = Window::of_app(at_settings(app));
            assert!(window.has_text(Text::Relay.in_language(language)));
            is_whole(&window, &relay);
            is_whole(&window, &how);
            assert!(window.text(&relay).monospace);
        }
    }
}

/// Above what they are about, and whole when there is one of them.
#[test]
fn the_settings_say_each_problem() {
    for language in LANGUAGES {
        for app in settings_with_each_problem(language) {
            let Screen::Settings(settings) = app.screen().clone() else {
                panic!("not the settings");
            };
            let window = Window::tall(frame_of(&app));
            let problems = settings.problems.iter().chain(&settings.beside);
            for words in problems.flat_map(|problem| words_of(problem, language)) {
                // The path of the folder is there twice.
                assert!(window.has_text(&words), "{words}");
            }
            let not_watched = Text::FramesNotWatched.in_language(language);
            assert_eq!(window.has_text(not_watched), !settings.frames_watched);
        }
    }
}

/// On the four screens that wait for the disk, in the smallest window: the sentence is
/// whole, and it moves no button out.
#[test]
fn a_disk_that_is_late_is_said_on_each_screen_that_waits_for_it() {
    for language in LANGUAGES {
        let late = every_screen(language);
        let late: Vec<_> = late
            .iter()
            .filter(|(name, _)| name.ends_with("the disk is late"))
            .collect();
        assert_eq!(late.len(), 4);
        for (screen, app) in late {
            let frame = frame_of(app);
            let window = Window::of(frame.clone());
            is_whole(&window, Text::DiskIsLate.in_language(language));
            for offer in &frame.offers {
                for name in names(*offer, &frame) {
                    let place = window.control(name).rect;
                    assert!(
                        Window::window_rect().contains_rect(place),
                        "{screen}: {name}"
                    );
                }
            }
        }
    }
}

/// The version is one of the program's own words, like a digit.
#[test]
fn the_settings_name_the_version() {
    for language in LANGUAGES {
        let window = Window::of_app(at_settings(started(language, false)));
        let version = fill(&(Text::Version, Vec::new()), language);
        is_whole(&window, &format!("{version} 0.1.0"));
    }
}

/// What is drawn in the frame after the press is what is drawn of that screen in
/// German from the start.
#[test]
fn the_language_switch_changes_every_sentence_at_once() {
    let texts = |window: &Window| -> Vec<String> {
        let painted = window.painted().into_iter();
        painted.map(|painted| painted.text).collect()
    };
    for (name, app) in every_screen(EN) {
        if app.offers()[0].control != Control::LanguageSwitch {
            continue;
        }
        let mut window = Window::of_app(app);
        let english = texts(&window);
        let at = window.control("DE").rect.center();
        window.tap(at);
        window.harness.step();
        let frame = window.harness.state().frame.clone();
        assert_eq!(frame.language, Language::De, "{name}");
        let german = texts(&window);
        assert!(german != english, "{name}");
        assert!(german == texts(&Window::of(frame)), "{name}");
    }
}
