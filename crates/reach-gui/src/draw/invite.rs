//! The time before a helper connects.

use egui::Ui;
use reach_app::{Control, InviteScreen, InviteState, Language, Text, Value};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{Pen, foreign, note, say, toned};

pub(super) fn invite(ui: &mut Ui, screen: &InviteScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page(
        ui,
        BUTTON_HEIGHT,
        |ui, pen| {
            match &screen.state {
                InviteState::Connecting => {
                    say(ui, Text::ConnectingToRelay, language, Tone::Plain);
                    foreign(ui, &screen.relay);
                }
                InviteState::Unreachable(why) => trouble(ui, *why, language),
                InviteState::Ready {
                    invite,
                    left,
                    relay_trouble,
                } => {
                    look::notice(ui, |ui| {
                        say(ui, Text::Warning, language, Tone::Strong);
                        say(ui, Text::WarningAbout, language, Tone::Plain);
                    });
                    if let Some(why) = relay_trouble {
                        trouble(ui, *why, language);
                    }
                    say(ui, Text::InviteHeading, language, Tone::Heading);
                    look::field(ui, |ui| {
                        // Made by the program, and hard to miss where it wraps.
                        let text = egui::RichText::new(invite.as_str()).monospace();
                        ui.add(egui::Label::new(text).wrap().selectable(true));
                    });
                    ui.horizontal(|ui| {
                        pen.button(ui, Control::CopyInvite);
                        let valid = (Text::InviteValid, vec![("time", Value::Clock(*left))]);
                        toned(ui, &valid, language, Tone::Quiet);
                    });
                    say(ui, Text::InviteWhatToDo, language, Tone::Plain);
                }
            }
            for found in &screen.notes {
                ui.add_space(GAP);
                note(ui, found, language);
            }
        },
        |ui, pen| {
            ui.horizontal(|ui| {
                if matches!(screen.state, InviteState::Ready { .. }) {
                    say(ui, Text::WaitingForHelper, language, Tone::Quiet);
                }
                pen.buttons(ui, &[], &[Control::Cancel]);
            });
        },
    );
}

/// Why the relay cannot be used. The host goes on trying as long as this is there.
fn trouble(ui: &mut Ui, why: Text, language: Language) {
    look::notice(ui, |ui| {
        say(ui, why, language, Tone::Plain);
        say(ui, Text::StillTrying, language, Tone::Quiet);
    });
}
