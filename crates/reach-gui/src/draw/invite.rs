//! The time before a helper connects.

use egui::Ui;
use reach_app::{Control, InviteScreen, InviteState, Language, Text, Value};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{Pen, foreign, note, say, toned};

pub(super) fn invite(ui: &mut Ui, screen: &InviteScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let ready = match &screen.state {
        InviteState::Ready { left, .. } => Some(*left),
        _ => None,
    };
    // "Copy invite" and what to do with it stay in sight, however long the invite
    // and what is above it are.
    let spacing = ui.spacing().item_spacing.y;
    let to_do = Text::InviteWhatToDo.in_language(language);
    let to_do = Tone::Plain.height(ui, to_do, look::page(ui).width());
    let above = match ready {
        Some(_) => BUTTON_HEIGHT + spacing + to_do + spacing,
        None => 0.0,
    };
    pen.page(
        ui,
        above,
        |ui, _| {
            match &screen.state {
                InviteState::Connecting => {
                    say(ui, Text::ConnectingToRelay, language, Tone::Plain);
                    foreign(ui, &screen.relay);
                }
                InviteState::Unreachable(why) => trouble(ui, *why, language),
                InviteState::Ready {
                    invite,
                    relay_trouble,
                    ..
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
                }
            }
            for found in &screen.notes {
                ui.add_space(GAP);
                note(ui, found, language);
            }
        },
        |ui, pen| {
            if let Some(left) = ready {
                ui.horizontal(|ui| {
                    pen.button(ui, Control::CopyInvite);
                    let valid = (Text::InviteValid, vec![("time", Value::Clock(left))]);
                    toned(ui, &valid, language, Tone::Quiet);
                });
                say(ui, Text::InviteWhatToDo, language, Tone::Plain);
            }
        },
        |ui, pen| {
            ui.horizontal(|ui| {
                if ready.is_some() {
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
