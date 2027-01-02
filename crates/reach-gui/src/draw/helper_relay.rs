//! The screens of a helper that are not drawn yet: each as its title and its controls.
//! What is entered is treated as on the finished one. The access token and the invite are
//! in the secret field of [`setup`](super::setup), and a text that was pasted for the
//! address or for a name goes to the model before the toolkit has it, since it can be a
//! setup text or an invite.

use egui::{Event, Ui};
use reach_app::{
    Action, Control, HelperEndedScreen, HelperRelayScreen, LeaveRunningScreen, PrepareScreen,
    SessionEndingScreen, Text, Value, WorkScreen,
};
use zeroize::Zeroizing;

use super::look::{self, Tone};
use super::{Pen, say, setup, toned};

/// Takes what was pasted into this field in this frame. It stands for the whole of it:
/// the address field has one in it from the first, and nobody wants a second one in the
/// middle of that.
fn take_pasted(ui: &Ui, of: Control) -> Option<Zeroizing<String>> {
    let id = Pen::id(of);
    let has_focus = ui.memory(|memory| memory.has_focus(id));
    let place = ui.ctx().read_response(id).map(|drawn| drawn.rect);
    let mut pasted = None;
    ui.input_mut(|input| {
        input.events.retain_mut(|event| {
            let text = match event {
                Event::Paste(text) if has_focus => text,
                // On Linux, where the pointer is.
                Event::MiddleClickPaste { pos, text }
                    if place.is_some_and(|place| place.contains(*pos)) =>
                {
                    text
                }
                _ => return true,
            };
            pasted = Some(Zeroizing::new(std::mem::take(text)));
            false
        });
    });
    pasted
}

/// The field of this control, whose content is no secret, if it is offered. Gives what it
/// holds now if that changed: what was typed, or what was pasted in this frame.
fn plain_field(
    ui: &mut Ui,
    pen: &Pen<'_>,
    of: Control,
    name: Text,
    holds: &str,
    pasted: Option<Zeroizing<String>>,
) -> Option<String> {
    let enabled = pen.offered(of)?;
    let name = name.in_language(pen.language());
    let mut text = holds.to_owned();
    look::text_field(ui, Pen::id(of), &mut text, name, enabled, false);
    match pasted.filter(|_| enabled) {
        Some(mut pasted) => Some(std::mem::take(&mut *pasted)),
        None => (text != holds).then_some(text),
    }
}

pub(super) fn helper_relay(ui: &mut Ui, screen: &HelperRelayScreen, pen: &mut Pen<'_>) {
    let left = [Control::Back];
    let right = [Control::Cancel, Control::Continue];
    pen.page_with_buttons(ui, &left, &right, |ui, pen| {
        say(ui, Text::YourRelay, pen.language(), Tone::Heading);
        let pasted = take_pasted(ui, Control::RelayAddress);
        let name = Text::RelayAddress;
        let mut changed = plain_field(
            ui,
            pen,
            Control::RelayAddress,
            name,
            &screen.address,
            pasted,
        );
        if setup::secret_field(ui, pen, Control::TokenField, Text::AccessToken) {
            // The model hears that it changed, and not what it is.
            changed.get_or_insert_with(|| screen.address.clone());
        }
        pen.out.extend(changed.map(Action::RelayAddressIs));
        for control in [
            Control::PasteToken,
            Control::UseSetupText,
            Control::TryAgain,
            Control::StoreAnyway,
        ] {
            pen.button(ui, control);
        }
    });
}

/// What "Continue" hands on. `done` is what the person did in this frame already: the
/// address in the frame is the one before that.
pub(super) fn hand_on(ui: &Ui, screen: &HelperRelayScreen, done: &[Action]) -> Action {
    let typed = done.iter().rev().find_map(|action| {
        let Action::RelayAddressIs(address) = action else {
            return None;
        };
        Some(address)
    });
    Action::ContinueRelay {
        address: typed.unwrap_or(&screen.address).clone(),
        token: setup::hand_on(ui, Control::TokenField),
    }
}

/// Has the clipboard read for this secret field, wherever the focus was.
pub(super) fn paste_into(ui: &Ui, of: Control) {
    let id = Pen::id(of);
    ui.memory_mut(|memory| memory.request_focus(id));
    setup::ask_for_the_clipboard(ui);
}

pub(super) fn prepare(ui: &mut Ui, screen: &PrepareScreen, pen: &mut Pen<'_>) {
    let (left, right) = ([Control::Back], [Control::Connect]);
    pen.page_with_buttons(ui, &left, &right, |ui, pen| {
        say(ui, Text::PrepareHeading, pen.language(), Tone::Heading);
        pen.button(ui, Control::CopySetupText);
        // Both before the field for the invite, which takes every paste that is left.
        let [person, own_name] =
            [Control::PersonField, Control::OwnNameField].map(|of| take_pasted(ui, of));
        let name = Text::WhoYouHelp;
        let holds = &screen.person;
        let typed = plain_field(ui, pen, Control::PersonField, name, holds, person);
        pen.out.extend(typed.map(Action::PersonIs));
        // The model hears of it with "Connect" and not before.
        setup::secret_field(ui, pen, Control::InviteField, Text::InviteFieldHint);
        pen.button(ui, Control::PasteFromClipboard);
        let name = Text::YourName;
        let holds = &screen.own_name;
        let typed = plain_field(ui, pen, Control::OwnNameField, name, holds, own_name);
        pen.out.extend(typed.map(Action::OwnNameIs));
        pen.button(ui, Control::ChangeRelay);
    });
}

pub(super) fn connecting(ui: &mut Ui, pen: &mut Pen<'_>) {
    pen.page_with_buttons(ui, &[], &[Control::Cancel], |ui, pen| {
        say(ui, Text::ConnectingToHost, pen.language(), Tone::Heading);
    });
}

pub(super) fn code(ui: &mut Ui, pen: &mut Pen<'_>) {
    // Of the first two one is offered.
    let left = [
        Control::HideCode,
        Control::ShowCode,
        Control::Disconnect,
        Control::Back,
    ];
    pen.page_with_buttons(ui, &left, &[], |ui, pen| {
        say(ui, Text::TellCode, pen.language(), Tone::Heading);
    });
}

pub(super) fn work(ui: &mut Ui, screen: &WorkScreen, pen: &mut Pen<'_>) {
    let left = [Control::NewActivity, Control::Back];
    pen.page_with_buttons(ui, &left, &[], |ui, pen| {
        let name = Value::Session(screen.name);
        let title = (Text::ConnectedSession, vec![("name", name)]);
        toned(ui, &title, pen.language(), Tone::Heading);
        for control in [
            Control::CopyAgentSentence,
            Control::Disconnect,
            Control::ShowLogFolder,
        ] {
            pen.button(ui, control);
        }
    });
}

pub(super) fn ended(ui: &mut Ui, screen: &HelperEndedScreen, pen: &mut Pen<'_>) {
    let (left, right) = (
        [Control::ShowLogFolder],
        [Control::NewSession, Control::Close],
    );
    pen.page_with_buttons(ui, &left, &right, |ui, pen| {
        toned(ui, &screen.why, pen.language(), Tone::Heading);
    });
}

pub(super) fn session_ending(ui: &mut Ui, screen: &SessionEndingScreen, pen: &mut Pen<'_>) {
    pen.page_with_buttons(ui, &[Control::Back], &[], |ui, pen| {
        let title = match screen.failed {
            None => Text::HelpBeingEnded,
            Some(_) => Text::SessionNotEnded,
        };
        say(ui, title, pen.language(), Tone::Heading);
    });
}

pub(super) fn leave_running(ui: &mut Ui, screen: &LeaveRunningScreen, pen: &mut Pen<'_>) {
    let left = [
        Control::EndAndClose,
        Control::LetGoOnAndClose,
        Control::Back,
    ];
    pen.page_with_buttons(ui, &left, &[], |ui, pen| {
        let title = match screen.names[..] {
            [] | [_] => Text::ClosingHeading,
            [..] => Text::ClosingHeadingSeveral,
        };
        say(ui, title, pen.language(), Tone::Heading);
    });
}
