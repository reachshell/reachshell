//! The session channels of one connection and where each one stands. One
//! channel carries one command:
//! opened, then collecting the command text, then running.
//!
//! The SSH handler moves a channel forward and takes it away; the command's
//! task learns of both through the channels it was handed. Everything here is
//! bounded: there are at most `MAX_CONCURRENT_COMMANDS` channels, and each
//! holds at most `MAX_COMMAND_LEN` bytes of text.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reach_proto::exec::ExecHeader;
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_REFUSED_COMMANDS};
use russh::ChannelId;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::approval::Active;
use crate::progress::Progress;

/// An accepted `exec` request. It takes an approval to make one.
pub(crate) struct Request {
    pub(crate) approval: Arc<Active>,
    pub(crate) channel: ChannelId,
    pub(crate) header: ExecHeader,
    /// The command text, once the helper has ended it.
    pub(crate) text: oneshot::Receiver<Vec<u8>>,
    /// True once the helper has signalled; its sender is dropped when the
    /// helper closes the channel.
    pub(crate) cancelled: watch::Receiver<bool>,
    /// The channel's place among the concurrent ones.
    pub(crate) permit: Arc<OwnedSemaphorePermit>,
}

enum State {
    Open,
    /// Data came before the request: no command on this channel.
    Early,
    Collecting {
        text: Vec<u8>,
        send: oneshot::Sender<Vec<u8>>,
        cancel: watch::Sender<bool>,
    },
    Running {
        /// Dropping it kills the command.
        cancel: watch::Sender<bool>,
    },
}

struct Slot {
    permit: Arc<OwnedSemaphorePermit>,
    state: State,
}

/// What became of a piece of channel data.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Appended {
    Ok,
    /// The text would be longer than a command may be. Nothing of this piece
    /// was kept.
    TooLong,
}

#[derive(Clone)]
pub(crate) struct Channels {
    slots: Arc<Mutex<HashMap<ChannelId, Slot>>>,
    places: Arc<Semaphore>,
    /// Commands refused in this session.
    refused: Arc<watch::Sender<usize>>,
    /// Whether the helper takes what is sent on these channels.
    pub(crate) progress: Progress,
}

impl Default for Channels {
    fn default() -> Self {
        Self {
            slots: Arc::default(),
            places: Arc::new(Semaphore::new(MAX_CONCURRENT_COMMANDS)),
            refused: Arc::default(),
            progress: Progress::default(),
        }
    }
}

impl Channels {
    fn slots(&self) -> MutexGuard<'_, HashMap<ChannelId, Slot>> {
        // Nothing under this lock can leave the map half changed.
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for one more channel, if there is one.
    pub(crate) fn place(&self) -> Option<OwnedSemaphorePermit> {
        self.places.clone().try_acquire_owned().ok()
    }

    pub(crate) fn open(&self, id: ChannelId, permit: OwnedSemaphorePermit) {
        let slot = Slot {
            permit: Arc::new(permit),
            state: State::Open,
        };
        self.slots().insert(id, slot);
    }

    /// Whether the channel has not had its command yet.
    pub(crate) fn is_open(&self, id: ChannelId) -> bool {
        matches!(
            self.slots().get(&id),
            Some(Slot {
                state: State::Open | State::Early,
                ..
            })
        )
    }

    /// Whether data came before the command was asked for.
    pub(crate) fn had_early_data(&self, id: ChannelId) -> bool {
        matches!(
            self.slots().get(&id),
            Some(Slot {
                state: State::Early,
                ..
            })
        )
    }

    /// Starts to collect the text of the command. `None` unless the channel is
    /// open and has not had its command.
    pub(crate) fn collect(
        &self,
        id: ChannelId,
        approval: Arc<Active>,
        header: ExecHeader,
    ) -> Option<Request> {
        let mut slots = self.slots();
        let slot = slots.get_mut(&id)?;
        if !matches!(slot.state, State::Open) {
            return None;
        }
        let (send, text) = oneshot::channel();
        let (cancel, cancelled) = watch::channel(false);
        slot.state = State::Collecting {
            text: Vec::new(),
            send,
            cancel,
        };
        Some(Request {
            approval,
            channel: id,
            header,
            text,
            cancelled,
            permit: slot.permit.clone(),
        })
    }

    /// Keeps `data` if the channel is collecting; otherwise it is discarded,
    /// and data ahead of the command marks the channel.
    pub(crate) fn append(&self, id: ChannelId, data: &[u8]) -> Appended {
        match self.slots().get_mut(&id).map(|slot| &mut slot.state) {
            Some(State::Collecting { text, .. }) => {
                if data.len() > MAX_COMMAND_LEN.saturating_sub(text.len()) {
                    return Appended::TooLong;
                }
                text.extend_from_slice(data);
            }
            Some(state @ State::Open) if !data.is_empty() => *state = State::Early,
            _ => {}
        }
        Appended::Ok
    }

    /// The helper ended the text: it goes to the command's task.
    pub(crate) fn end_of_text(&self, id: ChannelId) {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&id) else {
            return;
        };
        match std::mem::replace(&mut slot.state, State::Open) {
            State::Collecting { text, send, cancel } => {
                // The task is gone only if it has given up on this command.
                let _ = send.send(text);
                slot.state = State::Running { cancel };
            }
            other => slot.state = other,
        }
    }

    /// Kills the channel's command, if it has one, and discards its text.
    pub(crate) fn cancel(&self, id: ChannelId) {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&id) else {
            return;
        };
        match std::mem::replace(&mut slot.state, State::Open) {
            State::Collecting { cancel, .. } | State::Running { cancel } => {
                cancel.send_replace(true);
                slot.state = State::Running { cancel };
            }
            other => slot.state = other,
        }
    }

    /// Whether the channel is still there: not closed and not refused.
    pub(crate) fn holds(&self, id: ChannelId) -> bool {
        self.slots().contains_key(&id)
    }

    /// Counts a refused command.
    ///
    /// Every channel the host closes leaves an entry behind in russh 0.67.1:
    /// `server::Session::close` does not remove the `ChannelRef` from
    /// `Session::channels`, and the peer's answering close is ignored. A refused
    /// command costs the helper next to nothing, so their number is bounded.
    pub(crate) fn refused(&self) {
        self.refused.send_modify(|n| *n = n.saturating_add(1));
    }

    /// Resolves once more commands have been refused than a session may have.
    pub(crate) async fn refused_too_often(&self) {
        // The sender is `self`, so the wait cannot fail.
        let _ = self
            .refused
            .subscribe()
            .wait_for(|&n| n > MAX_REFUSED_COMMANDS)
            .await;
    }

    /// Forgets the channel, which kills its command.
    pub(crate) fn remove(&self, id: ChannelId) {
        self.slots().remove(&id);
    }
}
