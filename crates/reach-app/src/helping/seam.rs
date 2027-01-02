//! What goes between the model and the helper's task, which alone talks to session
//! processes. Types only.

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
}

/// What the model wants of the helper's task.
#[derive(Debug)]
pub enum HelperOrder {
    /// Look for sessions now.
    List,
    /// Whether to go on looking for them by itself. It does from its begin on, until it
    /// is told not to.
    Polls(bool),
}
