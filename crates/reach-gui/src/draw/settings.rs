//! The settings: the relay and where it came from, the folder of the audit logs, the
//! version, and what there is to say of each.

use egui::{Align, Layout, Ui};
use reach_app::{Control, Note, SettingsScreen, Text};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::start::{relay, relay_height, said};
use super::{Pen, folder, say, top};

/// How high the text about the folder is at the most. Its path scrolls in there.
const MOST_OF_FOLDER: f32 = 76.0;

pub(super) fn settings(ui: &mut Ui, screen: &SettingsScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let width = look::page(ui).width();
    let spacing = ui.spacing().item_spacing.y;
    let logs = Note {
        sentence: Text::AuditLogs,
        rows: vec![screen.log_folder.clone()],
    };
    let relay_height = screen
        .relay
        .as_ref()
        .map_or(0.0, |one| relay_height(ui, one, language, width) + spacing);
    let below = relay_height
        + BUTTON_HEIGHT
        + spacing
        + GAP
        + spacing
        + folder::height(ui, &logs, pen, width, MOST_OF_FOLDER)
        + spacing
        + BUTTON_HEIGHT;
    pen.page_with_bar(
        ui,
        |ui, pen| {
            top(ui, pen, below + 2.0 * GAP, |ui| {
                say(ui, Text::Settings, language, Tone::Heading);
                said(ui, &screen.problems, language);
                said(ui, &screen.beside, language);
                if !screen.frames_watched {
                    say(ui, Text::FramesNotWatched, language, Tone::Plain);
                }
            });
        },
        0.0,
        |ui, pen| {
            ui.add_space(GAP);
            if let Some(one) = &screen.relay {
                relay(ui, one, language);
            }
            pen.buttons(ui, &[Control::ReplaceSetup, Control::ForgetSetup], &[]);
            ui.add_space(GAP);
            folder::folder(ui, &logs, pen, MOST_OF_FOLDER);
            pen.button(ui, Control::ShowLogFolder);
        },
        |_, _| {},
        |ui, pen| {
            ui.horizontal(|ui| {
                pen.button(ui, Control::Back);
                // Here and not a button: the second press of a double click on
                // "Settings" comes to this place.
                ui.with_layout(Layout::right_to_left(Align::Max), |ui| {
                    let words = Text::Version.in_language(language);
                    let version = format!("{words} {}", screen.version);
                    let version = Tone::Quiet.of(ui, version);
                    ui.add(egui::Label::new(version).wrap().selectable(false));
                });
            });
        },
    );
}
