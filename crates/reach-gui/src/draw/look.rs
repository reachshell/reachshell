//! How things look: the colours, for a light and a dark system, the sizes and the
//! shape of a button. Nothing here says anything that words do not say too.

use egui::text::LayoutJob;
use egui::{
    Align2, Button, Color32, FontFamily, FontId, Frame, Margin, Rect, Response, RichText, Stroke,
    TextStyle, Ui, pos2, vec2,
};
use reach_app::Control;

/// Between two things that belong to different matters.
pub(super) const GAP: f32 = 10.0;
/// Of a button that is not one of those at the bottom.
pub(super) const SMALL_BUTTON_HEIGHT: f32 = 26.0;
/// The row of the language switch.
pub(super) const HEAD_HEIGHT: f32 = 36.0;
/// Its buttons. What is left of the row keeps a click on them away from a button
/// below, which can end a session or allow one.
const SWITCH_HEIGHT: f32 = 24.0;
pub(super) const BUTTON_HEIGHT: f32 = 34.0;
/// Both buttons of the language switch and the space between them.
pub(super) const SWITCH_WIDTH: f32 = 2.0 * SWITCH + 4.0;
const SWITCH: f32 = 38.0;
/// Left and right of the words of a button.
const BUTTON_PADDING: f32 = 14.0;
/// The line around a button. It adds to its size.
const BUTTON_LINE: f32 = 1.0;
/// Left and right of the words of a tag.
const TAG_PADDING: i8 = 7;

/// The colours of one theme.
struct Palette {
    /// What is to be read: 7 to 1 on the ground of the window, at least.
    text: Color32,
    /// What can be left unread: 4.5 to 1.
    quiet: Color32,
    red: Color32,
    accent: Color32,
    line: Color32,
    chip: Color32,
    field: Color32,
    /// Beside standard error.
    error: Color32,
    notice: Color32,
    notice_line: Color32,
    notice_ink: Color32,
}

/// Behind white words, in both themes.
const BLUE: Color32 = Color32::from_rgb(31, 111, 235);
const DARK_RED: Color32 = Color32::from_rgb(198, 40, 40);

const LIGHT: Palette = Palette {
    text: Color32::from_rgb(66, 73, 84),
    quiet: Color32::from_rgb(82, 93, 107),
    red: Color32::from_rgb(165, 24, 24),
    accent: BLUE,
    line: Color32::from_rgb(150, 158, 171),
    chip: Color32::from_rgb(230, 234, 240),
    field: Color32::from_rgb(255, 255, 255),
    error: Color32::from_rgb(250, 218, 215),
    notice: Color32::from_rgb(255, 246, 221),
    notice_line: Color32::from_rgb(227, 197, 106),
    notice_ink: Color32::from_rgb(92, 69, 0),
};

const DARK: Palette = Palette {
    text: Color32::from_rgb(196, 202, 211),
    quiet: Color32::from_rgb(170, 179, 191),
    red: Color32::from_rgb(255, 138, 128),
    accent: Color32::from_rgb(110, 168, 255),
    line: Color32::from_rgb(110, 119, 132),
    chip: Color32::from_rgb(56, 64, 76),
    field: Color32::from_rgb(20, 24, 30),
    error: Color32::from_rgb(92, 38, 36),
    notice: Color32::from_rgb(58, 48, 22),
    notice_line: Color32::from_rgb(138, 116, 48),
    notice_ink: Color32::from_rgb(243, 220, 154),
};

/// The colours of what is secondary, in each theme.
#[cfg(test)]
pub(super) fn quiet_colors() -> [Color32; 2] {
    [LIGHT.quiet, DARK.quiet]
}

fn palette(ui: &Ui) -> &'static Palette {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

/// How a sentence is said.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Heading,
    Plain,
    Strong,
    Quiet,
    /// For administrator rights.
    Red,
}

impl Tone {
    pub(super) fn of(self, ui: &Ui, words: String) -> RichText {
        let text = RichText::new(words).text_style(self.style());
        match self {
            Self::Heading | Self::Strong => text.strong(),
            Self::Plain => text,
            Self::Quiet => text.color(palette(ui).quiet),
            Self::Red => text.color(palette(ui).red),
        }
    }

    fn style(self) -> TextStyle {
        match self {
            Self::Heading => TextStyle::Heading,
            _ => TextStyle::Body,
        }
    }

    /// How high these words are in this width.
    pub(super) fn height(self, ui: &Ui, words: &str, width: f32) -> f32 {
        let font = self.style().resolve(ui.style());
        let job = LayoutJob::simple(words.to_owned(), font, Color32::PLACEHOLDER, width);
        ui.painter().layout_job(job).size().y
    }
}

/// The letters of foreign text.
pub(super) fn code_font() -> FontId {
    FontId::monospace(13.0)
}

/// Sizes and spaces for everything drawn in `ui`.
pub(super) fn apply(ui: &mut Ui) {
    let style = ui.style_mut();
    for (text, size, family) in [
        (TextStyle::Heading, 20.0, FontFamily::Proportional),
        (TextStyle::Body, 14.5, FontFamily::Proportional),
        (TextStyle::Button, 14.5, FontFamily::Proportional),
        (TextStyle::Small, 12.0, FontFamily::Proportional),
    ] {
        style.text_styles.insert(text, FontId::new(size, family));
    }
    style.text_styles.insert(TextStyle::Monospace, code_font());
    let palette = if style.visuals.dark_mode {
        &DARK
    } else {
        &LIGHT
    };
    // Of every text that is given no other.
    style.visuals.widgets.noninteractive.fg_stroke.color = palette.text;
    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(GAP, 7.0);
    spacing.button_padding = vec2(BUTTON_PADDING, 6.0);
    // A bar that is always there where something is out of sight.
    spacing.scroll = egui::style::ScrollStyle::solid();
}

pub(super) fn fill_window(ui: &Ui) {
    let fill = ui.visuals().panel_fill;
    ui.painter().rect_filled(ui.max_rect(), 0.0, fill);
}

/// The part of the window that is drawn on.
pub(super) fn page(ui: &Ui) -> Rect {
    // Less above, where the language switch is.
    let mut page = ui.max_rect().shrink2(vec2(24.0, 14.0));
    page.min.y -= 6.0;
    page
}

/// A button of the program. One that has the focus has a ring around it.
pub(super) fn button(ui: &mut Ui, words: &str, control: Control, enabled: bool) -> Response {
    let fill = match control {
        Control::GetHelp
        | Control::GiveHelp
        | Control::CopyInvite
        | Control::Allow
        | Control::NewInvite
        | Control::Continue
        | Control::Connect => Some(BLUE),
        Control::Disconnect | Control::EndSession(_) => Some(DARK_RED),
        _ => None,
    };
    let height = if control == Control::CopyPath {
        // So little that the word has room also while the pointer is on it.
        ui.spacing_mut().button_padding.y = 2.0;
        SMALL_BUTTON_HEIGHT
    } else {
        BUTTON_HEIGHT
    };
    let mut text = RichText::new(words);
    if fill.is_some() {
        text = text.color(Color32::WHITE).strong();
    }
    let mut button = Button::new(text)
        .wrap_mode(egui::TextWrapMode::Extend)
        .stroke(Stroke::new(BUTTON_LINE, palette(ui).line))
        .min_size(vec2(button_width(ui, words), height));
    if let Some(fill) = fill {
        button = button.fill(fill);
    }
    let response = ui.add_enabled(enabled, button);
    ring(ui, &response);
    response
}

pub(super) fn button_width(ui: &Ui, words: &str) -> f32 {
    width_of(ui, words, TextStyle::Button) + 2.0 * (BUTTON_PADDING + BUTTON_LINE)
}

fn width_of(ui: &Ui, words: &str, style: TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(words.to_owned(), font, Color32::PLACEHOLDER);
    galley.size().x.ceil()
}

/// One of the two buttons of the language switch.
pub(super) fn switch(ui: &mut Ui, words: &str, in_use: bool, enabled: bool) -> Response {
    ui.spacing_mut().item_spacing.x = 4.0;
    ui.spacing_mut().button_padding = vec2(2.0, 1.0);
    let mut text = RichText::new(words);
    if in_use {
        text = text.strong().underline();
    }
    let button = Button::selectable(in_use, text).min_size(vec2(SWITCH, SWITCH_HEIGHT));
    let response = ui.add_enabled(enabled, button);
    ring(ui, &response);
    response
}

/// Shows where the keyboard is.
pub(super) fn ring(ui: &Ui, response: &Response) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            6.0,
            Stroke::new(2.0, palette(ui).accent),
            egui::StrokeKind::Outside,
        );
    }
}

/// A few words of the program beside something else, on a ground of their own.
pub(super) fn tag(ui: &mut Ui, words: &str) {
    Frame::new()
        .fill(palette(ui).chip)
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(TAG_PADDING, 1))
        .show(ui, |ui| {
            let text = RichText::new(words).small().color(palette(ui).quiet);
            ui.add(
                egui::Label::new(text)
                    .wrap_mode(egui::TextWrapMode::Extend)
                    .selectable(false),
            );
        });
}

pub(super) fn tag_width(ui: &Ui, words: &str) -> f32 {
    width_of(ui, words, TextStyle::Small) + 2.0 * f32::from(TAG_PADDING)
}

/// A box for what the person has to have read.
pub(super) fn notice(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let palette = palette(ui);
    Frame::new()
        .fill(palette.notice)
        .stroke(Stroke::new(1.0, palette.notice_line))
        .corner_radius(8.0)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.visuals_mut().override_text_color = Some(palette.notice_ink);
            add(ui);
        });
}

/// What [`field`] adds to the height of what is in it, and the width it leaves that.
pub(super) const AROUND_FIELD: f32 = 2.0 * (10.0 + 1.0);

pub(super) fn within_field(width: f32) -> f32 {
    width - 2.0 * (12.0 + 1.0)
}

/// How high [`text_field`] is.
pub(super) const TEXT_FIELD_HEIGHT: f32 = 40.0;

/// A field of one line. One for a secret is over a text that has only dots, and for the
/// toolkit one for a password: it copies nothing out of it and tells an input method not
/// to learn from it. `hint` stands in it as long as it is empty and is its name.
pub(super) fn text_field(
    ui: &mut Ui,
    id: egui::Id,
    text: &mut dyn egui::TextBuffer,
    hint: &'static str,
    enabled: bool,
    secret: bool,
) {
    let palette = palette(ui);
    // Of the hint, whatever colour that has itself.
    ui.visuals_mut().weak_text_color = Some(palette.quiet);
    let frame = Frame::new()
        .fill(if enabled { palette.field } else { palette.chip })
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(12, 0));
    let field = egui::TextEdit::singleline(text)
        .id(id)
        .password(secret)
        // A person would not expect it to press "Continue", nor to leave the field.
        .return_key(None)
        .hint_text(hint)
        .text_color(palette.text)
        .frame(frame)
        .align(Align2::LEFT_CENTER)
        .min_size(vec2(0.0, TEXT_FIELD_HEIGHT))
        .desired_width(f32::INFINITY);
    let response = ui.add_enabled(enabled, field);
    ui.ctx()
        .accesskit_node_builder(id, |node| node.set_label(hint));
    ring(ui, &response);
}

/// A box around something to hand on, or around a choice.
pub(super) fn field(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let palette = palette(ui);
    Frame::new()
        .fill(palette.field)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(6.0)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

/// One box for a digit of the code: its ground and its frame, which is thicker
/// where the next digit goes, if the boxes take one.
pub(super) fn code_box(ui: &Ui, rect: Rect, filled: bool, next: bool, enabled: bool) {
    let palette = palette(ui);
    let (width, color) = match (enabled, next) {
        (true, true) => (3.0, palette.accent),
        (true, false) if filled => (1.5, palette.accent),
        _ => (1.5, palette.line),
    };
    let ground = if enabled { palette.field } else { palette.chip };
    let stroke = Stroke::new(width, color);
    ui.painter()
        .rect(rect, 8.0, ground, stroke, egui::StrokeKind::Inside);
}

/// What stands in front of a row of foreign text: a ground as high as the row, and
/// on each line of it what the row is of and, behind that, how the line goes on
/// from the one above. Without a sign is only a line of output, and only its begin.
/// The text in `ui` gets a colour of its own.
pub(super) fn margin(
    ui: &mut Ui,
    ground: Rect,
    lines: &egui::Galley,
    margin: reach_app::Margin,
    of: reach_app::Margin,
) {
    use reach_app::Margin::{Error, Output, Program, Rest, Return, Text};
    let palette = palette(ui);
    let (sign, fill, ink) = match of {
        Text => (">", palette.chip, ui.visuals().strong_text_color()),
        Error => ("!", palette.error, palette.red),
        // The other three are of no row.
        Output | Rest | Return | Program => ("", palette.chip, palette.text),
    };
    let first = match margin {
        Rest => WRAPPED,
        Return => "^",
        Text | Output | Error | Program => "",
    };
    let painter = ui.painter();
    painter.rect_filled(ground, 0.0, fill);
    let edge = Stroke::new(1.0, palette.line);
    painter.vline(ground.right(), ground.y_range(), edge);
    let hows = std::iter::once(first).chain(std::iter::repeat(WRAPPED));
    for (line, how) in lines.rows.iter().zip(hows) {
        let y = ground.top() + line.pos.y;
        for (sign, x) in [(sign, 5.0), (how, 17.0)] {
            if !sign.is_empty() {
                let at = pos2(ground.left() + x, y);
                painter.text(at, Align2::LEFT_TOP, sign, code_font(), ink);
            }
        }
    }
    ui.visuals_mut().override_text_color = Some(ink);
}

/// Before a line that goes on from the one above, as in terminal mode: the model
/// cut there, or the window wrapped.
const WRAPPED: &str = "+";

/// The bar beside what scrolls, with its handle.
pub(super) fn scroll_bar(ui: &Ui, bar: Rect, handle: Rect) {
    let palette = palette(ui);
    ui.painter().rect_filled(bar, 3.0, palette.chip);
    ui.painter().rect_filled(handle, 3.0, palette.line);
}

/// Shows that the keys scroll here. Inside, for what is around is cut off.
pub(super) fn focus_line(ui: &Ui, around: Rect) {
    let stroke = Stroke::new(2.0, palette(ui).accent);
    let painter = ui.painter();
    painter.rect_stroke(around, 0.0, stroke, egui::StrokeKind::Inside);
}
