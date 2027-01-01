//! Setup: the field for the setup text, and what the window does so that nothing of
//! it stays behind.
//!
//! The text carries the access token of the relay. So the toolkit, which copies what
//! its field holds into its history for "undo", its layouts and what a screen reader
//! gets, is never given it: for each character it gets a dot. The text itself is in
//! one place, which is wiped when it is handed on and when the screen goes.

use std::any::TypeId;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use egui::text::{CCursor, CCursorRange, CharIndex};
use egui::text_edit::TextEditState;
use egui::{Context, Event, Id, TextBuffer, Ui, ViewportCommand};
use reach_app::{Control, SetupScreen, Text};
use reach_proto::limits::MAX_SETUP_TEXT_LEN;
use zeroize::Zeroizing;

use super::look::{self, BUTTON_HEIGHT, GAP, Tone};
use super::start::said;
use super::turn::wipe;
use super::{Pen, say, top};

/// What the field takes at the most: a setup text with as much around it as a chat
/// can put there, and more than one can have, so that the model says of a longer one
/// that it is too long.
const MOST_BYTES: usize = 4 * MAX_SETUP_TEXT_LEN;

/// What was typed or pasted and is not handed on yet.
struct Field {
    /// Made once and as large as it gets, so that it never moves and leaves a copy.
    text: Zeroizing<String>,
    /// A dot for each character of it, which is all that the toolkit gets.
    dots: String,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            text: Zeroizing::new(String::with_capacity(MOST_BYTES)),
            dots: String::new(),
        }
    }
}

impl Field {
    /// Where this character begins, or the end if there are not that many.
    fn byte(&self, at: CharIndex) -> usize {
        let mut places = self.text.char_indices().map(|(byte, _)| byte);
        places.nth(at.0).unwrap_or(self.text.len())
    }

    fn count(&mut self) {
        let dot = egui::epaint::text::PASSWORD_REPLACEMENT_CHAR;
        self.dots = std::iter::repeat_n(dot, self.text.chars().count()).collect();
    }

    /// Takes a pasted text in the place of what is there.
    fn paste(&mut self, text: &str) {
        self.clear();
        self.insert_text(text, CharIndex(0));
    }

    /// Gives what is there, and has nothing any more.
    fn hand_on(&mut self) -> Zeroizing<String> {
        std::mem::take(self).text
    }
}

impl TextBuffer for Field {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        &self.dots
    }

    fn insert_text(&mut self, text: &str, at: CharIndex) -> usize {
        let room = MOST_BYTES.saturating_sub(self.text.len());
        let fits = text.char_indices().map(|(byte, c)| byte + c.len_utf8());
        let fits = fits.take_while(|end| *end <= room).last().unwrap_or(0);
        let text = text.get(..fits).unwrap_or_default();
        let byte = self.byte(at);
        self.text.insert_str(byte, text);
        self.count();
        text.chars().count()
    }

    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        let (begin, end) = (self.byte(range.start), self.byte(range.end));
        self.text.drain(begin..end.max(begin));
        self.count();
    }

    /// "Undo" and "redo" of the toolkit, which has nothing but dots to put back.
    fn replace_with(&mut self, _: &str) {}

    fn type_id(&self) -> TypeId {
        TypeId::of::<Self>()
    }
}

/// The toolkit has it from frame to frame, in what it writes to no disk.
type Kept = Arc<Mutex<Field>>;

fn place() -> Id {
    Id::unique("reachshell setup text")
}

fn with_field<T>(ctx: &Context, does: impl FnOnce(&mut Field) -> T) -> T {
    let kept = ctx.data_mut(|data| data.get_temp_mut_or_default::<Kept>(place()).clone());
    let mut field = kept.lock().unwrap_or_else(PoisonError::into_inner);
    does(&mut field)
}

/// For every other screen: what was not handed on is gone.
pub(super) fn forget(ui: &Ui) {
    ui.data_mut(|data| data.remove::<Kept>(place()));
}

/// What "Continue" hands on.
pub(super) fn hand_on(ui: &Ui) -> Zeroizing<String> {
    with_field(ui.ctx(), Field::hand_on)
}

/// Has the system's clipboard read, once. It comes with the next frame as if it had
/// been pasted by the keys.
pub(super) fn ask_for_the_clipboard(ui: &Ui) {
    ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
}

/// Takes what was pasted in this frame, by the keys or the button, before the
/// toolkit's field can copy it. It counts wherever the focus is: there is nothing
/// else on this screen to paste into.
fn take_pasted(ui: &Ui, enabled: bool) {
    let id = Pen::id(Control::SetupField);
    let has_focus = ui.memory(|memory| memory.has_focus(id));
    let mut pasted = None;
    ui.input_mut(|input| {
        let is_paste = |event: &Event| matches!(event, Event::Paste(_));
        let Some(last) = input.events.iter().rposition(is_paste) else {
            return;
        };
        let mut at = 0;
        input.events.retain_mut(|event| {
            let is_before = at < last;
            at += 1;
            match event {
                Event::Paste(text) => {
                    pasted = Some(Zeroizing::new(std::mem::take(text)));
                    false
                }
                // What it replaces, and what was being composed, which ends here.
                Event::Ime(_) => !wipe(event),
                Event::Text(_) | Event::Key { .. } if has_focus && is_before => !wipe(event),
                _ => true,
            }
        });
    });
    if let Some(text) = pasted.filter(|_| enabled) {
        with_field(ui.ctx(), |field| field.paste(&text));
        // In place of all that the toolkit has of the field: then it composes nothing
        // there any more, and the system is told so too. Behind dots nobody would see
        // that the next letter goes into the middle. A fresh state has its cursor at
        // the end anyway; it is said here in case a later version puts it elsewhere,
        // and no test fails without it.
        let end = CCursorRange::one(CCursor::new(MOST_BYTES));
        let mut state = TextEditState::default();
        state.cursor.set_char_range(Some(end));
        state.store(ui.ctx(), id);
        ui.memory_mut(egui::Memory::interrupt_ime);
    }
}

pub(super) fn setup(ui: &mut Ui, screen: &SetupScreen, pen: &mut Pen<'_>) {
    let language = pen.language();
    let width = look::page(ui).width();
    let note = Text::SetupNote.in_language(language);
    let spacing = ui.spacing().item_spacing.y;
    let below = look::TEXT_FIELD_HEIGHT
        + spacing
        + BUTTON_HEIGHT
        + spacing
        + Tone::Quiet.height(ui, note, width);
    if let Some(enabled) = pen.offered(Control::SetupField) {
        take_pasted(ui, enabled);
    }
    pen.page_with_bar(
        ui,
        |ui, pen| {
            top(ui, pen, below + 2.0 * GAP, |ui| {
                say(ui, Text::SetupHeading, language, Tone::Heading);
                // Before what to do: it is why that is to be done again.
                said(ui, &screen.problems, language);
                say(ui, Text::SetupIntro, language, Tone::Plain);
            });
        },
        0.0,
        |ui, pen| {
            ui.add_space(GAP);
            field(ui, pen);
            pen.button(ui, Control::PasteFromClipboard);
            say(ui, Text::SetupNote, language, Tone::Quiet);
        },
        |_, _| {},
        |ui, pen| pen.buttons(ui, &[Control::Back], &[Control::Continue]),
    );
}

fn field(ui: &mut Ui, pen: &Pen<'_>) {
    let Some(enabled) = pen.offered(Control::SetupField) else {
        return;
    };
    let hint = Text::SetupFieldHint.in_language(pen.language());
    let id = Pen::id(Control::SetupField);
    let ctx = ui.ctx().clone();
    with_field(&ctx, |field| look::text_field(ui, id, field, hint, enabled));
}
