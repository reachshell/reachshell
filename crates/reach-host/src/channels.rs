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
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS};
use russh::ChannelId;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::approval::Active;

/// An accepted `exec` request. It takes an approval to make one.
pub(crate) struct Request {
    pub(crate) approval: Arc<Active>,
    pub(crate) channel: ChannelId,
    pub(crate) header: ExecHeader,
    /// The command text, once the helper has ended it.
    pub(crate) text: oneshot::Receiver<Vec<u8>>,
    /// Resolves when the helper closes the channel or signals.
    pub(crate) cancelled: watch::Receiver<()>,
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
        cancel: watch::Sender<()>,
    },
    Running {
        /// Only held: dropping it kills the command.
        _cancel: Option<watch::Sender<()>>,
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
}

impl Default for Channels {
    fn default() -> Self {
        Self {
            slots: Arc::default(),
            places: Arc::new(Semaphore::new(MAX_CONCURRENT_COMMANDS)),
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
        let (cancel, cancelled) = watch::channel(());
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
                slot.state = State::Running {
                    _cancel: Some(cancel),
                };
            }
            other => slot.state = other,
        }
    }

    /// Kills the channel's command, if it has one, and discards its text.
    pub(crate) fn cancel(&self, id: ChannelId) {
        if let Some(slot) = self.slots().get_mut(&id)
            && !matches!(slot.state, State::Open | State::Early)
        {
            slot.state = State::Running { _cancel: None };
        }
    }

    /// Forgets the channel, which kills its command.
    pub(crate) fn remove(&self, id: ChannelId) {
        self.slots().remove(&id);
    }
}
