//! What goes between the model and the helper's task, which alone talks to session
//! processes. Types only.

use reach_client::Checked;
use reach_proto::setup::RelaySetup;

use super::SessionName;

/// What a session process says of its session. One that has ended is not listed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionState {
    /// The other person has not answered yet.
    Pending,
    /// The agent can work.
    Active,
    /// It is busy, gives no answer, or one that cannot be read.
    Silent,
    /// It runs with administrator rights, which this app does not have.
    Elevated,
}

/// A session process that was found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listed {
    /// What its session is called.
    pub name: SessionName,
    /// How that is.
    pub state: SessionState,
}

/// What the helper's task found or did. It comes from there alone, by
/// [`App::helper`](crate::App::helper).
#[derive(Debug)]
pub enum HelperReport {
    /// Every session there is, in any order.
    Listed(Vec<Listed>),
    /// What came of asking a relay, for [`HelperOrder::Check`] or
    /// [`HelperOrder::Again`]. One that nobody waits for any more changes nothing.
    Checked {
        /// The number of that order.
        number: u64,
        /// What came of it.
        outcome: Checked,
    },
}

/// What the model wants of the helper's task.
///
/// Of a relay that was entered the task alone holds address and token, from
/// [`Check`](Self::Check) on and under the number of that. It wipes them when it has
/// handed them on to be stored, when the relay refused them, at
/// [`Drop`](Self::Drop) and when another check comes.
///
/// `Debug` leaves out the access token, whose type does so.
#[derive(Debug)]
pub enum HelperOrder {
    /// Look for sessions now.
    List,
    /// Whether to go on looking for them by itself. It does from its begin on, until it
    /// is told not to.
    Polls(bool),
    /// Ask this relay once whether it lets this in, and keep what was entered. Answered
    /// with [`HelperReport::Checked`]. If that says `Registered`, hand it on with
    /// [`Effect::StoreSetup`](crate::Effect::StoreSetup) if the model waits for that, and
    /// else keep it until [`StoreNow`](Self::StoreNow) or [`Drop`](Self::Drop).
    Check {
        /// No other check of this run has it.
        number: u64,
        /// What was entered.
        setup: RelaySetup,
    },
    /// Ask once more with what was entered under this number, which could not be asked
    /// about. Answered as before, under the same number.
    Again {
        /// Which.
        number: u64,
    },
    /// Have it stored although the relay could not be asked. The disk is waited for.
    StoreUnchecked {
        /// Which.
        number: u64,
    },
    /// Have it stored now: it was checked, and the disk had something else to answer
    /// first.
    StoreNow {
        /// Which.
        number: u64,
    },
    /// Give up asking if that goes on, and wipe what was entered.
    Drop {
        /// Which.
        number: u64,
    },
}
