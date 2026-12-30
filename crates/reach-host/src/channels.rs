//! The session channels of one connection and where each one stands. One
//! channel carries one command, one transfer or one request for information. For
//! a command it is opened, then collecting the command text, then running; the
//! others run from their request on.
//!
//! The SSH handler moves a channel forward and takes it away; the task behind it
//! learns of both through what it was handed. Everything here is bounded: there
//! are at most `MAX_CONCURRENT_COMMANDS` channels, and each holds at most
//! `MAX_COMMAND_LEN` bytes of text or `MAX_UNACKED_BLOCKS` blocks of a file.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use reach_proto::exec::ExecHeader;
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS, MAX_REFUSED_COMMANDS};
use reach_proto::transfer::{self, InfoHeader};
use russh::ChannelId;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use crate::approval::Active;
use crate::progress::Progress;
use crate::transfer::{Intake, Permits, Transfer};

/// An accepted `exec` request. It takes an approval to make one.
pub(crate) struct Request {
    pub(crate) approval: Arc<Active>,
    pub(crate) channel: ChannelId,
    pub(crate) work: Work,
    /// True once the helper has signalled; its sender is dropped when the
    /// helper closes the channel.
    pub(crate) cancelled: watch::Receiver<bool>,
    /// The channel's place among the concurrent ones.
    pub(crate) permit: Arc<OwnedSemaphorePermit>,
}

/// What a request asks for, with what the helper still sends for it.
pub(crate) enum Work {
    Command {
        header: ExecHeader,
        /// The command text, once the helper has ended it.
        text: oneshot::Receiver<Vec<u8>>,
    },
    Transfer(Transfer),
    Info(InfoHeader),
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
    /// A file arrives.
    Receiving {
        intake: Arc<Intake>,
        /// Dropping it ends the transfer.
        cancel: watch::Sender<bool>,
    },
    /// A file is sent, and acknowledged.
    Sending {
        permits: Arc<Permits>,
        /// Dropping it ends the transfer.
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

    /// Starts what `asked` names. `None` unless the channel is open and has not
    /// had its request.
    pub(crate) fn begin(
        &self,
        id: ChannelId,
        approval: Arc<Active>,
        asked: transfer::Request,
    ) -> Option<Request> {
        let mut slots = self.slots();
        let slot = slots.get_mut(&id)?;
        if !matches!(slot.state, State::Open) {
            return None;
        }
        let (cancel, cancelled) = watch::channel(false);
        let work;
        (slot.state, work) = match asked {
            transfer::Request::Command(header) => {
                let (send, text) = oneshot::channel();
                let state = State::Collecting {
                    text: Vec::new(),
                    send,
                    cancel,
                };
                (state, Work::Command { header, text })
            }
            transfer::Request::Push(header) => {
                let intake = Arc::new(Intake::new(header.size));
                let work = Work::Transfer(Transfer::Push(header, intake.clone()));
                (State::Receiving { intake, cancel }, work)
            }
            transfer::Request::Pull(header) => {
                let permits = Arc::new(Permits::new());
                let work = Work::Transfer(Transfer::Pull(header, permits.clone()));
                (State::Sending { permits, cancel }, work)
            }
            transfer::Request::Info(header) => (State::Running { cancel }, Work::Info(header)),
        };
        Some(Request {
            approval,
            channel: id,
            work,
            cancelled,
            permit: slot.permit.clone(),
        })
    }

    /// Hands `data` to what the channel does with it: the text of a command, the
    /// content of a file, or acknowledgements. Otherwise it is discarded, and data
    /// ahead of the request marks the channel. Never waits.
    pub(crate) fn append(&self, id: ChannelId, data: &[u8]) -> Appended {
        match self.slots().get_mut(&id).map(|slot| &mut slot.state) {
            Some(State::Collecting { text, .. }) => {
                if data.len() > MAX_COMMAND_LEN.saturating_sub(text.len()) {
                    return Appended::TooLong;
                }
                text.extend_from_slice(data);
            }
            Some(State::Receiving { intake, .. }) => intake.data(data),
            Some(State::Sending { permits, .. }) => permits.data(data),
            Some(state @ State::Open) if !data.is_empty() => *state = State::Early,
            _ => {}
        }
        Appended::Ok
    }

    /// The helper ended what it sends: a text goes to the command's task, and a
    /// file is complete or cut short.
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
            State::Receiving { intake, cancel } => {
                intake.end();
                slot.state = State::Receiving { intake, cancel };
            }
            other => slot.state = other,
        }
    }

    /// Kills the channel's command, if it has one, and discards its text, or ends
    /// its transfer.
    pub(crate) fn cancel(&self, id: ChannelId) {
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&id) else {
            return;
        };
        match std::mem::replace(&mut slot.state, State::Open) {
            State::Collecting { cancel, .. }
            | State::Running { cancel }
            | State::Receiving { cancel, .. }
            | State::Sending { cancel, .. } => {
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

    /// Forgets the channel, which kills its command or ends its transfer.
    pub(crate) fn remove(&self, id: ChannelId) {
        self.slots().remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use russh::keys::ssh_encoding::{Decode, Decoder};

    use super::*;

    /// Only bytes that would be lost refuse the request after them.
    #[test]
    fn empty_data_ahead_of_the_request_is_no_early_data() {
        let mut wire = Decoder::new([0, 0, 0, 7].as_slice()).unwrap();
        let id = ChannelId::decode(&mut wire).unwrap();
        let channels = Channels::default();
        channels.open(id, channels.place().unwrap());
        assert_eq!(channels.append(id, b""), Appended::Ok);
        assert!(channels.is_open(id) && !channels.had_early_data(id));
        assert_eq!(channels.append(id, b"x"), Appended::Ok);
        assert!(channels.had_early_data(id));
    }
}
