//! The one window: how it is built, and what it draws.

use std::time::Duration;

use egui::ViewportCommand;
use reach_app::{Action, Presence, Screen};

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
            for command in first_frame_commands() {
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
    use super::*;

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
        use crate::draw::{scripted::every_screen, testing::LANGUAGES};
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
