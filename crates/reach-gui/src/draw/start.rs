//! Before there is a host: Start, and the moment in which one is started. Setup
//! gets its field later in milestone 3.

use egui::Ui;
use reach_app::{
    Control, Language, Problem, SettingsFile, SettingsScreen, SetupScreen, StartScreen, Text,
};

use super::look::{self, GAP, Tone};
use super::{Pen, foreign, said_with_rows, say};

/// The file on top, then why, then what the system said.
fn said(ui: &mut Ui, problems: &[Problem], language: Language) {
    for problem in problems {
        match &problem.of {
            None => {}
            Some(SettingsFile::Stored(path)) => foreign(ui, path),
            Some(SettingsFile::BesideProgram) => {
                say(ui, Text::BesideUnusable, language, Tone::Plain);
            }
        }
        said_with_rows(ui, problem.sentence, &problem.rows, language);
    }
}

/// So far only what is wrong with the setup text that is there.
pub(super) fn setup(ui: &mut Ui, screen: &SetupScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[], |ui, _| {
        say(ui, Text::SetupHeading, language, Tone::Heading);
        said(ui, &screen.problems, language);
    });
}

/// Nobody comes here yet: the button for it is not drawn, nor are those of this
/// screen (milestone 3, Task 21).
pub(super) fn settings(ui: &mut Ui, screen: &SettingsScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[], |ui, _| {
        say(ui, Text::Settings, language, Tone::Heading);
        said(ui, &screen.problems, language);
    });
}

/// "What would you like to do?", with one card.
pub(super) fn start(ui: &mut Ui, screen: &StartScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let (rights, tone) = if screen.elevated {
        (Text::RunningAsAdministrator, Tone::Red)
    } else {
        (Text::RunningAsUser, Tone::Quiet)
    };
    pen.page(
        ui,
        0.0,
        |ui, pen| {
            say(ui, Text::StartHeading, language, Tone::Heading);
            said(ui, &screen.problems, language);
            ui.add_space(GAP);
            look::field(ui, |ui| {
                say(ui, Text::GetHelp, language, Tone::Strong);
                say(ui, Text::GetHelpAbout, language, Tone::Plain);
                ui.add_space(GAP);
                pen.button(ui, Control::GetHelp);
            });
        },
        |_, _| {},
        |ui, _| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Max), |ui| {
                say(ui, rights, language, tone);
            });
        },
    );
}

/// Between "Get help" and the first word of the host.
pub(super) fn starting(ui: &mut Ui, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[Control::Cancel], |ui, _| {
        say(ui, Text::Starting, language, Tone::Heading);
    });
}
