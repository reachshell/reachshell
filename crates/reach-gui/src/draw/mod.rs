//! What the window draws of a [`Frame`], and what it makes of clicks and keys.
//!
//! It decides nothing. Every control it draws is an [`Offer`] of the model,
//! enabled as said there, and every sentence is a [`Text`]. Text of foreign origin
//! is a [`Shown`] and is drawn by [`foreign`] alone, in a widget of its own.
//!
//! Two things are the window's own, because only it sees the keys. A raised
//! window can take the keyboard at once, so on a screen that has just come nothing
//! has the focus and no key of that frame counts. And what was typed does not stay
//! in the toolkit once it was handed on.

mod approval;
mod closing;
mod ended;
mod invite;
mod live;
mod look;
#[cfg(test)]
#[path = "../../tests/support/scripted.rs"]
pub(crate) mod scripted;
mod start;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use std::time::Duration;

use egui::{Id, Key, Label, Rect, Ui, UiBuilder};
use reach_app::{Action, Control, Filled, Frame, Language, Note, Offer, Screen, Shown, Text, fill};

use look::{BUTTON_HEIGHT, GAP, Tone};

/// Draws the screen, with one control for each offer and no other, and adds what
/// the person did to `out`, in the order it was done.
pub(crate) fn frame(ui: &mut Ui, frame: &Frame, out: &mut Vec<Action>) {
    let fresh = has_turned_to(ui, frame);
    let waits_for_keys =
        matches!(&frame.screen, Screen::Approval(approval) if !approval.takes_keys);
    let no_keys = fresh || waits_for_keys;
    if no_keys {
        // They were meant for the screen before, or for another program.
        drop_keys(ui, |_| true);
    }
    // A click of the frame of the raise was made before the request was in sight.
    if waits_for_keys && !fresh && ui.input(|input| input.pointer.any_pressed()) {
        out.push(Action::ClickInWindow);
    }
    look::apply(ui);
    let mut pen = Pen { frame, fresh, out };
    match &frame.screen {
        Screen::Setup(screen) => start::setup(ui, screen, &mut pen),
        Screen::Start(screen) => start::start(ui, screen, &mut pen),
        Screen::Starting => start::starting(ui, &mut pen),
        Screen::Invite(screen) => invite::invite(ui, screen, &mut pen),
        Screen::Approval(screen) => approval::approval(ui, screen, &mut pen),
        Screen::Live(screen) => live::live(ui, screen, &mut pen),
        Screen::Closing => closing::closing(ui, &mut pen),
        Screen::Ended(screen) => ended::ended(ui, screen, &mut pen),
        Screen::AlreadyOpen => closing::already_open(ui, &mut pen),
    }
    if no_keys {
        // Neither what had it before, nor what a tab key of the frame before or of
        // this one just gave it to.
        ui.memory_mut(egui::Memory::stop_text_input);
    }
    if matches!(frame.screen, Screen::Approval(_)) {
        // The toolkit keeps the input of a frame until the next one, and that can
        // be long after the code was used.
        drop_keys(ui, may_be_of_the_code);
    }
}

/// Draws text of foreign origin, and is the only function that does: in a widget
/// of its own, laid out by itself, as it is. Nothing in it is a link or a format,
/// and the letters are those of no sentence of the program.
pub(crate) fn foreign(ui: &mut Ui, text: &Shown) {
    let text = egui::RichText::new(text.as_str()).monospace();
    ui.add(Label::new(text).wrap().selectable(true));
}

/// Draws a sentence of the program.
pub(crate) fn sentence(ui: &mut Ui, filled: &Filled, language: Language) {
    toned(ui, filled, language, Tone::Plain);
}

/// The same in another tone. What the tone says is in the words too.
fn toned(ui: &mut Ui, filled: &Filled, language: Language, tone: Tone) {
    let text = tone.of(ui, fill(filled, language));
    // Not selectable, so that nobody copies it together with foreign text.
    ui.add(Label::new(text).wrap().selectable(false));
}

/// A sentence with nothing to fill in.
fn say(ui: &mut Ui, text: Text, language: Language, tone: Tone) {
    toned(ui, &(text, Vec::new()), language, tone);
}

/// A sentence of the program and what belongs to it, each on a row of its own.
fn note(ui: &mut Ui, note: &Note, language: Language) {
    said_with_rows(ui, note.sentence, &note.rows, language);
}

fn said_with_rows(ui: &mut Ui, sentence: Text, rows: &[Shown], language: Language) {
    say(ui, sentence, language, Tone::Plain);
    for row in rows {
        foreign(ui, row);
    }
}

/// A name on the left and what it is on the right.
fn named(ui: &mut Ui, name: Text, language: Language, value: impl FnOnce(&mut Ui)) {
    const NAMES: f32 = 170.0;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(NAMES);
            say(ui, name, language, Tone::Quiet);
        });
        ui.vertical(value);
    });
}

/// What the helper calls itself, and beside it that nobody checked that. The
/// label wraps in what the tag leaves of the width.
fn label_not_verified(ui: &mut Ui, label: &Shown, language: Language) {
    ui.horizontal_top(|ui| {
        let words = Text::NotVerified.in_language(language);
        let room = ui.available_width() - look::tag_width(ui, words) - GAP;
        ui.vertical(|ui| {
            ui.set_max_width(room);
            foreign(ui, label);
        });
        look::tag(ui, words);
    });
}

/// What the drawing of one frame has at hand.
struct Pen<'a> {
    frame: &'a Frame,
    /// Whether the screen before was another one.
    fresh: bool,
    out: &'a mut Vec<Action>,
}

impl Pen<'_> {
    fn language(&self) -> Language {
        self.frame.language
    }

    /// Whether the control can be used; none if it is not offered.
    fn offered(&self, control: Control) -> Option<bool> {
        let offers = &self.frame.offers;
        let offer = offers.iter().find(|offer| offer.control == control);
        offer.map(|Offer { enabled, .. }| *enabled)
    }

    /// The place of a control in the toolkit. It is the same from frame to frame
    /// whatever else is drawn, and another one on every screen: a click that began
    /// on one screen, or the focus, must not carry over to a control of the next.
    fn id(&self, control: Control) -> Id {
        Id::unique(("reachshell", name(&self.frame.screen), control))
    }

    /// The button of an offered control; nothing for any other.
    fn button(&mut self, ui: &mut Ui, control: Control) {
        let Some(enabled) = self.offered(control) else {
            return;
        };
        let Some((text, action)) = self.words_of(control) else {
            return;
        };
        let words = text.in_language(self.language());
        let at = UiBuilder::new().scope_id(self.id(control));
        let clicked =
            ui.scope_builder(at, |ui| look::button(ui, words, control, enabled).clicked());
        if clicked.inner {
            self.out.push(action);
        }
    }

    /// What a button says and does. None for the two controls that are no button.
    fn words_of(&self, control: Control) -> Option<(Text, Action)> {
        let screen = &self.frame.screen;
        Some(match control {
            Control::GetHelp => (Text::GetHelp, Action::GetHelp),
            Control::NewInvite => (Text::NewInvite, Action::NewInvite),
            Control::Cancel => (Text::Cancel, Action::Cancel),
            Control::CopyInvite => {
                let copied = matches!(screen, Screen::Invite(invite) if invite.copied);
                let text = if copied {
                    Text::Copied
                } else {
                    Text::CopyInvite
                };
                (text, Action::CopyInvite)
            }
            Control::Allow => (Text::AllowConnection, Action::Allow),
            Control::Deny => (Text::Deny, Action::Deny),
            Control::Disconnect => {
                let told = matches!(screen, Screen::Live(live) if live.disconnecting);
                let text = if told {
                    Text::Disconnecting
                } else {
                    Text::Disconnect
                };
                (text, Action::Disconnect)
            }
            Control::NewActivity => (Text::NewActivity, Action::FollowEnd),
            Control::Close => (Text::Close, Action::Close),
            Control::ShowLogFolder => (Text::ShowLogFolder, Action::ShowLogFolder),
            Control::CodeBoxes | Control::LanguageSwitch => return None,
        })
    }

    /// How wide the button is; 0 if it is not offered.
    fn width_of(&self, ui: &Ui, control: Control) -> f32 {
        let words = self.offered(control).and(self.words_of(control));
        words.map_or(0.0, |(text, _)| {
            look::button_width(ui, text.in_language(self.language()))
        })
    }

    /// Buttons in one row, the second group at its right end. They are made from
    /// left to right, which is the order the tab key takes.
    fn buttons(&mut self, ui: &mut Ui, left: &[Control], right: &[Control]) {
        ui.horizontal(|ui| {
            for control in left {
                self.button(ui, *control);
            }
            let widths = right.iter().map(|control| self.width_of(ui, *control));
            let taken: f32 = widths.filter(|width| *width > 0.0).map(|w| w + GAP).sum();
            // Not less than nothing: then they follow the others.
            ui.add_space((ui.available_width() - taken).max(0.0));
            for control in right {
                self.button(ui, *control);
            }
        });
    }

    /// EN and DE. The one in use is underlined and says so to a screen reader.
    fn language_switch(&mut self, ui: &mut Ui) {
        let Some(enabled) = self.offered(Control::LanguageSwitch) else {
            return;
        };
        let id = self.id(Control::LanguageSwitch);
        ui.scope_builder(UiBuilder::new().scope_id(id), |ui| {
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - look::SWITCH_WIDTH).max(0.0));
                for (text, language) in [
                    (Text::LanguageEn, Language::En),
                    (Text::LanguageDe, Language::De),
                ] {
                    let in_use = language == self.language();
                    let words = text.in_language(self.language());
                    if look::switch(ui, words, in_use, enabled).clicked() {
                        self.out.push(Action::SetLanguage(language));
                    }
                }
            });
        });
    }

    /// Every screen: the language switch, then what can be longer than the window
    /// and scrolls, and at the bottom what always stays in sight. The foot is
    /// `foot_height` high and stands on the lower edge whatever is above it.
    fn page(
        &mut self,
        ui: &mut Ui,
        foot_height: f32,
        body: impl FnOnce(&mut Ui, &mut Self),
        foot: impl FnOnce(&mut Ui, &mut Self),
    ) {
        self.page_with_bar(ui, |_, _| {}, foot_height, body, foot);
    }

    /// The same with a bar below the language switch that does not scroll.
    fn page_with_bar(
        &mut self,
        ui: &mut Ui,
        bar: impl FnOnce(&mut Ui, &mut Self),
        foot_height: f32,
        body: impl FnOnce(&mut Ui, &mut Self),
        foot: impl FnOnce(&mut Ui, &mut Self),
    ) {
        look::fill_window(ui);
        let page = look::page(ui);
        let (head, below) = page.split_top_bottom_at_y(page.top() + look::HEAD_HEIGHT);
        let (body_at, foot_at) = below.split_top_bottom_at_y(below.bottom() - foot_height);
        let screen = name(&self.frame.screen);
        let within = |part: &'static str, rect: Rect| {
            UiBuilder::new().id_salt((screen, part)).max_rect(rect)
        };
        ui.scope_builder(within("head", head), |ui| self.language_switch(ui));
        let bar = ui.scope_builder(within("bar", body_at), |ui| bar(ui, self));
        let top = bar.response.rect.bottom().min(body_at.bottom());
        let bottom = (body_at.bottom() - GAP).max(top);
        let body_at = body_at.with_min_y(top).with_max_y(bottom);
        ui.scope_builder(within("body", body_at), |ui| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt("scroll")
                .auto_shrink(false);
            if self.fresh {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| body(ui, self));
        });
        ui.scope_builder(within("foot", foot_at), |ui| foot(ui, self));
    }

    /// The same with only buttons at the bottom.
    fn page_with_buttons(
        &mut self,
        ui: &mut Ui,
        left: &[Control],
        right: &[Control],
        body: impl FnOnce(&mut Ui, &mut Self),
    ) {
        self.page(ui, BUTTON_HEIGHT, body, |ui, pen| {
            pen.buttons(ui, left, right)
        });
    }
}

/// A name for each screen, for what the toolkit remembers.
fn name(screen: &Screen) -> &'static str {
    match screen {
        Screen::Setup(_) => "setup",
        Screen::Start(_) => "start",
        Screen::Starting => "starting",
        Screen::Invite(_) => "invite",
        Screen::Approval(_) => "approval",
        Screen::Live(_) => "live",
        Screen::Closing => "closing",
        Screen::Ended(_) => "ended",
        Screen::AlreadyOpen => "already open",
    }
}

/// What was drawn last: which screen, and of a request how long there was to
/// answer.
#[derive(Clone, Copy)]
struct Last(&'static str, Option<Duration>);

/// Whether this screen was not there in the frame before. A request that has more
/// time than the last one had is another request.
fn has_turned_to(ui: &Ui, frame: &Frame) -> bool {
    let left = match &frame.screen {
        Screen::Approval(approval) => Some(approval.left),
        _ => None,
    };
    let now = Last(name(&frame.screen), left);
    let last = ui.data_mut(|data| {
        let place = data
            .get_temp_mut_or_insert_with(Id::unique("reachshell last drawn"), || Last("", None));
        std::mem::replace(place, now)
    });
    last.0 != now.0 || last.1 < now.1
}

/// Takes what was typed or pasted out of the input of this frame, in both places
/// the toolkit has it, if `which` says so.
fn drop_keys(ui: &Ui, which: fn(&egui::Event) -> bool) {
    use egui::Event::{Ime, Key, MiddleClickPaste, Paste, Text};
    let stays = |event: &egui::Event| {
        let typed = matches!(
            event,
            Key { .. } | Text(_) | Paste(_) | MiddleClickPaste { .. } | Ime(_)
        );
        !typed || !which(event)
    };
    ui.input_mut(|input| {
        input.events.retain(stays);
        input.raw.events.retain(stays);
    });
}

/// Everything typed but the keys that are no digit, such as those that change the
/// size of what is drawn.
fn may_be_of_the_code(event: &egui::Event) -> bool {
    const DIGITS: [Key; 10] = [
        Key::Num0,
        Key::Num1,
        Key::Num2,
        Key::Num3,
        Key::Num4,
        Key::Num5,
        Key::Num6,
        Key::Num7,
        Key::Num8,
        Key::Num9,
    ];
    match event {
        egui::Event::Key { key, modifiers, .. } => DIGITS.contains(key) && !modifiers.command,
        _ => true,
    }
}
