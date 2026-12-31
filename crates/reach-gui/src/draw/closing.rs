//! The two screens on which nothing is to be done: the wait for a host that is
//! being closed, and a second start of the app.

use egui::Ui;
use reach_app::{Control, Text};

use super::look::Tone;
use super::{Pen, say};

pub(super) fn closing(ui: &mut Ui, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[], |ui, _| {
        say(ui, Text::EndingTheSession, language, Tone::Strong);
    });
}

pub(super) fn already_open(ui: &mut Ui, pen: &mut Pen<'_>) {
    let language = pen.language();
    pen.page_with_buttons(ui, &[], &[Control::Close], |ui, _| {
        say(ui, Text::AlreadyOpen, language, Tone::Strong);
    });
}
