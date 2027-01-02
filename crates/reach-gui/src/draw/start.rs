//! Before there is a host: Start, and the moment in which one is started. What it
//! says of the relay and of problems is on Setup and in the settings too.

use egui::{Align, Label, Layout, Ui, vec2};
use reach_app::{
    Control, GiveHelp, Language, Problem, Relay, RelayAtStart, SessionRow, SessionState,
    SettingsFile, StartScreen, Text, Value,
};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::{
    NAMES, Pen, foreign, letters, named, relay_name, relay_name_height, said_with_rows, say,
    sentence, top,
};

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

/// What a card says above its button: what one does here, and what that is, or why it
/// cannot be done.
struct Card {
    title: Text,
    about: Text,
    control: Control,
}

impl Card {
    fn text_height(&self, ui: &Ui, language: Language, width: f32) -> f32 {
        Tone::Strong.height(ui, self.title.in_language(language), width)
            + ui.spacing().item_spacing.y
            + Tone::Plain.height(ui, self.about.in_language(language), width)
    }
}

/// How much of the list is in sight at the least, whatever stands above it: its heading
/// and a session.
const LEAST_OF_LIST: f32 = 74.0;

/// "What would you like to do?", with a card for each side and the list of sessions.
///
/// The relay stands above both: from the moment "Get help" is pressed the relay has the
/// address of this computer (threat 27). Of what is above the relay and of the list as
/// much is in sight as there is room for, and both scroll. In a window too low for the
/// cards these are cut off from below, the buttons first.
pub(super) fn start(ui: &mut Ui, screen: &StartScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let width = look::page(ui).width();
    let spacing = ui.spacing().item_spacing.y;
    let cards = [
        Card {
            title: Text::GetHelp,
            about: Text::GetHelpAbout,
            control: Control::GetHelp,
        },
        Card {
            title: Text::GiveHelp,
            about: match screen.give_help {
                GiveHelp::Offered => Text::GiveHelpAbout,
                GiveHelp::Elevated => Text::GiveHelpElevated,
            },
            control: Control::GiveHelp,
        },
    ];
    let card_width = ((width - GAP) / 2.0).max(0.0);
    let within = look::within_field(card_width);
    let heights = cards
        .iter()
        .map(|card| card.text_height(ui, language, within));
    let text_height = heights.fold(0.0, f32::max);
    let relay_height = match &screen.relay {
        RelayAtStart::Ready(one) => relay_height(ui, one, language, width) + spacing,
        RelayAtStart::Missing => {
            let words = Text::NoRelayYet.in_language(language);
            Tone::Plain.height(ui, words, width) + spacing
        }
        RelayAtStart::Problem(_) => 0.0,
    };
    let list = if screen.sessions.is_empty() {
        0.0
    } else {
        GAP + spacing + LEAST_OF_LIST
    };
    let cards_height = look::AROUND_FIELD + text_height + spacing + GAP + BUTTON_HEIGHT;
    let below = relay_height + cards_height + list;
    pen.page_with_bar(
        ui,
        |ui, pen| {
            top(ui, pen, below + 2.0 * GAP, |ui| {
                say(ui, Text::StartHeading, language, Tone::Heading);
                said(ui, &screen.problems, language);
                if let RelayAtStart::Problem(problem) = &screen.relay {
                    said(ui, std::slice::from_ref(problem), language);
                }
            });
        },
        0.0,
        |ui, pen| {
            ui.add_space(GAP);
            match &screen.relay {
                RelayAtStart::Ready(one) => relay(ui, one, language),
                RelayAtStart::Missing => say(ui, Text::NoRelayYet, language, Tone::Plain),
                RelayAtStart::Problem(_) => {}
            }
            ui.horizontal_top(|ui| {
                for card in cards {
                    ui.vertical(|ui| {
                        ui.set_width(card_width);
                        look::field(ui, |ui| {
                            let less = text_height - card.text_height(ui, language, within);
                            say(ui, card.title, language, Tone::Strong);
                            say(ui, card.about, language, Tone::Plain);
                            ui.add_space(GAP + less);
                            if pen.offered(card.control).is_some() {
                                pen.button(ui, card.control);
                            } else {
                                // So that both cards are of one height.
                                ui.add_space(BUTTON_HEIGHT);
                            }
                        });
                    });
                }
            });
            if !screen.sessions.is_empty() {
                ui.add_space(GAP);
                sessions(ui, screen, pen);
            }
        },
        |_, _| {},
        |ui, pen| rights_and_settings(ui, screen, pen),
    );
}

/// The list, which scrolls by itself: the cards stay where they are.
fn sessions(ui: &mut Ui, screen: &StartScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let mut area = egui::ScrollArea::vertical()
        .id_salt("sessions")
        .min_scrolled_height(0.0)
        .auto_shrink([false, true]);
    if pen.turn.fresh {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(ui, |ui| {
        say(ui, Text::SessionsHeading, language, Tone::Strong);
        for row in &screen.sessions {
            session(ui, row, pen);
        }
        if screen.more > 0 {
            let more = vec![("n", Value::Count(screen.more))];
            sentence(ui, &(Text::MoreSessions, more), language);
        }
    });
}

/// "Disconnect" is always the last thing of its row, also where "Show" is not offered,
/// so that it never comes to stand where that was.
fn session(ui: &mut Ui, row: &SessionRow, pen: &mut Pen<'_>) {
    let language = pen.language();
    let state = match row.state {
        _ if row.ending => Text::SessionBeingEnded,
        SessionState::Pending => Text::SessionWaits,
        SessionState::Active => Text::SessionConnected,
        SessionState::Silent => Text::SessionSilent,
        SessionState::Elevated => Text::SessionElevated,
    };
    ui.horizontal_top(|ui| {
        let buttons = [
            Control::ShowSession(row.name),
            Control::EndSession(row.name),
        ];
        let widths = buttons.map(|control| pen.width_of(ui, control));
        let taken: f32 = widths.iter().filter(|w| **w > 0.0).map(|w| w + GAP).sum();
        let room = (ui.available_width() - taken).max(0.0);
        ui.vertical(|ui| {
            ui.set_width(room);
            // Small letters, digits and hyphens: a session name has nothing else.
            ui.add(
                Label::new(letters(row.name.as_str()))
                    .wrap()
                    .selectable(true),
            );
            ui.spacing_mut().item_spacing.y = 1.0;
            say(ui, state, language, Tone::Quiet);
        });
        ui.horizontal(|ui| {
            for control in buttons {
                // The tab key goes to what is out of sight too.
                if let Some(button) = pen.button_drawn(ui, control)
                    && button.gained_focus()
                {
                    button.scroll_to_me(None);
                }
            }
        });
    });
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
