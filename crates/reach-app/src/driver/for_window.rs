//! The effects the window carries out, on their way to it.

use std::mem::discriminant;

use tokio::sync::mpsc::Sender;
use tokio::sync::mpsc::error::TrySendError;

use crate::Effect;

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

    /// An invite that is on no screen any more is not worth copying, and it is a
    /// secret.
    pub(super) fn forget_invite(&mut self) {
        self.0.retain(|one| !matches!(one, Effect::CopyInvite(_)));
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
