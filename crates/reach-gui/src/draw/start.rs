//! Before there is a host: Start, and the moment in which one is started. Setup
//! gets its field later in milestone 3.

use egui::Ui;
use reach_app::{Control, SetupScreen, StartScreen, Text};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{Pen, said_with_rows, say};

/// So far only what is wrong with the setup text that is there.
pub(super) fn setup(ui: &mut Ui, screen: &SetupScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page(
        ui,
        0.0,
        |ui, _| {
            say(ui, Text::SetupHeading, language, Tone::Heading);
            if let Some((sentence, rows)) = &screen.problem {
                said_with_rows(ui, *sentence, rows, language);
            }
        },
        |_, _| {},
    );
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
        BUTTON_HEIGHT,
        |ui, pen| {
            say(ui, Text::StartHeading, language, Tone::Heading);
            if let Some((sentence, rows)) = &screen.problem {
                said_with_rows(ui, *sentence, rows, language);
            }
            ui.add_space(GAP);
            look::field(ui, |ui| {
                say(ui, Text::GetHelp, language, Tone::Strong);
                say(ui, Text::GetHelpAbout, language, Tone::Plain);
                ui.add_space(GAP);
                pen.button(ui, Control::GetHelp);
            });
        },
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
