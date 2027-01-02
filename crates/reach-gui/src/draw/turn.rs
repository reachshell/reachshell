//! The moment in which a screen comes. Whoever holds the invite can choose it, and
//! a person's hand is still on its way to what was there before. So what was meant
//! for the last screen, or for another program, does nothing on this one: the
//! focus and the keys are cleared, and nothing is started or allowed at first. A
//! way out always works.
//!
//! The person's own press can bring another screen too, or change this one. Whoever
//! clicks twice out of habit has not seen what the second press falls on, so of a
//! double click only the first press counts, whatever lies there by then. What the
//! toolkit takes for one is shorter than what a system may, so this goes by a time of
//! its own, and for as long a new screen takes no press but on a way out.

use std::time::Duration;

use egui::{Event, Id, ImeEvent, Key, PointerButton, Pos2, Ui};
use reach_app::{Control, Frame, KEYS_AFTER, RelayAtStart, Screen, Source};
use zeroize::Zeroize as _;

use super::{CODE_TO_TELL, name};

/// Seconds. Longer than two clicks of a double click are apart where nobody changed that:
/// 0.5 for Windows, 0.4 for GNOME. The toolkit's own limit is 0.3. A person can set the
/// system to more, which is not asked for.
const SLOW_DOUBLE_CLICK: f64 = 0.6;

/// When, and where.
type Moment = (f64, Pos2);

/// A press of the pointer.
#[derive(Clone, Copy)]
struct Press {
    at: Moment,
    /// Whether it is the second one of a double click, however slow, or one of those that
    /// follow as fast as the toolkit wants it, of which the first pressed a button.
    again: bool,
    /// The same for a way out, which waits for no more than the first double click.
    soon: bool,
}

/// Clicks in one place, each right after the one before. The first of them did
/// something.
#[derive(Clone, Copy)]
struct Clicks {
    first: Moment,
    last: Moment,
}

/// What pressed a control.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    Pointer,
    /// Enter or Space.
    Key,
}

/// What the toolkit remembers from frame to frame.
#[derive(Clone, Copy)]
pub(super) struct Turn {
    /// Which screen was drawn, and of a request how long there was to answer.
    screen: &'static str,
    left: Option<Duration>,
    /// Which relay Start names. With another one it is another screen: a late answer of
    /// the disk can bring it while the person looks.
    relay: Option<Id>,
    /// Whether this frame is the first of the screen.
    pub(super) fresh: bool,
    /// Since when nothing may be started for a moment.
    since: f64,
    /// The press of a button that is still held.
    press: Option<Press>,
    /// The presses that ended in this frame: the first and the last of them. A slow
    /// frame can have the end of one click and the whole of the next.
    ended: Option<(Press, Press)>,
    /// What the person clicked last, if that did something.
    clicks: Option<Clicks>,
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
        let relay = match &frame.screen {
            Screen::Start(start) => match &start.relay {
                RelayAtStart::Ready(relay) => {
                    let how = (relay.has_token, relay.source == Source::Stored);
                    Some(Id::unique((relay.host_and_port.as_str(), how)))
                }
                RelayAtStart::Missing | RelayAtStart::Problem(_) => None,
            },
            _ => None,
        };
        let now = ui.input(|input| input.time);
        let (delay, dist) = ui.ctx().options(|options| {
            let clicks = &options.input_options;
            (clicks.max_double_click_delay, clicks.max_click_dist)
        });
        let last = ui.data(|data| data.get_temp::<Self>(Self::place()));
        let same =
            last.filter(|last| last.screen == screen && last.left >= left && last.relay == relay);
        let mut press = last.and_then(|last| last.press);
        let mut clicks = last.and_then(|last| last.clicks);
        let mut ended = None;
        ui.input(|input| {
            for event in &input.events {
                let &Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    ..
                } = event
                else {
                    continue;
                };
                if pressed {
                    let follows = |(time, place): Moment, within: f64| {
                        now - time < within && pos.distance(place) < dist
                    };
                    let soon =
                        clicks.is_some_and(|clicks| follows(clicks.first, SLOW_DOUBLE_CLICK));
                    press = Some(Press {
                        at: (now, pos),
                        again: soon || clicks.is_some_and(|clicks| follows(clicks.last, delay)),
                        soon,
                    });
                } else if let Some(press) = press.take() {
                    if press.again
                        && let Some(clicks) = &mut clicks
                    {
                        clicks.last = (now, pos);
                    }
                    ended = Some((ended.map_or(press, |(first, _)| first), press));
                }
            }
        });
        let turn = Self {
            screen,
            left,
            relay,
            fresh: same.is_none(),
            since: same.map_or(now, |same| same.since),
            press,
            ended,
            clicks,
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
    pub(super) fn counts(&self, ui: &Ui, control: Control, by: By) -> bool {
        let ended = self.ended.filter(|_| by == By::Pointer);
        // The toolkit reports one click for a frame, and not which.
        let once = match ended {
            Some((first, last)) => !first.again && !last.again,
            None => !only_repeats(ui),
        };
        let began = match ended {
            Some((first, _)) => first.at.0,
            None => ui.input(|input| input.time),
        };
        let here_for = began - self.since;
        // Not by the double click that brought the screen.
        let not_soon = !ended.is_some_and(|(_, last)| last.soon);
        match control {
            // The person reads "Cancel" there, and nobody has been let in yet.
            Control::Disconnect if self.screen == CODE_TO_TELL => not_soon,
            // They take the access away, and wait for nothing.
            Control::Disconnect | Control::EndSession(_) | Control::Deny => true,
            // The other ways out: not by the double click that brought them, and by
            // any press after it, however fast a person goes on clicking.
            Control::Cancel | Control::Close => not_soon,
            // What starts or allows something waits as long as the code boxes do.
            Control::GetHelp | Control::NewInvite | Control::Allow | Control::Connect => {
                once && here_for >= KEYS_AFTER.as_secs_f64()
            }
            // On a screen that has just come the press before may have been on the last
            // one, in another place or on a disabled button.
            _ => once && here_for >= SLOW_DOUBLE_CLICK,
        }
    }

    /// A press of this control counted.
    pub(super) fn has_done(&mut self, ui: &Ui, control: Control, by: By) {
        let now = ui.input(|input| input.time);
        if by == By::Pointer {
            self.clicks = self.ended.map(|(_, press)| {
                let at = (now, press.at.1);
                Clicks {
                    first: at,
                    last: at,
                }
            });
        }
        if matches!(control, Control::GetHelp | Control::NewInvite) {
            // If the host is over at once, the button is there again, and is held back
            // as on a new screen.
            self.since = now;
        }
        self.keep(ui);
    }
}

/// Whether the keys that press a button are only held in this frame. They were
/// pressed before it, and counted then or not.
fn only_repeats(ui: &Ui) -> bool {
    ui.input(|input| {
        let mut presses = input.events.iter().filter_map(|event| match event {
            Event::Key {
                key: Key::Enter | Key::Space,
                pressed: true,
                repeat,
                ..
            } => Some(*repeat),
            _ => None,
        });
        presses
            .next()
            .is_some_and(|first| first && presses.all(|repeat| repeat))
    })
}

/// Takes what was typed or pasted out of the input of this frame, in both places
/// the toolkit has it, and wipes it.
pub(super) fn drop_keys(ui: &Ui) {
    let stays = |event: &mut Event| !wipe(event);
    ui.input_mut(|input| {
        input.events.retain_mut(stays);
        input.raw.events.retain_mut(stays);
    });
}

/// Wipes what this event has of what was typed or pasted. False if it is of something
/// else.
pub(super) fn wipe(event: &mut Event) -> bool {
    match event {
        Event::Text(text)
        | Event::Paste(text)
        | Event::MiddleClickPaste { text, .. }
        | Event::Ime(ImeEvent::Commit(text) | ImeEvent::Preedit { text, .. }) => text.zeroize(),
        Event::Key { .. } | Event::Ime(_) => {}
        _ => return false,
    }
    true
}
