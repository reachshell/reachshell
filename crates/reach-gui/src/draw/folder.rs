//! Where the folder of the logs is, if it was not shown: on the live view and at the
//! end, with a button beside it that copies its path.
//!
//! The path can be long, and what a system says of a failure too. So the text has a
//! height it does not exceed and scrolls in there, and the button is outside of it.

use egui::{Layout, Rect, Sense, Ui, UiBuilder, vec2};
use reach_app::{Control, Note, Text};

use super::look::{self, GAP, SMALL_BUTTON_HEIGHT, Tone};
use super::{Pen, foreign_lines, note};

/// How high it is in this width, `most` at the most.
pub(super) fn height(ui: &Ui, folder: &Note, pen: &Pen<'_>, width: f32, most: f32) -> f32 {
    let width = width - button_width(ui, pen) - GAP;
    let words = folder.sentence.in_language(pen.language());
    let sentence = Tone::Plain.height(ui, words, width);
    let spacing = ui.spacing().item_spacing.y;
    let rows = folder.rows.iter();
    let rows = rows.map(|row| spacing + foreign_lines(ui, row, width).size().y);
    // A point more, so that nothing scrolls that has room.
    let all = sentence + rows.sum::<f32>() + 1.0;
    all.max(SMALL_BUTTON_HEIGHT).min(most)
}

/// Draws it, as high as [`height`] says.
pub(super) fn folder(ui: &mut Ui, folder: &Note, pen: &mut Pen<'_>, most: f32) {
    let width = ui.available_width();
    let size = vec2(width, height(ui, folder, pen, width, most));
    let (place, _) = ui.allocate_exact_size(size, Sense::hover());
    let width = button_width(ui, pen);
    let text = place.with_max_x(place.right() - width - GAP);
    let mut text = ui.new_child(UiBuilder::new().max_rect(text));
    egui::ScrollArea::vertical()
        .id_salt("folder")
        .auto_shrink(false)
        .show(&mut text, |ui| note(ui, folder, pen.language()));
    let button = vec2(width, SMALL_BUTTON_HEIGHT);
    let button = Rect::from_min_size(place.right_top() - vec2(width, 0.0), button);
    // It fills this place with either of its words.
    let fills = Layout::centered_and_justified(egui::Direction::LeftToRight);
    let mut button = ui.new_child(UiBuilder::new().max_rect(button).layout(fills));
    pen.button(&mut button, Control::CopyPath);
}

/// Room for what it says before and after a press, so that nothing moves by it.
fn button_width(ui: &Ui, pen: &Pen<'_>) -> f32 {
    let width = |text: Text| look::button_width(ui, text.in_language(pen.language()));
    width(Text::CopyPath).max(width(Text::Copied))
}
