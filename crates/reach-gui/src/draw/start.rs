//! Before there is a host: Start, and the moment in which one is started. What it
//! says of the relay and of problems is on Setup and in the settings too.

use egui::{Align, Layout, Ui, vec2};
use reach_app::{Control, Language, Problem, Relay, SettingsFile, StartScreen, Text};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{NAMES, Pen, foreign, named, relay_name, relay_name_height, said_with_rows, say, top};

/// The file on top, then why, then what the system said.
pub(super) fn said(ui: &mut Ui, problems: &[Problem], language: Language) {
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

/// With a token or without, and where the setup text is.
fn how(relay: &Relay, language: Language) -> String {
    let [access, source] =
        [relay.access(), relay.source.text()].map(|text| text.in_language(language));
    format!("{access} \u{b7} {source}")
}

/// Which relay a host would use, whether with a token, and where that came from. The
/// name can be long, and all of it is there.
pub(super) fn relay(ui: &mut Ui, relay: &Relay, language: Language) {
    named(ui, Text::Relay, language, |ui| {
        relay_name(ui, &relay.host_and_port);
        let how = Tone::Quiet.of(ui, how(relay, language));
        ui.add(egui::Label::new(how).wrap().selectable(false));
    });
}

/// How high [`relay`] is in this width.
pub(super) fn relay_height(ui: &Ui, relay: &Relay, language: Language, width: f32) -> f32 {
    let width = width - NAMES - GAP;
    let name = relay_name_height(ui, &relay.host_and_port, width);
    let how = Tone::Quiet.height(ui, &how(relay, language), width);
    name + ui.spacing().item_spacing.y + how
}

/// "What would you like to do?", with one card.
///
/// The relay stands in it above "Get help": from the moment that is pressed the relay
/// has the address of this computer (threat 27). Only what is above the card scrolls,
/// and in a window too low for both the card is cut off from below, the button first.
pub(super) fn start(ui: &mut Ui, screen: &StartScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let about = Text::GetHelpAbout.in_language(language);
    let within = look::within_field(look::page(ui).width());
    let spacing = ui.spacing().item_spacing.y;
    let title = Text::GetHelp.in_language(language);
    let card = look::AROUND_FIELD
        + Tone::Strong.height(ui, title, within)
        + spacing
        + Tone::Plain.height(ui, about, within)
        + spacing
        + relay_height(ui, &screen.relay, language, within)
        + spacing
        + GAP
        + BUTTON_HEIGHT;
    pen.page_with_bar(
        ui,
        |ui, pen| {
            top(ui, pen, card + 2.0 * GAP, |ui| {
                say(ui, Text::StartHeading, language, Tone::Heading);
                said(ui, &screen.problems, language);
            });
        },
        0.0,
        |ui, pen| {
            ui.add_space(GAP);
            look::field(ui, |ui| {
                say(ui, Text::GetHelp, language, Tone::Strong);
                say(ui, Text::GetHelpAbout, language, Tone::Plain);
                relay(ui, &screen.relay, language);
                ui.add_space(GAP);
                pen.button(ui, Control::GetHelp);
            });
        },
        |_, _| {},
        |ui, pen| rights_and_settings(ui, screen, pen),
    );
}

fn rights_and_settings(ui: &mut Ui, screen: &StartScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let (rights, tone) = if screen.elevated {
        (Text::RunningAsAdministrator, Tone::Red)
    } else {
        (Text::RunningAsUser, Tone::Quiet)
    };
    ui.horizontal(|ui| {
        let buttons = [Control::RestartElevated, Control::Settings];
        let widths = buttons.map(|control| pen.width_of(ui, control));
        let taken: f32 = widths.iter().filter(|w| **w > 0.0).map(|w| w + GAP).sum();
        let room = vec2((ui.available_width() - taken).max(0.0), BUTTON_HEIGHT);
        ui.allocate_ui_with_layout(room, Layout::left_to_right(Align::Max), |ui| {
            ui.set_min_size(room);
            say(ui, rights, language, tone);
        });
        for control in buttons {
            pen.button(ui, control);
        }
    });
}

/// Between "Get help" and the first word of the host.
pub(super) fn starting(ui: &mut Ui, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[Control::Cancel], |ui, _| {
        say(ui, Text::Starting, language, Tone::Heading);
    });
}
