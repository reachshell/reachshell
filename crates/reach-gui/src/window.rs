//! The one window: how it is built, and what it draws.

use egui::ViewportCommand;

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

    #[test]
    fn the_window_has_the_icon_of_the_project() {
        let icon = viewport().icon.unwrap();
        assert_eq!((icon.width, icon.height), (256, 256));
    }
}
