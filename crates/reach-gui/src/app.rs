//! The window over its driver: takes a frame, draws it, hands back what the person
//! did, and says what it drew.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui::ViewportCommand;
use reach_app::{Action, Driver, Effect, Frame, Language, Text};
use tokio::sync::mpsc;

use crate::draw;
use crate::life::{Ending, Restart};
use crate::platform;
use crate::settings::{Keep, Settings};
use crate::window::{FileManager, Signal, ask_for_the_next_frame, commands_for};

/// The one window of the app.
pub(crate) struct Window {
    driver: Driver,
    /// What the driver has for the window to do.
    effects: mpsc::Receiver<Effect>,
    ending: Ending,
    /// What it hands on to the disk. Nothing here waits for that.
    settings: Settings,
    restart: Restart,
    file_manager: FileManager,
    signal: Signal,
    /// Whether the first frame's commands have been sent. Later the place of the
    /// window is the person's business.
    shown: bool,
    title: Option<(Text, Language)>,
    /// Whether the model said that the program ends. Only then the window closes.
    exits: bool,
    /// Set once a frame was drawn, for whoever is there after the window.
    was_drawn: Arc<AtomicBool>,
}

impl Window {
    pub(crate) fn new(
        driver: Driver,
        effects: mpsc::Receiver<Effect>,
        settings: Settings,
        ending: Ending,
        restart: Restart,
        file_manager: FileManager,
        was_drawn: Arc<AtomicBool>,
    ) -> Self {
        Self {
            settings,
            restart,
            file_manager,
            driver,
            effects,
            ending,
            signal: Signal::default(),
            shown: false,
            title: None,
            exits: false,
            was_drawn,
        }
    }

    /// Draws with `draw` the frame the driver gives now. That is a copy, so the
    /// driver goes on meanwhile.
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        draw: impl FnOnce(&mut egui::Ui, &Frame, &mut Vec<Action>),
    ) {
        if let Some(action) = self.signal.ui() {
            self.driver.act(action);
        }
        let frame = draw::rows::take(ui.ctx(), |rows| self.driver.frame(rows));
        let mut actions = Vec::new();
        draw(ui, &frame, &mut actions);
        for action in actions {
            self.driver.act(action);
        }
        // In the frame of the press: from the next one on the screen says "Copied".
        // And before the report, by which the driver judges a full channel.
        self.carry_out(ui.ctx(), None);
        self.driver.drawn(frame.revision, self.signal.presence());
        self.was_drawn.store(true, Ordering::SeqCst);
        ask_for_the_next_frame(ui.ctx(), &frame.screen);
    }

    /// Does what the driver has for the window, and tells the window of it and of
    /// its new title.
    fn carry_out(&mut self, ctx: &egui::Context, title: Option<(Text, Language)>) {
        let effects: Vec<_> = std::iter::from_fn(|| self.effects.try_recv().ok()).collect();
        let first_frame = !std::mem::replace(&mut self.shown, true);
        for command in commands_for(&effects, first_frame, title) {
            ctx.send_viewport_cmd(command);
        }
        for effect in effects {
            match effect {
                // The toolkit keeps its copies as it does, and does not say if the
                // system refuses them.
                Effect::CopyInvite(secret) | Effect::CopySetupText(secret) => {
                    ctx.copy_text(secret.to_string());
                }
                Effect::CopySentence(text) => ctx.copy_text(text),
                Effect::CopyPath(path) => ctx.copy_text(path),
                Effect::CopyText(text) => ctx.copy_text(text.to_owned()),
                Effect::FillToken(token) => draw::fill_token(ctx, &token),
                Effect::ShowFolder(folder) => {
                    let driver = self.driver.clone();
                    let answer = self
                        .file_manager
                        .show(folder, move |report| driver.report(report));
                    if let Some(report) = answer {
                        self.driver.report(report);
                    }
                }
                Effect::RestartElevated => {
                    let driver = self.driver.clone();
                    let answer = self.restart.ask(move |report| driver.report(report));
                    if let Some(report) = answer {
                        self.driver.report(report);
                    }
                }
                Effect::Exit => {
                    self.exits = true;
                    self.ending.needs_no_wait();
                }
                Effect::StoreLanguage(_)
                | Effect::StoreSetup(_)
                | Effect::ForgetSetup
                | Effect::LookAtCommandLine
                | Effect::SetUpCommandLine { .. }
                | Effect::RemoveCommandLine { .. }
                | Effect::StoreHelperName(_) => {
                    keeps(effect, &self.settings);
                }
                // Among the commands above.
                Effect::RaiseWindow => {}
                // The driver's own, and the helper's task's, which never come here.
                Effect::StartHost
                | Effect::Decide(_)
                | Effect::Disconnect
                | Effect::WantSetupText
                | Effect::Helper(_) => {}
            }
        }
    }

    /// The last call of the toolkit, if the program ends through it.
    fn is_over(&mut self) {
        self.ending.end();
    }
}

/// Hands on what is to be done on the disk, and nothing else.
pub(crate) fn keeps(effect: Effect, settings: &Settings) {
    settings.keep(match effect {
        Effect::StoreLanguage(language) => Keep::Language(language),
        Effect::StoreSetup(text) => Keep::Setup(text),
        Effect::ForgetSetup => Keep::NoSetup,
        Effect::LookAtCommandLine => Keep::ALookAtCommandLine,
        Effect::SetUpCommandLine { may_replace } => Keep::CommandLine { may_replace },
        Effect::RemoveCommandLine { although_other } => Keep::NoCommandLine { although_other },
        Effect::StoreHelperName(name) => Keep::HelperName(name),
        _ => return,
    });
}

impl eframe::App for Window {
    /// Runs before `ui`, and also where `ui` does not: in a window that counts as
    /// minimised or covered. So nothing here says that a frame was drawn.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.shown {
            ctx.options_mut(|options| {
                // It could push "Disconnect" out of the window.
                options.zoom_with_keyboard = false;
                // Each time the window is run through is one frame that is drawn.
                // Counts from the second frame on; in the first there is no host.
                options.max_passes = NonZeroUsize::MIN;
            });
        }
        if let Some(action) = self.signal.logic() {
            self.driver.act(action);
        }
        // The toolkit asks in the same way after the window was told to close.
        if !self.exits && ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.driver.act(Action::CloseWindow);
        }
        let frame = self.driver.frame(0..0);
        let title = Some((frame.title, frame.language));
        let is_new = title != self.title;
        self.title = title;
        self.carry_out(ctx, title.filter(|_| is_new));
        ask_for_the_next_frame(ctx, &frame.screen);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui, draw::frame);
    }

    platform::on_exit!(Window::is_over);
}

#[cfg(test)]
mod tests;
