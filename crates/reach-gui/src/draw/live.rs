//! The live view: the bar above it, its rows, and the line below. Only the rows
//! scroll.

use std::cell::Cell;

use egui::{Align, Layout, Rect, Ui, UiBuilder, vec2};
use reach_app::{Control, LiveScreen, Text, Value, fill};

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::rows::rows;
use super::{Pen, label_not_verified, note, say, toned};

pub(super) fn live(ui: &mut Ui, screen: &LiveScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let recorded = Text::RecordedInLog.in_language(language);
    let foot = Tone::Quiet.height(ui, recorded, look::page(ui).width()) + GAP + BUTTON_HEIGHT;
    let named = Cell::new(None);
    pen.page_with_bar(
        ui,
        |ui, pen| bar(ui, screen, pen),
        foot,
        |ui, pen| {
            // It answers a click, so it stays in sight, and leaves the rows theirs.
            if let Some(folder) = &screen.folder {
                egui::ScrollArea::vertical()
                    .id_salt("folder")
                    .max_height(ui.available_height() * 0.45)
                    .auto_shrink([false, true])
                    .show(ui, |ui| note(ui, folder, language));
                ui.add_space(GAP);
            }
            named.set(rows(ui, pen));
        },
        |ui, pen| {
            say(ui, Text::RecordedInLog, language, Tone::Quiet);
            if let Some(command) = named.get() {
                output_above(ui, command, pen);
            }
            pen.buttons(ui, &[Control::NewActivity], &[Control::ShowLogFolder]);
        },
    );
}

/// In the place of "New activity below", which is there only while this is not:
/// one needs a view that stands still, the other one that follows its end. It takes
/// no room of its own.
fn output_above(ui: &mut Ui, command: u64, pen: &Pen<'_>) {
    let beside = pen.width_of(ui, Control::ShowLogFolder) + GAP;
    let size = vec2(ui.available_width() - beside, BUTTON_HEIGHT);
    let place = Rect::from_min_size(ui.cursor().min, size);
    let middle = Layout::left_to_right(Align::Center);
    let mut place = ui.new_child(UiBuilder::new().max_rect(place).layout(middle));
    let words = (Text::OutputAbove, vec![("n", Value::Number(command))]);
    toned(&mut place, &words, pen.language(), Tone::Plain);
}

/// Who is connected and since when, and "Disconnect", which stands at the right
/// end whatever the label is.
fn bar(ui: &mut Ui, screen: &LiveScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let count = |n, one, many| match n {
        1 => (one, Vec::new()),
        _ => (many, vec![("n", Value::Count(n))]),
    };
    // All of it is the program's own.
    let so_far = [
        (
            Text::ConnectedFor,
            vec![("time", Value::Clock(screen.since))],
        ),
        count(screen.commands, Text::OneCommand, Text::Commands),
        count(screen.files, Text::OneFile, Text::Files),
    ]
    .map(|filled| fill(&filled, language))
    .join(" · ");
    ui.horizontal_top(|ui| {
        let button = vec2(pen.width_of(ui, Control::Disconnect), BUTTON_HEIGHT);
        let room = ui.available_width() - button.x - GAP;
        ui.vertical(|ui| {
            ui.set_width(room);
            say(ui, Text::ConnectedTo, language, Tone::Strong);
            label_not_verified(ui, &screen.label, language);
            ui.add(egui::Label::new(Tone::Quiet.of(ui, so_far)).selectable(false));
        });
        // The row begins at the top, and the word stands where the row says. This
        // one is as high as the button, with the word in the middle.
        let middle = Layout::left_to_right(Align::Center);
        ui.allocate_ui_with_layout(button, middle, |ui| pen.button(ui, Control::Disconnect));
    });
    ui.separator();
}
