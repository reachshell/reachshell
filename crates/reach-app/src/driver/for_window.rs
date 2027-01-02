//! The effects the window carries out, on their way to it.

use std::mem::discriminant;

use tokio::sync::mpsc::Sender;
use tokio::sync::mpsc::error::TrySendError;

use crate::{Effect, Screen};

/// Effects that found no place yet, the newest of each kind: a window that is
/// away takes none, and what it is to do must be neither lost nor piled up.
#[derive(Default)]
pub(super) struct ForWindow(Vec<Effect>);

/// What came of offering them.
#[derive(Default)]
pub(super) struct Offered {
    /// Whether the window has something to take.
    pub(super) sent: bool,
    /// Whether one found no place.
    pub(super) full: bool,
}

impl ForWindow {
    pub(super) fn keep(&mut self, effect: Effect) {
        self.0
            .retain(|one| discriminant(one) != discriminant(&effect));
        self.0.push(effect);
    }

    /// Forgets what is about a screen that is gone. An invite is not worth copying
    /// then, and it is a secret; a path would take the place of what the person has
    /// copied since; nobody has to come for a request that is over; and a token is for a
    /// field that is gone too. A setup text is a secret like an invite. Attention is asked
    /// for a request, and for an approval that came.
    pub(super) fn shows(&mut self, screen: &Screen) {
        self.0.retain(|one| match one {
            Effect::CopyInvite(_) => matches!(screen, Screen::Invite(_)),
            Effect::CopyPath(_) => matches!(
                screen,
                Screen::Live(_) | Screen::Ended(_) | Screen::Settings(_)
            ),
            Effect::CopyText(_) => matches!(screen, Screen::Settings(_)),
            Effect::CopySetupText(_) => matches!(screen, Screen::Prepare(_)),
            // It is for one session. On the clipboard it would stand for another.
            Effect::CopySentence(_) => matches!(screen, Screen::Work(_)),
            Effect::RaiseWindow => matches!(screen, Screen::Approval(_) | Screen::Work(_)),
            Effect::FillToken(_) => matches!(screen, Screen::HelperRelay(_)),
            _ => true,
        });
    }

    /// Sends what finds a place now, and never waits for one.
    pub(super) fn offer(&mut self, to_window: &Sender<Effect>) -> Offered {
        let mut offered = Offered::default();
        while !self.0.is_empty() {
            match to_window.try_reserve() {
                Ok(place) => {
                    place.send(self.0.remove(0));
                    offered.sent = true;
                }
                Err(TrySendError::Full(())) => {
                    offered.full = true;
                    break;
                }
                // The window is gone, which the next tick acts on.
                Err(TrySendError::Closed(())) => break,
            }
        }
        offered
    }
}
