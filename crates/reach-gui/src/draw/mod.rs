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

mod above;
mod approval;
mod closing;
mod command_line;
mod ended;
mod folder;
mod helper_relay;
mod invite;
mod live;
mod look;
pub(crate) mod rows;
#[cfg(test)]
#[path = "../../tests/support/scripted.rs"]
pub(crate) mod scripted;
mod settings;
mod setup;
mod start;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod turn;

use std::sync::Arc;

use egui::{Id, Label, PointerButton, Rangef, Rect, Ui, UiBuilder};
use reach_app::{
    Action, CommandLine, Control, Filled, Frame, Language, Note, Offer, RelayEntry, Screen,
    SettingsScreen, Shown, Text, fill,
};

use reach_proto::ids::AccessToken;

use look::{GAP, Tone};
use reach_proto::ids::FINGERPRINT_LINE_LEN;
use turn::{By, Turn, drop_keys};

/// Draws the screen, with one control for each offer and no other, and adds what
/// the person did to `out`, in the order it was done.
pub(crate) fn frame(ui: &mut Ui, frame: &Frame, out: &mut Vec<Action>) {
    let turn = Turn::of(ui, frame);
    let fresh = turn.fresh;
    let waits_for_keys =
        matches!(&frame.screen, Screen::Approval(approval) if !approval.takes_keys);
    let no_keys = fresh || waits_for_keys;
    if no_keys {
        // They were meant for the screen before, or for another program.
        drop_keys(ui);
    }
    // A click of the frame of the raise was made before the request was in sight.
    if waits_for_keys && !fresh && ui.input(|input| input.pointer.any_pressed()) {
        out.push(Action::ClickInWindow);
    }
    look::apply(ui);
    let is_setup = matches!(frame.screen, Screen::Setup(_));
    if !is_setup {
        setup::forget(ui, Control::SetupField);
    }
    let is_helper_relay = matches!(frame.screen, Screen::HelperRelay(_));
    if !is_helper_relay {
        setup::forget(ui, Control::TokenField);
    }
    let is_prepare = matches!(frame.screen, Screen::Prepare(_));
    if !is_prepare {
        setup::forget(ui, Control::InviteField);
    }
    let mut pen = Pen { frame, turn, out };
    match &frame.screen {
        Screen::Setup(screen) => setup::setup(ui, screen, &mut pen),
        Screen::Settings(screen) => settings::settings(ui, screen, &mut pen),
        Screen::Start(screen) => start::start(ui, screen, &mut pen),
        Screen::HelperRelay(screen) => helper_relay::helper_relay(ui, screen, &mut pen),
        Screen::Prepare(screen) => helper_relay::prepare(ui, screen, &mut pen),
        Screen::Connecting(_) => helper_relay::connecting(ui, &mut pen),
        Screen::Code(_) => helper_relay::code(ui, &mut pen),
        Screen::Work(screen) => helper_relay::work(ui, screen, &mut pen),
        Screen::HelperEnded(screen) => helper_relay::ended(ui, screen, &mut pen),
        Screen::SessionEnding(screen) => helper_relay::session_ending(ui, screen, &mut pen),
        Screen::LeaveRunning(screen) => helper_relay::leave_running(ui, screen, &mut pen),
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
    let is_approval = matches!(frame.screen, Screen::Approval(_));
    if is_setup || is_helper_relay || is_prepare || is_approval {
        // The toolkit keeps the input of a frame until the next one, and that can
        // be long after the code, the setup text, the token or the invite was used.
        drop_keys(ui);
    }
}

/// Draws text of foreign origin, and is the only function that does: in a widget
/// of its own, laid out by itself, as it is. Nothing in it is a link or a format,
/// and the letters are those of no sentence of the program.
pub(crate) fn foreign(ui: &mut Ui, text: &Shown) {
    ui.add(Label::new(letters(text.as_str())).wrap().selectable(true));
}

fn letters(text: &str) -> egui::RichText {
    egui::RichText::new(text).monospace()
}

/// The ground beside foreign text that has a margin, and the space behind it.
const MARGIN: f32 = 30.0;
const BEHIND_MARGIN: f32 = 8.0;

/// The name of a relay. If it needs more than one line, each that goes on has the sign
/// of the live view before it, so that no line passes for the whole name.
fn relay_name(ui: &mut Ui, name: &Shown) {
    let width = ui.available_width();
    if foreign_lines(ui, name, width).rows.len() <= 1 {
        foreign(ui, name);
        return;
    }
    beside_margin(ui, width, name.as_str(), |ui| foreign(ui, name));
}

/// The fingerprint of a device key, which the host core writes, in two lines of whole
/// groups at any size of the window. The second has the sign of a line that goes on.
fn fingerprint(ui: &mut Ui, device: &str) {
    let first = device.get(..FINGERPRINT_LINE_LEN).unwrap_or(device);
    // A little more, so that rounding does not cut off a group.
    let line = lines_of(ui, first, f32::INFINITY).size().x + 1.0;
    beside_margin(ui, line + MARGIN + BEHIND_MARGIN, device, |ui| {
        ui.add(Label::new(letters(device)).wrap().selectable(true));
    });
}

/// What `add` draws of this text, in the letters of foreign text and as wide as this
/// with a margin of the program's, which has a sign on each line that goes on from the
/// one above.
fn beside_margin(ui: &mut Ui, width: f32, text: &str, add: impl FnOnce(&mut Ui)) {
    let lines = lines_of(ui, text, width - MARGIN - BEHIND_MARGIN);
    let (_, rect) = ui.allocate_space(egui::vec2(width, lines.size().y));
    let left = rect.left() + MARGIN;
    let beside = UiBuilder::new().max_rect(rect.with_min_x(left + BEHIND_MARGIN));
    let mut beside = ui.new_child(beside);
    let output = reach_app::Margin::Output;
    look::margin(&mut beside, rect.with_max_x(left), &lines, output, output);
    add(&mut beside);
}

/// How high [`relay_name`] is in this width.
fn relay_name_height(ui: &Ui, name: &Shown, width: f32) -> f32 {
    let lines = foreign_lines(ui, name, width);
    if lines.rows.len() <= 1 {
        return lines.size().y;
    }
    let width = width - MARGIN - BEHIND_MARGIN;
    foreign_lines(ui, name, width).size().y
}

/// The lines in which [`foreign`] draws this text in this width.
fn foreign_lines(ui: &Ui, text: &Shown, width: f32) -> Arc<egui::Galley> {
    lines_of(ui, text.as_str(), width)
}

fn lines_of(ui: &Ui, text: &str, width: f32) -> Arc<egui::Galley> {
    let wrap = Some(egui::TextWrapMode::Wrap);
    let text = egui::WidgetText::from(letters(text));
    text.into_galley(ui, wrap, width, egui::TextStyle::Body)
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

/// The width of the names in [`named`].
const NAMES: f32 = 170.0;

/// A name on the left and what it is on the right.
fn named(ui: &mut Ui, name: Text, language: Language, value: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(NAMES);
            say(ui, name, language, Tone::Quiet);
        });
        ui.vertical(value);
    });
}

/// What stands above the controls of a page and can be longer than the window: as high
/// as it is, and scrolls where it would leave them less than `below`.
fn top(ui: &mut Ui, pen: &Pen<'_>, below: f32, add: impl FnOnce(&mut Ui)) {
    let mut area = egui::ScrollArea::vertical()
        .id_salt("scroll")
        .max_height((ui.available_height() - below).max(0.0))
        .min_scrolled_height(0.0)
        .auto_shrink([false, true]);
    if pen.turn.fresh {
        area = area.vertical_scroll_offset(0.0);
    }
    area.show(ui, add);
}

/// What the helper calls itself, and beside it that nobody checked that. The
/// label wraps in what the tag leaves of the width.
fn label_not_verified(ui: &mut Ui, label: &Shown, language: Language) {
    ui.horizontal_top(|ui| {
        let words = Text::NotVerified.in_language(language);
        let room = ui.available_width() - look::tag_width(ui, words) - GAP;
        ui.vertical(|ui| {
            ui.set_max_width(room.max(0.0));
            foreign(ui, label);
        });
        look::tag(ui, words);
    });
}

/// What the drawing of one frame has at hand.
struct Pen<'a> {
    frame: &'a Frame,
    turn: Turn,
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

    /// Who a control is for the toolkit, whatever else is drawn: a click that began
    /// on one control never ends on another that has taken its place, and one on
    /// "Cancel" counts also if the screen changes under it.
    fn id(control: Control) -> Id {
        Id::unique(("reachshell", control))
    }

    /// The button of an offered control; nothing for any other.
    fn button(&mut self, ui: &mut Ui, control: Control) {
        self.button_drawn(ui, control);
    }

    /// The same, and what the toolkit has to say of it.
    fn button_drawn(&mut self, ui: &mut Ui, control: Control) -> Option<egui::Response> {
        let enabled = self.offered(control)?;
        let text = self.words_of(control)?;
        let words = text.in_language(self.language());
        let at = UiBuilder::new().scope_id(Self::id(control));
        let button = ui.scope_builder(at, |ui| look::button(ui, words, control, enabled));
        let button = button.inner;
        let by = if button.clicked_by(PointerButton::Primary) {
            By::Pointer
        } else {
            By::Key
        };
        if button.clicked() && self.turn.counts(ui, control, by) {
            let action = does(ui, &self.frame.screen, self.out, control);
            self.out.extend(action);
            self.turn.has_done(ui, control, by);
        }
        Some(button)
    }

    /// What a button says. None for the controls that are no button.
    fn words_of(&self, control: Control) -> Option<Text> {
        let screen = &self.frame.screen;
        Some(match control {
            Control::GetHelp => Text::GetHelp,
            Control::NewInvite => Text::NewInvite,
            Control::Cancel => Text::Cancel,
            Control::CopyInvite => match screen {
                Screen::Invite(invite) if invite.copied => Text::Copied,
                _ => Text::CopyInvite,
            },
            Control::Allow => Text::AllowConnection,
            Control::Deny => Text::Deny,
            Control::Disconnect => match screen {
                Screen::Live(live) if live.disconnecting => Text::Disconnecting,
                // There is no connection yet that a person knows of.
                Screen::Code(_) => Text::Cancel,
                _ => Text::Disconnect,
            },
            Control::CopyPath => {
                let copied = match screen {
                    Screen::Live(live) => live.folder_copied,
                    Screen::Ended(ended) => ended.folder_copied,
                    Screen::Settings(settings) => settings.folder_copied,
                    _ => false,
                };
                if copied { Text::Copied } else { Text::CopyPath }
            }
            Control::NewActivity => Text::NewActivity,
            Control::Close => Text::Close,
            Control::ShowLogFolder => Text::ShowLogFolder,
            Control::PasteFromClipboard => Text::PasteFromClipboard,
            Control::Continue => Text::Continue,
            Control::RestartElevated => Text::RestartAsAdministrator,
            Control::Settings => Text::Settings,
            Control::Back => Text::Back,
            Control::ReplaceSetup => Text::ReplaceSetup,
            Control::ForgetSetup => Text::Forget,
            Control::SetUpCommandLine => Text::SetUpCommandLine,
            Control::ConfirmSetUp => Text::SetUp,
            Control::RemoveCommandLine => Text::RemoveCommandLine,
            Control::ConfirmRemove => Text::Remove,
            Control::CopyLine => match screen {
                Screen::Settings(SettingsScreen {
                    command_line: CommandLine::Done { copied: true, .. },
                    ..
                }) => Text::Copied,
                _ => Text::CopyLine,
            },
            Control::GiveHelp => Text::GiveHelp,
            Control::ShowSession(_) => Text::ShowSession,
            Control::EndSession(_) => Text::Disconnect,
            Control::BackToStart => Text::BackToStart,
            Control::PasteToken => Text::PasteFromClipboard,
            Control::UseSetupText => Text::HaveSetupText,
            Control::TryAgain => Text::TryAgain,
            Control::StoreAnyway => Text::StoreAnyway,
            Control::ChangeRelay => Text::ChangeRelay,
            Control::CopySetupText => Text::CopySetupText,
            Control::Connect => Text::Connect,
            Control::HideCode => Text::HideCode,
            Control::ShowCode => Text::ShowCode,
            Control::CopyAgentSentence => Text::CopySentence,
            Control::NewSession => Text::NewSession,
            Control::EndAndClose => Text::EndAndClose,
            Control::LetGoOnAndClose => Text::LetGoOnAndClose,
            Control::CodeBoxes
            | Control::LanguageSwitch
            | Control::SetupField
            | Control::RelayAddress
            | Control::TokenField
            | Control::PersonField
            | Control::InviteField
            | Control::OwnNameField => return None,
        })
    }

    /// How wide the button is; 0 if it is not offered.
    fn width_of(&self, ui: &Ui, control: Control) -> f32 {
        let words = self.offered(control).and(self.words_of(control));
        words.map_or(0.0, |text| {
            look::button_width(ui, text.in_language(self.language()))
        })
    }

    /// Buttons in one row, the second group at its right end. They are made from
    /// left to right, which is the order the tab key takes.
    fn buttons(&mut self, ui: &mut Ui, left: &[Control], right: &[Control]) {
        ui.horizontal(|ui| {
            let gap = ui.spacing().item_spacing.x;
            for control in left {
                self.button(ui, *control);
            }
            let widths = right.iter().map(|control| self.width_of(ui, *control));
            let taken: f32 = widths.filter(|width| *width > 0.0).map(|w| w + gap).sum();
            // There is none behind the last one.
            let taken = (taken - gap).max(0.0);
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
        let id = Self::id(Control::LanguageSwitch);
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
    /// and scrolls, and at the bottom what always stays in sight: the buttons, which
    /// stand on the lower edge whatever is above them, and above them what belongs
    /// to them, `foot_height` high with the space between the two.
    fn page(
        &mut self,
        ui: &mut Ui,
        foot_height: f32,
        body: impl FnOnce(&mut Ui, &mut Self),
        foot: impl FnOnce(&mut Ui, &mut Self),
        buttons: impl FnOnce(&mut Ui, &mut Self),
    ) {
        let scrolls = |ui: &mut Ui, pen: &mut Self| {
            let mut area = egui::ScrollArea::vertical()
                .id_salt("scroll")
                .auto_shrink(false);
            if pen.turn.fresh {
                area = area.vertical_scroll_offset(0.0);
            }
            area.show(ui, |ui| body(ui, pen));
        };
        self.page_with_bar(ui, |_, _| {}, foot_height, scrolls, foot, buttons);
    }

    /// The same with a bar below the language switch that does not scroll, and a
    /// body that sees to that itself.
    ///
    /// The window can be lower than all of this. Then the bar goes before the foot
    /// and the buttons, and those before the body: each is cut off where the one
    /// before it is.
    fn page_with_bar(
        &mut self,
        ui: &mut Ui,
        bar: impl FnOnce(&mut Ui, &mut Self),
        foot_height: f32,
        body: impl FnOnce(&mut Ui, &mut Self),
        foot: impl FnOnce(&mut Ui, &mut Self),
        buttons: impl FnOnce(&mut Ui, &mut Self),
    ) {
        look::fill_window(ui);
        let page = look::page(ui);
        let head_ends = page.top() + look::HEAD_HEIGHT;
        let buttons_at = page.bottom() - look::BUTTON_HEIGHT;
        let foot_at = buttons_at - foot_height;
        let bar_ends = foot_at.max(head_ends + look::BUTTON_HEIGHT);

        let screen = name(&self.frame.screen);
        let within = |begin: f32, end: f32| Rect::from_x_y_ranges(page.x_range(), begin..=end);
        let all = Rangef::EVERYTHING;
        let up_to = |end| Rangef::new(all.min, end);

        let place = within(page.top(), head_ends);
        part(ui, (screen, "head"), place, all, |ui| {
            self.language_switch(ui);
        });
        let place = within(head_ends, bar_ends);
        let seen = up_to(bar_ends);
        let bar = part(ui, (screen, "bar"), place, seen, |ui| bar(ui, self));
        let bar_ends = bar.min(bar_ends);

        let place = within(bar_ends, foot_at - GAP);
        let seen = up_to(foot_at);
        part(ui, (screen, "body"), place, seen, |ui| body(ui, self));
        let place = within(foot_at, buttons_at);
        let seen = Rangef::new(bar_ends, all.max);
        part(ui, (screen, "foot"), place, seen, |ui| foot(ui, self));
        let place = within(buttons_at, page.bottom());
        part(ui, (screen, "buttons"), place, seen, |ui| buttons(ui, self));
    }

    /// The same with only buttons at the bottom.
    fn page_with_buttons(
        &mut self,
        ui: &mut Ui,
        left: &[Control],
        right: &[Control],
        body: impl FnOnce(&mut Ui, &mut Self),
    ) {
        self.page(
            ui,
            0.0,
            body,
            |_, _| {},
            |ui, pen| pen.buttons(ui, left, right),
        );
    }
}

/// Puts the token of a setup text into the field for it, which shows a dot for each
/// character of it. That field is on the screen that comes next.
pub(crate) fn fill_token(ctx: &egui::Context, token: &AccessToken) {
    setup::fill(ctx, Control::TokenField, token.expose());
}

/// What a press of this button does. None for the controls that are no button, and for
/// those of which the model hears only what comes of them. `done` is what the person did
/// in this frame before.
fn does(ui: &Ui, screen: &Screen, done: &[Action], control: Control) -> Option<Action> {
    Some(match control {
        Control::GetHelp => Action::GetHelp,
        Control::NewInvite => Action::NewInvite,
        Control::Cancel => Action::Cancel,
        Control::CopyInvite => Action::CopyInvite,
        Control::Allow => Action::Allow,
        Control::Deny => Action::Deny,
        Control::Disconnect => Action::Disconnect,
        Control::CopyPath => Action::CopyPath,
        Control::NewActivity => Action::FollowEnd,
        Control::Close => Action::Close,
        Control::ShowLogFolder => Action::ShowLogFolder,
        Control::Continue => {
            if let Screen::HelperRelay(relay) = screen {
                helper_relay::hand_on(ui, relay, done)
            } else {
                Action::PasteSetup(setup::hand_on(ui, Control::SetupField))
            }
        }
        Control::RestartElevated => Action::RestartElevated,
        Control::Settings => Action::OpenSettings,
        Control::Back => Action::LeaveSettings,
        Control::ReplaceSetup => Action::ReplaceSetup,
        Control::ForgetSetup => Action::ForgetSetup,
        Control::SetUpCommandLine => Action::SetUpCommandLine,
        Control::ConfirmSetUp => Action::ConfirmSetUp,
        Control::RemoveCommandLine => Action::RemoveCommandLine,
        Control::ConfirmRemove => Action::ConfirmRemove,
        Control::CopyLine => Action::CopyLine,
        Control::GiveHelp => Action::GiveHelp,
        Control::ShowSession(name) => Action::ShowSession(name),
        Control::EndSession(name) => Action::EndSession(name),
        Control::BackToStart => Action::BackToStart,
        Control::PasteFromClipboard => {
            if matches!(screen, Screen::Prepare(_)) {
                helper_relay::paste_into(ui, Control::InviteField);
            } else {
                setup::ask_for_the_clipboard(ui);
            }
            return None;
        }
        Control::PasteToken => {
            helper_relay::paste_into(ui, Control::TokenField);
            return None;
        }
        Control::UseSetupText => Action::UseSetupText,
        Control::TryAgain => Action::TryAgain,
        Control::StoreAnyway => Action::StoreAnyway,
        Control::ChangeRelay => Action::ChangeRelay,
        Control::CopySetupText => Action::CopySetupText,
        Control::Connect => Action::Connect {
            invite: setup::hand_on(ui, Control::InviteField),
        },
        Control::HideCode => Action::HideCode(true),
        Control::ShowCode => Action::HideCode(false),
        Control::CopyAgentSentence => Action::CopyAgentSentence,
        Control::NewSession => Action::NewSession,
        Control::EndAndClose => Action::EndAndClose,
        Control::LetGoOnAndClose => Action::LetGoOnAndClose,
        Control::CodeBoxes
        | Control::LanguageSwitch
        | Control::SetupField
        | Control::RelayAddress
        | Control::TokenField
        | Control::PersonField
        | Control::InviteField
        | Control::OwnNameField => return None,
    })
}

/// Draws a part of the page at this place, and of it only what is within `seen`:
/// the rest is neither painted nor can it be clicked. Gives where it ends.
fn part(
    ui: &mut Ui,
    id: (&'static str, &'static str),
    at: Rect,
    seen: Rangef,
    add: impl FnOnce(&mut Ui),
) -> f32 {
    let part = ui.scope_builder(UiBuilder::new().id_salt(id).max_rect(at), |ui| {
        let clip = ui.clip_rect();
        let seen = Rect::from_x_y_ranges(clip.x_range(), seen);
        ui.set_clip_rect(clip.intersect(seen));
        add(ui);
    });
    part.response.rect.bottom()
}

/// The name of the screen on which "Disconnect" is called "Cancel".
const CODE_TO_TELL: &str = "the code to tell";

/// A name for each screen, for what the toolkit remembers. What the settings show in the
/// place of everything else is a screen to whoever looks at it.
fn name(screen: &Screen) -> &'static str {
    match screen {
        Screen::Setup(_) => "setup",
        Screen::Settings(settings) => match settings.command_line {
            CommandLine::Elevated | CommandLine::Offered { .. } => "settings",
            // With a sentence more, for which other controls move. A look can bring it.
            CommandLine::NotShipped => "settings without a command line",
            CommandLine::Asking {
                replaces: false, ..
            } => "set up the command line",
            // Another question, which can come in the place of the first.
            CommandLine::Asking { replaces: true, .. } => "replace the command line",
            CommandLine::AskingToRemoveOther { .. } => "remove another command line",
            CommandLine::Done { .. } => "the command line is set up",
            CommandLine::Removed => "the command line is removed",
            CommandLine::Failed(_) => "the command line failed",
        },
        Screen::Start(_) => "start",
        // Other buttons come in the place of "Cancel" when the relay has answered, and
        // the person cannot have meant those. What they type changes the screen too, and
        // must not take the focus from the field.
        Screen::HelperRelay(relay) => match relay.state {
            RelayEntry::Checking => "the helper's relay is asked",
            RelayEntry::Entering { .. }
            | RelayEntry::Refused(_)
            | RelayEntry::NotAsked(_)
            | RelayEntry::NotStored(_) => "the helper's relay",
        },
        Screen::Prepare(_) => "prepare",
        Screen::Connecting(_) => "connecting to a host",
        Screen::Code(_) => CODE_TO_TELL,
        Screen::Work(_) => "work",
        Screen::HelperEnded(_) => "a helper's session is over",
        // "Back" comes where there was nothing.
        Screen::SessionEnding(ending) if ending.may_go_back => "a session may still run",
        Screen::SessionEnding(_) => "a helper's session is being ended",
        Screen::LeaveRunning(_) => "the question at closing",
        Screen::Starting => "starting",
        Screen::Invite(_) => "invite",
        Screen::Approval(_) => "approval",
        Screen::Live(_) => "live",
        Screen::Closing => "closing",
        Screen::Ended(_) => "ended",
        Screen::AlreadyOpen => "already open",
    }
}
