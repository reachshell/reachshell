//! The end: why, what there was, and that nobody has access through reachshell any more.

use egui::Ui;
use reach_app::{Control, EndedScreen, Language, Summary, Text, Value};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{Pen, folder, foreign, label_not_verified, named, say, sentence};

/// How high the text about the folder is at the most: the reason for the end stands
/// above it.
const MOST_OF_FOLDER: f32 = 100.0;
/// Between the buttons. In German they need all of the smallest window.
const BETWEEN: f32 = 6.0;
/// The room of the line above why there can be no other invite.
const LINE: f32 = 6.0;

pub(super) fn ended(ui: &mut Ui, screen: &EndedScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let width = look::page(ui).width();
    let spacing = ui.spacing().item_spacing.y;
    // Why there can be no other invite stands with the button it is about, below
    // a line, so that nobody takes it for why the host ended.
    let no_other = screen.no_other_invite.map_or(0.0, |text| {
        let words = text.in_language(language);
        LINE + spacing + Tone::Plain.height(ui, words, width) + spacing
    });
    // At the bottom too: its button stays in sight, whatever stands above.
    let folder_height = screen.folder.as_ref().map_or(0.0, |note| {
        folder::height(ui, note, pen, width, MOST_OF_FOLDER) + spacing + GAP
    });
    // One button more than there is room for beside the others. It is there if the relay
    // refused its token.
    let has_settings = pen.offered(Control::Settings).is_some();
    let row_above = if has_settings {
        BUTTON_HEIGHT + spacing
    } else {
        0.0
    };
    let beside_settings = [Control::ShowLogFolder, Control::Settings];
    pen.page(
        ui,
        folder_height + row_above + no_other,
        |ui, _| {
            say(ui, screen.heading, language, Tone::Heading);
            say(ui, screen.sentence, language, Tone::Plain);
            if let Some(reason) = screen.reason {
                say(ui, reason, language, Tone::Plain);
            }
            for row in &screen.detail {
                foreign(ui, row);
            }
            // Nothing stands here in its place if it is not known.
            if let Some(access) = screen.access {
                say(ui, access, language, Tone::Strong);
            }
            if let Some(summary) = &screen.summary {
                ui.add_space(GAP);
                what_there_was(ui, summary, language);
            }
        },
        |ui, pen| {
            if let Some(note) = &screen.folder {
                folder::folder(ui, note, pen, MOST_OF_FOLDER);
                ui.add_space(GAP);
            }
            if has_settings {
                pen.buttons(ui, &beside_settings, &[]);
            }
            if let Some(text) = screen.no_other_invite {
                ui.add(egui::Separator::default().spacing(LINE));
                say(ui, text, language, Tone::Plain);
            }
        },
        |ui, pen| {
            let right = [Control::BackToStart, Control::Close, Control::NewInvite];
            let left: &[Control] = if has_settings {
                &[]
            } else {
                &[Control::ShowLogFolder]
            };
            ui.spacing_mut().item_spacing.x = BETWEEN;
            pen.buttons(ui, left, &right);
        },
    );
}

fn what_there_was(ui: &mut Ui, summary: &Summary, language: Language) {
    named(ui, Text::SummaryHelper, language, |ui| {
        label_not_verified(ui, &summary.label, language);
    });
    let count = |name, n| (name, Value::Count(n));
    let minutes = summary.duration.as_secs() / 60;
    let duration = match minutes {
        0 => (Text::UnderOneMinute, Vec::new()),
        1 => (Text::OneMinute, Vec::new()),
        n => (Text::Minutes, vec![count("n", n)]),
    };
    named(ui, Text::SummaryDuration, language, |ui| {
        sentence(ui, &duration, language);
    });
    let commands = match (summary.commands, summary.stopped) {
        (1, 0) => (Text::OneCommand, Vec::new()),
        (n, 0) => (Text::Commands, vec![count("n", n)]),
        (n, stopped) => (
            Text::CommandsStopped,
            vec![count("n", n), count("stopped", stopped)],
        ),
    };
    named(ui, Text::SummaryCommands, language, |ui| {
        sentence(ui, &commands, language);
    });
    named(ui, Text::SummaryFiles, language, |ui| {
        let files = vec![
            count("sent", summary.sent),
            count("received", summary.received),
        ];
        sentence(ui, &(Text::FilesSentAndReceived, files), language);
        if summary.broken_off > 0 {
            let broken_off = vec![count("n", summary.broken_off)];
            sentence(ui, &(Text::FilesBrokenOff, broken_off), language);
        }
    });
    if let Some(path) = &summary.audit_log {
        named(ui, Text::SummaryLog, language, |ui| foreign(ui, path));
    }
}
