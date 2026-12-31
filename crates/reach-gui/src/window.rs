//! The one window: how it is built, and what it draws.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use egui::ViewportCommand;
use reach_app::{Action, Effect, Language, Presence, Report, Screen, Text};

use crate::platform;

/// What the title bar and the task bar say.
pub(crate) const TITLE: &str = "reachshell";

/// The smallest the window can be made, so that what matters stays in view.
pub(crate) const MIN_WINDOW: [f32; 2] = [640.0, 480.0];

/// How the window is built, and the only place where that is said. Nothing here
/// hides it, minimises it or keeps it out of the task bar (invariant 5).
pub(crate) fn viewport() -> egui::ViewportBuilder {
    let viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_min_inner_size(MIN_WINDOW);
    let icon = include_bytes!("../../../assets/reachshell.png");
    match eframe::icon_data::from_png_bytes(icon) {
        Ok(icon) => viewport.with_icon(icon),
        // A window with another icon is better than none.
        Err(_) => viewport,
    }
}

/// What the window asks for in its first frame, whatever a shortcut or launcher
/// said about how to show it.
pub(crate) fn first_frame_commands() -> [ViewportCommand; 3] {
    [
        ViewportCommand::Visible(true),
        ViewportCommand::Minimized(false),
        ViewportCommand::Focus,
    ]
}

/// What the window is told, and the only source of it. It comes to the front if
/// the model says so and at no other time, and nothing here hides or minimises it
/// (invariant 5). `title` is given if it is another than before; it is a sentence
/// of the program's, so no label can be in it.
pub(crate) fn commands_for(
    effects: &[Effect],
    first_frame: bool,
    title: Option<(Text, Language)>,
) -> Vec<ViewportCommand> {
    let mut commands = Vec::new();
    if first_frame {
        commands.extend(first_frame_commands());
    }
    for effect in effects {
        match effect {
            Effect::RaiseWindow => {
                commands.extend(first_frame_commands());
                // Not every desktop lets a window come to the front by itself.
                // This one lights its entry in the task bar.
                commands.push(ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
            }
            Effect::Exit => commands.push(ViewportCommand::Close),
            // Not the window's.
            Effect::StartHost
            | Effect::Decide(_)
            | Effect::Disconnect
            | Effect::CopyInvite(_)
            | Effect::CopyPath(_)
            | Effect::ShowFolder(_)
            | Effect::StoreLanguage(_) => {}
        }
    }
    if let Some((title, language)) = title {
        let title = title.in_language(language).to_owned();
        commands.push(ViewportCommand::Title(title));
    }
    commands
}

/// Shows a folder in the file manager, on a thread of its own: the other program
/// can take its time, and "Disconnect" cannot. That thread gives the answer to
/// `report`. Without a thread the answer is returned.
#[cfg_attr(not(test), expect(dead_code, reason = "no host is started yet"))]
#[must_use]
pub(crate) fn show_folder(
    folder: PathBuf,
    report: impl FnOnce(Report) + Send + 'static,
) -> Option<Report> {
    let answer =
        |shown: io::Result<()>| Report::FolderShown(shown.map_err(|error| error.to_string()));
    let shows = move || report(answer(platform::show_folder(&folder)));
    let thread = std::thread::Builder::new().spawn(shows);
    thread.err().map(|error| answer(Err(error)))
}

/// How long the window of a live session goes without a frame at the most.
const NEXT_FRAME: Duration = Duration::from_secs(1);

/// Asks for the next frame of a live session, also if nothing changes: a frame
/// that does not come is how the driver learns that nobody can see the session.
/// For every `logic` and every `ui`.
#[cfg_attr(not(test), expect(dead_code, reason = "no host is started yet"))]
pub(crate) fn ask_for_the_next_frame(ctx: &egui::Context, screen: &Screen) {
    if matches!(screen, Screen::Live(_)) {
        ctx.request_repaint_after(NEXT_FRAME);
    }
}

/// Learns from the toolkit whether the system asks the window to draw. The
/// toolkit runs `logic` without `ui` for a window that is minimised or covered,
/// but also once for a frame that is late, so one alone says nothing.
#[cfg_attr(not(test), expect(dead_code, reason = "no host is started yet"))]
#[derive(Default)]
pub(crate) struct Signal {
    /// How many times `logic` ran since the last `ui`.
    undrawn: u8,
    away: bool,
}

#[cfg_attr(not(test), expect(dead_code, reason = "no host is started yet"))]
impl Signal {
    /// For every `logic`, before anything else. An action only if the presence
    /// changes.
    pub(crate) fn logic(&mut self) -> Option<Action> {
        // This one may still be followed by its `ui`; those before were not.
        let away = self.undrawn >= 2;
        self.undrawn = self.undrawn.saturating_add(1);
        let changes = away && !self.away;
        self.away |= away;
        changes.then_some(Action::Window(Presence::Away))
    }

    /// For every `ui`, before it draws.
    pub(crate) fn ui(&mut self) -> Option<Action> {
        self.undrawn = 0;
        std::mem::take(&mut self.away).then_some(Action::Window(Presence::Asked))
    }

    /// What to say with a frame that was drawn.
    pub(crate) fn presence(&self) -> Presence {
        if self.away {
            Presence::Away
        } else {
            Presence::Asked
        }
    }
}

/// The window's own state.
#[derive(Default)]
pub(crate) struct Window {
    /// Whether the first frame's commands have been sent. Later the place of the
    /// window is the person's business.
    shown: bool,
}

impl eframe::App for Window {
    /// Runs before `ui`, and also where `ui` does not: in a window that counts as
    /// minimised or covered, which is the one that has to be shown.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.shown {
            self.shown = true;
            // It could push "Disconnect" out of the window.
            ctx.options_mut(|options| options.zoom_with_keyboard = false);
            for command in commands_for(&[], true, None) {
                ctx.send_viewport_cmd(command);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.heading("What would you like to do?");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::draw::scripted::{ask, every_screen};
    use crate::draw::testing::LANGUAGES;

    #[test]
    fn invariant_5_the_window_is_built_visible_and_shows_itself() {
        let v = viewport();
        assert_ne!(v.visible, Some(false));
        assert_ne!(v.taskbar, Some(false));
        assert_eq!(v.min_inner_size, Some(MIN_WINDOW.into()));
        // Title, size and icon are all that is asked for. Every field is named and
        // none left to `..`: the builder of egui 0.38 cannot say "minimised", and
        // with a version that can, or that adds another way to hide, this does not
        // compile until somebody has looked at the new field.
        let egui::ViewportBuilder {
            title: Some(_),
            min_inner_size: Some(_),
            icon: Some(_),
            app_id: None,
            position: None,
            inner_size: None,
            max_inner_size: None,
            clamp_size_to_monitor_size: None,
            fullscreen: None,
            maximized: None,
            resizable: None,
            transparent: None,
            decorations: None,
            active: None,
            visible: None,
            fullsize_content_view: None,
            movable_by_window_background: None,
            title_shown: None,
            titlebar_buttons_shown: None,
            titlebar_shown: None,
            has_shadow: None,
            drag_and_drop: None,
            taskbar: None,
            close_button: None,
            minimize_button: None,
            maximize_button: None,
            window_level: None,
            mouse_passthrough: None,
            window_type: None,
            override_redirect: None,
            monitor: None,
        } = v
        else {
            panic!("the window is asked for something else: {v:?}");
        };
        assert!(matches!(
            first_frame_commands(),
            [
                ViewportCommand::Visible(true),
                ViewportCommand::Minimized(false),
                ViewportCommand::Focus
            ]
        ));

        // Afterwards the window comes to the front when the model says so, and
        // nothing else touches it. Here through every screen.
        let raises = [
            ViewportCommand::Visible(true),
            ViewportCommand::Minimized(false),
            ViewportCommand::Focus,
            ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational),
        ];
        let now = Instant::now();
        let (mut raised, mut first_frame) = (0, true);
        for language in LANGUAGES {
            for (name, mut app) in every_screen(language) {
                let mut run: Vec<Vec<Effect>> = vec![Vec::new()];
                run.push(app.action(Action::SetLanguage(other(language)), now));
                for action in [Action::ShowLogFolder, Action::GetHelp, Action::NewInvite] {
                    run.push(app.action(action, now));
                }
                run.push(ask(&mut app, "anna", false, now));
                for action in [Action::Disconnect, Action::Cancel, Action::CloseWindow] {
                    run.push(app.action(action, now));
                }
                for effects in run {
                    let title = Some((reach_app::title(app.screen()), language));
                    let mut commands = commands_for(&effects, first_frame, title);
                    commands.retain(|command| !matches!(command, ViewportCommand::Title(_)));
                    if first_frame {
                        let first: Vec<_> = commands.drain(..3).collect();
                        assert_eq!(first, first_frame_commands());
                        first_frame = false;
                    }
                    if effects.iter().any(|e| matches!(e, Effect::RaiseWindow)) {
                        raised += 1;
                        let raise: Vec<_> = commands.drain(..raises.len()).collect();
                        assert_eq!(raise, raises, "{name}");
                    }
                    let exits = effects.iter().any(|e| matches!(e, Effect::Exit));
                    let left = if exits {
                        &[ViewportCommand::Close][..]
                    } else {
                        &[]
                    };
                    assert_eq!(commands, left, "{name}");
                }
            }
        }
        assert!(raised > 0, "nothing was raised");
    }

    fn other(language: Language) -> Language {
        match language {
            Language::En => Language::De,
            Language::De => Language::En,
        }
    }

    #[test]
    fn the_session_is_in_the_title_and_the_label_is_not() {
        for language in LANGUAGES {
            for (name, app) in every_screen(language) {
                let title = reach_app::title(app.screen());
                let commands = commands_for(&[], false, Some((title, language)));
                let [ViewportCommand::Title(said)] = &commands[..] else {
                    panic!("{name}: {commands:?}");
                };
                assert_eq!(said, title.in_language(language));
                assert!(!said.contains("anna"), "{name}: {said}");
                let live = matches!(app.screen(), Screen::Live(_));
                assert_eq!(title == Text::TitleSession, live, "{name}");
            }
        }
        assert!(commands_for(&[], false, None).is_empty());
    }

    /// The thread that draws must not wait for another program, and an answer
    /// comes in any case.
    #[test]
    fn a_folder_that_cannot_be_shown_is_told_from_another_thread() {
        let (tell, told) = std::sync::mpsc::channel();
        let gone = tempfile::tempdir().unwrap().path().join("gone");
        let at_once = show_folder(gone, move |report| {
            tell.send((report, std::thread::current().id())).unwrap();
        });
        assert!(at_once.is_none());
        let (report, thread) = told.recv_timeout(Duration::from_secs(60)).unwrap();
        assert!(matches!(report, Report::FolderShown(Err(_))));
        assert_ne!(thread, std::thread::current().id());
    }

    #[test]
    fn invariant_5_the_toolkit_gets_the_window_as_it_is_built_here() {
        let options = crate::platform::native_options(viewport());
        assert_eq!(options.viewport, viewport());
        // Either of these could change the window afterwards.
        assert!(options.window_builder.is_none());
        assert!(options.event_loop_builder.is_none());
    }

    #[test]
    fn invariant_5_the_first_frame_shows_the_window_and_later_ones_leave_it_alone() {
        let ctx = egui::Context::default();
        let mut window = Window::default();
        // `logic` alone, as in a window that the system does not draw.
        let mut frame = || {
            let output = ctx.run_logic(&egui::RawInput::default(), |ctx| {
                eframe::App::logic(&mut window, ctx, &mut eframe::Frame::_new_kittest());
            });
            output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .cloned()
                .unwrap_or_default()
        };
        let first = frame();
        let second = frame();
        for command in first_frame_commands() {
            assert!(first.contains(&command), "{first:?}");
            assert!(!second.contains(&command), "{second:?}");
        }
    }

    /// Also in a window that the system does not draw, where only `logic` runs.
    #[test]
    fn a_live_session_asks_for_a_repaint_within_a_second() {
        for (name, app) in LANGUAGES.into_iter().flat_map(every_screen) {
            let ctx = egui::Context::default();
            let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
            let asks = std::sync::Arc::clone(&asked);
            ctx.set_request_repaint_callback(move |info| {
                *asks.lock().unwrap() = Some(info.delay);
            });
            // A new context asks for frames of its own at first.
            for _ in 0..3 {
                let _ = ctx.run_logic(&egui::RawInput::default(), |_| {});
            }
            asked.lock().unwrap().take();
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| {
                ask_for_the_next_frame(ctx, app.screen());
            });
            let delay = *asked.lock().unwrap();
            let live = matches!(app.screen(), Screen::Live(_));
            let soon = delay.is_some_and(|delay| delay <= Duration::from_secs(1));
            assert_eq!(soon, live, "{name}: {delay:?}");
        }
    }

    #[test]
    fn presence_follows_the_signal_and_a_slow_frame_is_not_away() {
        let mut signal = Signal::default();
        for _ in 0..3 {
            // Drawn as asked, then a frame that came late.
            for logic_alone in [0, 1] {
                for _ in 0..=logic_alone {
                    assert!(signal.logic().is_none());
                }
                assert!(signal.ui().is_none());
                assert_eq!(signal.presence(), Presence::Asked);
            }
            // Covered: said once, however long it lasts.
            assert!(signal.logic().is_none());
            assert!(signal.logic().is_none());
            let away = signal.logic();
            assert!(matches!(away, Some(Action::Window(Presence::Away))));
            for _ in 0..300 {
                assert!(signal.logic().is_none());
                assert_eq!(signal.presence(), Presence::Away);
            }
            let back = signal.ui();
            assert!(matches!(back, Some(Action::Window(Presence::Asked))));
            assert_eq!(signal.presence(), Presence::Asked);
        }
    }

    /// It would push "Disconnect" out of a small window. The scaling of the system
    /// is another thing and stays.
    #[test]
    fn no_key_makes_what_is_drawn_larger_or_smaller() {
        use egui::{Event, Key, Modifiers};
        for modifiers in [
            Modifiers::CTRL,
            Modifiers::COMMAND,
            Modifiers::MAC_CMD | Modifiers::COMMAND,
            Modifiers::CTRL | Modifiers::COMMAND,
        ] {
            for key in [Key::Plus, Key::Equals, Key::Minus] {
                let ctx = egui::Context::default();
                let mut window = Window::default();
                // In the first frame as in every other.
                for _ in 0..3 {
                    let press = Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    };
                    let input = egui::RawInput {
                        events: vec![press],
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| {
                        let mut frame = eframe::Frame::_new_kittest();
                        eframe::App::logic(&mut window, ui.ctx(), &mut frame);
                    });
                    output.textures_delta.clear();
                }
                let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
                output.textures_delta.clear();
                assert_eq!(ctx.zoom_factor(), 1.0, "{modifiers:?} {key:?}");
            }
        }
    }

    #[test]
    fn the_window_has_the_icon_of_the_project() {
        let icon = viewport().icon.unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
