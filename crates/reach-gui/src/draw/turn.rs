//! The moment in which a screen comes. Whoever holds the invite can choose it, and
//! a person's hand is still on its way to what was there before. So what was meant
//! for the last screen, or for another program, does nothing on this one: the
//! focus and the keys are cleared, and nothing is started or allowed at first. A
//! way out always works.

use std::time::Duration;

use egui::{Event, Id, PointerButton, Pos2, Ui};
use reach_app::{Control, Frame, KEYS_AFTER, Screen};

use super::name;

/// A press of the pointer: when and where.
type Press = (f64, Pos2);

/// What the toolkit remembers from frame to frame.
#[derive(Clone, Copy)]
pub(super) struct Turn {
    /// Which screen was drawn, and of a request how long there was to answer.
    screen: &'static str,
    left: Option<Duration>,
    /// Whether this frame is the first of the screen.
    pub(super) fresh: bool,
    /// Since when nothing may be started for a moment.
    since: f64,
    /// The last press.
    press: Option<Press>,
    /// The last click of the person's that started a host.
    started: Option<Press>,
}

impl Turn {
    /// For every frame, before anything is drawn. A request that has more time
    /// than the last one had is another request.
    pub(super) fn of(ui: &Ui, frame: &Frame) -> Self {
        let screen = name(&frame.screen);
        let left = match &frame.screen {
            Screen::Approval(approval) => Some(approval.left),
            _ => None,
        };
        let now = ui.input(|input| input.time);
        let last = ui.data(|data| data.get_temp::<Self>(Self::place()));
        let same = last.filter(|last| last.screen == screen && last.left >= left);
        let press = ui.input(|input| {
            let pressed = input.events.iter().rev().find_map(|event| match event {
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    ..
                } => Some((now, *pos)),
                _ => None,
            });
            pressed.or(last.and_then(|last| last.press))
        });
        let turn = Self {
            screen,
            left,
            fresh: same.is_none(),
            since: same.map_or(now, |same| same.since),
            press,
            started: last.and_then(|last| last.started),
        };
        turn.keep(ui);
        turn
    }

    fn place() -> Id {
        Id::unique("reachshell last drawn")
    }

    fn keep(self, ui: &Ui) {
        ui.data_mut(|data| data.insert_temp(Self::place(), self));
    }

    /// Whether a click on this control, or a key that does the same, counts now. It
    /// goes by when the press began, not by when it ended.
    pub(super) fn counts(&self, ui: &Ui, control: Control) -> bool {
        let (now, released) = ui.input(|input| (input.time, input.pointer.primary_released()));
        let (double, near) = ui.ctx().options(|options| {
            let clicks = &options.input_options;
            (clicks.max_double_click_delay, clicks.max_click_dist)
        });
        let press = self.press.filter(|_| released);
        match control {
            // What starts or allows something waits as long as the code boxes do.
            Control::GetHelp | Control::NewInvite | Control::Allow => {
                let began = press.map_or(now, |(at, _)| at);
                began - self.since >= KEYS_AFTER.as_secs_f64()
            }
            // The second press of the double click that started this host. It is
            // nothing else that a way out waits for.
            Control::Cancel => !press.zip(self.started).is_some_and(|(second, first)| {
                second.0 - first.0 < double && second.1.distance(first.1) < near
            }),
            _ => true,
        }
    }

    /// The person started a host. If it is over at once, the button is there again,
    /// and is held back as on a new screen.
    pub(super) fn has_started(&mut self, ui: &Ui) {
        let (now, released) = ui.input(|input| (input.time, input.pointer.primary_released()));
        self.since = now;
        self.started = self.press.filter(|_| released).map(|(_, at)| (now, at));
        self.keep(ui);
    }
}

/// Takes what was typed or pasted out of the input of this frame, in both places
/// the toolkit has it.
pub(super) fn drop_keys(ui: &Ui) {
    use Event::{Ime, Key, MiddleClickPaste, Paste, Text};
    let stays = |event: &Event| {
        !matches!(
            event,
            Key { .. } | Text(_) | Paste(_) | MiddleClickPaste { .. } | Ime(_)
        )
    };
    ui.input_mut(|input| {
        input.events.retain(stays);
        input.raw.events.retain(stays);
    });
}
