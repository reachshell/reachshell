//! "Set up command line": what stands in the place of the settings while it is asked
//! about, and what came of it. What the person agrees to is above the button, and if it
//! is longer than the window it scrolls.

use egui::Ui;
use reach_app::{CommandLine, Control, Problem, Shown, Text};

use super::look::Tone;
use super::start::said;
use super::{Pen, foreign, note, said_with_rows, say};

/// Draws a panel. Of anything else there is nothing to draw here.
pub(super) fn panel(
    ui: &mut Ui,
    command_line: &CommandLine,
    problems: &[Problem],
    pen: &mut Pen<'_>,
) {
    let language = pen.language();
    let (left, right): (&[Control], &[Control]) = match command_line {
        CommandLine::Asking { .. } => (&[Control::Cancel], &[Control::ConfirmSetUp]),
        CommandLine::AskingToRemoveOther { .. } => (&[Control::Cancel], &[Control::ConfirmRemove]),
        _ => (&[Control::Back], &[]),
    };
    pen.page_with_buttons(ui, left, right, |ui, pen| {
        let heading = match command_line {
            CommandLine::AskingToRemoveOther { .. } | CommandLine::Removed => {
                Text::RemoveCommandLine
            }
            CommandLine::Failed(failed) if failed.sentence == Text::CommandLineNotRemoved => {
                Text::RemoveCommandLine
            }
            _ => Text::SetUpCommandLine,
        };
        say(ui, heading, language, Tone::Heading);
        said(ui, problems, language);
        let names = |ui: &mut Ui, sentence, path: &Shown| {
            said_with_rows(ui, sentence, std::slice::from_ref(path), language);
        };
        match command_line {
            CommandLine::Asking {
                shipped,
                target,
                replaces,
                changes,
            } => {
                names(ui, Text::CommandLineCopyFrom, shipped);
                names(ui, Text::CommandLineCopyTo, target);
                if *replaces {
                    say(ui, Text::CommandLineReplaces, language, Tone::Plain);
                }
                say(ui, *changes, language, Tone::Plain);
            }
            CommandLine::AskingToRemoveOther { target } => {
                foreign(ui, target);
                say(ui, Text::CommandLineOtherContent, language, Tone::Plain);
            }
            CommandLine::Done {
                done,
                line_to_add,
                note,
                ..
            } => {
                if let Some(done) = done {
                    say(ui, *done, language, Tone::Plain);
                }
                if let Some(note) = note {
                    say(ui, *note, language, Tone::Plain);
                }
                if let Some(line) = line_to_add {
                    let line = egui::RichText::new(*line).monospace();
                    ui.add(egui::Label::new(line).wrap().selectable(true));
                    pen.button(ui, Control::CopyLine);
                }
            }
            CommandLine::Removed => say(ui, Text::CommandLineRemoved, language, Tone::Plain),
            CommandLine::Failed(failed) => note(ui, failed, language),
            CommandLine::NotShipped | CommandLine::Elevated | CommandLine::Offered { .. } => {}
        }
    });
}
