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

impl Window {
    fn draw(&mut self, ui: &mut egui::Ui) {
        if !self.shown {
            self.shown = true;
            for command in first_frame_commands() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
        ui.heading("What would you like to do?");
    }
}

impl eframe::App for Window {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invariant_5_the_window_is_built_visible_and_shows_itself() {
        let v = viewport();
        assert_ne!(v.visible, Some(false));
        // The builder of egui 0.38 has no field for a minimised window. One that
        // is placed off the screen would be as hidden.
        assert_eq!(v.position, None);
        assert_ne!(v.taskbar, Some(false));
        assert_eq!(v.min_inner_size, Some(MIN_WINDOW.into()));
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
    fn invariant_5_the_first_frame_shows_the_window_and_later_ones_leave_it_alone() {
        let ctx = egui::Context::default();
        let mut window = Window::default();
        let mut frame = || {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| window.draw(ui));
            // Nothing is painted here, and egui insists on being told so.
            output.textures_delta.clear();
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .clone()
        };
        // egui adds commands of its own, for the theme.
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
