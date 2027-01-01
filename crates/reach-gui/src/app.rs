//! The window over its driver: takes a frame, draws it, hands back what the person
//! did, and says what it drew.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use egui::ViewportCommand;
use reach_app::{Action, Driver, Effect, Frame, Language, Text};
use tokio::sync::mpsc;

use crate::draw;
use crate::life::{Ending, Restart};
use crate::platform::{self, NotDrawn};
use crate::settings::{Keep, Settings};
use crate::window::{
    FileManager, Signal, Turns, ask_for_the_next_frame, commands_for, opens_too_low,
};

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
    turns: Arc<Turns>,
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
            turns: Arc::default(),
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
        self.carry_out(ui.ctx(), None, false);
        self.driver.drawn(frame.revision, self.signal.presence());
        self.was_drawn.store(true, Ordering::SeqCst);
        ask_for_the_next_frame(ui.ctx(), &frame.screen);
    }

    /// Does what the driver has for the window, and tells the window of it and of
    /// its new title, and whether it has opened too low.
    fn carry_out(&mut self, ctx: &egui::Context, title: Option<(Text, Language)>, too_low: bool) {
        let effects: Vec<_> = std::iter::from_fn(|| self.effects.try_recv().ok()).collect();
        let first_frame = !std::mem::replace(&mut self.shown, true);
        for command in commands_for(&effects, first_frame, too_low, title) {
            ctx.send_viewport_cmd(command);
        }
        for effect in effects {
            match effect {
                // The toolkit keeps its copies as it does, and does not say if the
                // system refuses them.
                Effect::CopyInvite(invite) => ctx.copy_text(invite.to_string()),
                Effect::CopyPath(path) => ctx.copy_text(path),
                Effect::CopyText(text) => ctx.copy_text(text.to_owned()),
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
                | Effect::RemoveCommandLine { .. } => {
                    keeps(effect, &self.settings);
                }
                // Among the commands above.
                Effect::RaiseWindow => {}
                // The driver's own.
                Effect::StartHost | Effect::Decide(_) | Effect::Disconnect => {}
            }
        }
    }

    /// The last call of the toolkit, if the program ends through it.
    fn is_over(&mut self) {
        self.ending.end();
    }
}

/// What is said if the window was opened and cannot be drawn in a loop of Windows.
fn sentence(missing: NotDrawn) -> &'static str {
    match missing {
        NotDrawn::InAMenu => {
            "reachshell-app cannot draw its window while a menu of it is open. If one stays open \
             during a session, the session ends."
        }
        NotDrawn::AtAHeldButton => {
            "reachshell-app cannot draw its window while a button of its title bar is held. If one \
             is held for long during a session, the session ends."
        }
    }
}

/// The window before the toolkit has made it. It is no app of the toolkit's yet, so that
/// none can run without [`Self::made`].
pub(crate) struct Unmade(Window);

impl Unmade {
    pub(crate) fn new(window: Window) -> Self {
        Self(window)
    }

    /// Has the system draw the window also while the event loop of the toolkit stands. If
    /// a part of that fails, `say` gets a sentence for it and the window opens all the
    /// same: the watch over its frames ends a session that it cannot show.
    pub(crate) fn made(
        self,
        created: &eframe::CreationContext<'_>,
        say: impl FnMut(&'static str),
    ) -> Box<dyn eframe::App> {
        let missing = platform::keep_drawing(created, self.0.turns.clone());
        missing.into_iter().map(sentence).for_each(say);
        Box::new(self.0)
    }

    #[cfg(test)]
    pub(crate) fn without_a_system(self) -> Window {
        self.0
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
        _ => return,
    });
}

impl eframe::App for Window {
    /// Runs before `ui`, and also where `ui` does not: in a window that counts as
    /// minimised or covered. So nothing here says that a frame was drawn.
    fn logic(&mut self, ctx: &egui::Context, toolkit: &mut eframe::Frame) {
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
        self.turns.turned(&frame.screen, Instant::now());
        let title = Some((frame.title, frame.language));
        let is_new = title != self.title;
        self.title = title;
        let too_low = !self.shown && opens_too_low(ctx, toolkit);
        self.carry_out(ctx, title.filter(|_| is_new), too_low);
        ask_for_the_next_frame(ctx, &frame.screen);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui, draw::frame);
    }

    platform::on_exit!(Window::is_over);
}

#[cfg(test)]
mod tests;
