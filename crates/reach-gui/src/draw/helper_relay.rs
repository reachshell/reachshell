//! The screens of a helper that are not drawn yet: each as its title and its controls.
//! What is entered is treated as on the finished one. The access token is in the secret
//! field of [`setup`](super::setup), and a text that was pasted for the address goes to
//! the model before the toolkit has it, since it can be a setup text or an invite.

use egui::{Event, Ui};
use reach_app::{Action, Control, HelperRelayScreen, Text};
use zeroize::Zeroizing;

use super::look::{self, Tone};
use super::{Pen, say, setup};

/// Takes what was pasted into the address field in this frame. It stands for the whole
/// address: the field has one in it from the first, and nobody wants a second one in the
/// middle of that.
fn take_pasted(ui: &Ui) -> Option<Zeroizing<String>> {
    let id = Pen::id(Control::RelayAddress);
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

pub(super) fn helper_relay(ui: &mut Ui, screen: &HelperRelayScreen, pen: &mut Pen<'_>) {
    let left = [Control::Back];
    let right = [Control::Cancel, Control::Continue];
    pen.page_with_buttons(ui, &left, &right, |ui, pen| {
        say(ui, Text::YourRelay, pen.language(), Tone::Heading);
        let mut changed = None;
        if let Some(enabled) = pen.offered(Control::RelayAddress) {
            let pasted = take_pasted(ui).filter(|_| enabled);
            let id = Pen::id(Control::RelayAddress);
            let name = Text::RelayAddress.in_language(pen.language());
            let mut address = screen.address.clone();
            look::text_field(ui, id, &mut address, name, enabled, false);
            if let Some(mut pasted) = pasted {
                changed = Some(std::mem::take(&mut *pasted));
            } else if address != screen.address {
                changed = Some(address);
            }
        }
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

/// Has the clipboard read for the token, wherever the focus was.
pub(super) fn paste_token(ui: &Ui) {
    let id = Pen::id(Control::TokenField);
    ui.memory_mut(|memory| memory.request_focus(id));
    setup::ask_for_the_clipboard(ui);
}

pub(super) fn prepare(ui: &mut Ui, pen: &mut Pen<'_>) {
    pen.page_with_buttons(ui, &[Control::Back], &[], |ui, pen| {
        say(ui, Text::PrepareHeading, pen.language(), Tone::Heading);
    });
}
