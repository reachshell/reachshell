//! A helper waits for an answer. The one screen on which something is allowed, and
//! that takes the code the person was told.
//!
//! The code boxes are drawn from the model and take the keys themselves. A text
//! field of the toolkit would keep the digits in a buffer and in its history of
//! changes, for as long as the window lives.

use egui::accesskit::Role;
use egui::{
    Align, Align2, CursorIcon, FontId, Layout, Rect, Sense, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};
use reach_app::{Action, ApprovalScreen, Control, Language, Text, Value};

use super::look::{self, BUTTON_HEIGHT, Tone};
use super::turn::By;
use super::{Pen, label_not_verified, named, say, toned};

const BOXES: usize = 6;
const BOX: Vec2 = vec2(42.0, 48.0);
const BETWEEN: f32 = 8.0;

pub(super) fn approval(ui: &mut Ui, screen: &ApprovalScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    // What is typed, and what it is typed for, stays in sight whatever the helper
    // calls itself.
    let width = look::page(ui).width();
    let spacing = ui.spacing().item_spacing.y;
    let heights = [
        Tone::Strong.height(ui, Text::AskForCode.in_language(language), width),
        BOX.y,
        Tone::Quiet.height(ui, Text::WrongCodeNote.in_language(language), width),
        Tone::Quiet.height(ui, Text::TimeToAnswer.in_language(language), width),
        BUTTON_HEIGHT,
    ];
    let foot = heights.iter().map(|height| height + spacing).sum::<f32>();
    pen.page(
        ui,
        foot,
        |ui, _| who(ui, screen, language),
        |ui, pen| {
            say(ui, Text::AskForCode, language, Tone::Strong);
            code_boxes(ui, screen, pen);
            say(ui, Text::WrongCodeNote, language, Tone::Quiet);
            let left = (
                Text::TimeToAnswer,
                vec![("time", Value::Clock(screen.left))],
            );
            toned(ui, &left, language, Tone::Quiet);
            pen.buttons(ui, &[Control::Deny], &[Control::Allow]);
        },
    );
}

/// Who asks, with what rights, and where the output goes.
fn who(ui: &mut Ui, screen: &ApprovalScreen, language: Language) {
    say(ui, Text::ApprovalHeading, language, Tone::Heading);
    named(ui, Text::CallsThemselves, language, |ui| {
        label_not_verified(ui, &screen.label, language);
    });
    named(ui, Text::DeviceFingerprint, language, |ui| {
        // The host core computes it. Whole: it wraps if it has to.
        let text = egui::RichText::new(&screen.device).monospace();
        ui.add(egui::Label::new(text).wrap().selectable(true));
    });
    named(ui, Text::RightsOfProgram, language, |ui| {
        if screen.elevated {
            say(ui, Text::AdministratorRights, language, Tone::Red);
        } else {
            ui.horizontal(|ui| {
                say(ui, Text::UserRights, language, Tone::Plain);
                look::tag(ui, Text::NotAnAdministrator.in_language(language));
            });
        }
    });
    look::notice(ui, |ui| say(ui, Text::AiNotice, language, Tone::Plain));
}

/// The six boxes, one control. They take keys only while they have the focus, and
/// they have it only once the person clicked them or came to them with the tab
/// key.
fn code_boxes(ui: &mut Ui, screen: &ApprovalScreen, pen: &mut Pen<'_>) {
    let Some(enabled) = pen.offered(Control::CodeBoxes) else {
        return;
    };
    let id = Pen::id(Control::CodeBoxes);
    let count = u8::try_from(BOXES).map_or(0.0, f32::from);
    let size = vec2(count * (BOX.x + BETWEEN) - BETWEEN, BOX.y);
    let (_, rect) = ui.allocate_space(size);
    let mut builder = UiBuilder::new().max_rect(rect);
    if !enabled {
        builder = builder.disabled();
    }
    let response = ui.new_child(builder).interact(rect, id, Sense::click());
    // It says that they are for typing, also in the first second.
    if response.contains_pointer() {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
    }

    // A click on them counts also if it comes before they take keys, which it
    // brings about: they get the focus as soon as they do.
    let waiting = id.with("clicked");
    if pen.turn.fresh {
        ui.data_mut(|data| data.remove::<bool>(waiting));
    }
    let pressed_here = ui.input(|input| {
        let at = input.pointer.interact_pos();
        !pen.turn.fresh && input.pointer.primary_pressed() && at.is_some_and(|at| rect.contains(at))
    });
    // Those of the frame that brought the focus were typed before it.
    if response.has_focus() && !response.gained_focus() {
        take_keys(ui, pen);
    }
    if !enabled {
        if pressed_here && !screen.takes_keys {
            ui.data_mut(|data| data.insert_temp(waiting, true));
        }
    } else if pressed_here || ui.data_mut(|data| data.remove_temp::<bool>(waiting)) == Some(true) {
        response.request_focus();
    }

    let name = Text::AskForCode.in_language(pen.language());
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::TextInput, enabled, name);
        // How many there are, and not which.
        info.current_text_value = Some("•".repeat(screen.digits.len()));
        info
    });
    draw_digits(ui, screen, rect, enabled, response.has_focus());
    look::ring(ui, &response);
    if enabled && !response.has_focus() && screen.digits.len() < BOXES {
        // In the room beside them, as high as they are, so that nothing moves when
        // it comes or goes.
        let beside = rect.with_min_x(rect.right() + 2.0 * BETWEEN);
        let beside = beside.with_max_x(ui.max_rect().right());
        let middle = Layout::left_to_right(Align::Center);
        let mut beside = ui.new_child(UiBuilder::new().max_rect(beside).layout(middle));
        say(
            &mut beside,
            Text::ClickTheBoxes,
            pen.language(),
            Tone::Plain,
        );
    }
}

/// Makes actions of the keys, in the order they were typed. Whether they count is
/// the model's to say.
fn take_keys(ui: &Ui, pen: &mut Pen<'_>) {
    let allow =
        pen.offered(Control::Allow) == Some(true) && pen.turn.counts(ui, Control::Allow, By::Key);
    ui.input(|input| {
        for event in &input.events {
            match event {
                egui::Event::Text(text) => {
                    let digits = text.chars().filter_map(|c| c.to_digit(10));
                    let digits = digits.filter_map(|digit| u8::try_from(digit).ok());
                    pen.out.extend(digits.map(Action::Digit));
                }
                egui::Event::Paste(text) => pen.out.push(Action::PasteCode(text.clone())),
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    pressed: true,
                    ..
                } => pen.out.push(Action::EraseDigit),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    pressed: true,
                    ..
                } if allow => pen.out.push(Action::Allow),
                _ => {}
            }
        }
    });
}

fn draw_digits(ui: &Ui, screen: &ApprovalScreen, rect: Rect, enabled: bool, focused: bool) {
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let mut place = Rect::from_min_size(rect.min, BOX);
    for at in 0..BOXES {
        let digit = screen.digits.get(at);
        let next = focused && at == screen.digits.len();
        look::code_box(ui, place, digit.is_some(), next, enabled);
        if let Some(digit) = digit.and_then(|digit| DIGITS.get(usize::from(*digit))) {
            // One by one, so that the toolkit never has two of them in one text.
            let color = ui.visuals().strong_text_color();
            let font = FontId::proportional(26.0);
            let painter = ui.painter();
            painter.text(place.center(), Align2::CENTER_CENTER, digit, font, color);
        }
        place = place.translate(vec2(BOX.x + BETWEEN, 0.0));
    }
}
