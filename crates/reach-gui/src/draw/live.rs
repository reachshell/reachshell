//! The live view: the bar above it, its rows, and the line below. Only the rows
//! scroll.

use std::cell::Cell;

use egui::{Align, Layout, Rect, Sense, Ui, UiBuilder, vec2};
use reach_app::{Control, LiveScreen, Text, Value, fill};

use super::folder::folder;
use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::rows::rows;
use super::{Pen, label_not_verified, say, toned};

pub(super) fn live(ui: &mut Ui, screen: &LiveScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let recorded = Text::RecordedInLog.in_language(language);
    let spacing = ui.spacing().item_spacing.y;
    let above = Tone::Quiet.height(ui, recorded, look::page(ui).width()) + spacing;
    let named = Cell::new(None);
    pen.page_with_bar(
        ui,
        |ui, pen| bar(ui, screen, pen),
        above,
        |ui, pen| {
            // It answers a click, so it stays in sight, and leaves the rows theirs.
            if let Some(note) = &screen.folder {
                folder(ui, note, pen, ui.available_height() * 0.45);
                ui.add_space(GAP);
            }
            named.set(rows(ui, pen));
        },
        |ui, _| {
            say(ui, Text::RecordedInLog, language, Tone::Quiet);
        },
        |ui, pen| {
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
    let row = ui.available_rect_before_wrap();
    let size = vec2(pen.width_of(ui, Control::Disconnect), BUTTON_HEIGHT);
    let button = Rect::from_min_size(row.right_top() - vec2(size.x, 0.0), size);
    // Before the text, and at a place of its own: what is beside it cannot move it.
    let mut at_right = ui.new_child(UiBuilder::new().max_rect(button));
    pen.button(&mut at_right, Control::Disconnect);
    let right = button.left() - GAP;
    let mut text = ui.new_child(UiBuilder::new().max_rect(row.with_max_x(right)));
    let clip = text.clip_rect();
    text.set_clip_rect(clip.with_max_x(clip.right().min(right)));
    say(&mut text, Text::ConnectedTo, language, Tone::Strong);
    label_not_verified(&mut text, &screen.label, language);
    let so_far = Tone::Quiet.of(&text, so_far);
    text.add(egui::Label::new(so_far).selectable(false));
    let height = text.min_rect().height().max(size.y);
    ui.allocate_exact_size(vec2(row.width(), height), Sense::hover());
    ui.separator();
}
