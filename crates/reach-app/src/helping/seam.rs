//! What goes between the model and the helper's task, which alone talks to session
//! processes. Types only.

use reach_client::Checked;
use reach_proto::setup::RelaySetup;
use reach_text::Shown;
use zeroize::Zeroizing;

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

/// Why no session was started.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StartFailed {
    /// The program that came with the app is of another version. The invite was not used.
    OtherVersion,
    /// A session of that name runs, also of the longer one. The invite was not used.
    NameInUse,
    /// The session process ended without a word, or the order found nobody.
    Silent,
    /// It said this, or the program could not be started for this reason, or it did not
    /// answer in time. In English, as `reachshell connect` says it.
    Told(Shown),
}

/// How the wait for an approval ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waited {
    /// The agent can work.
    Approved,
    /// The other person refused, or the connection was lost. To the helper that is the
    /// same: there is no session, and a new invite is needed.
    NotApproved,
    /// It was ended on this computer, by the agent for instance.
    EndedHere,
}

/// What the helper's task found or did. It comes from there alone, by
/// [`App::helper`](crate::App::helper).
///
/// `Debug` leaves out the verification code.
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
    /// What came of [`HelperOrder::Start`]. One that nobody waits for any more changes
    /// nothing.
    Started {
        /// The number of that order.
        number: u64,
        /// What the session is called, and its verification code, each digit 0 to 9.
        result: Result<(SessionName, [u8; 6]), StartFailed>,
    },
    /// The approval of the session in view was decided. Best before a
    /// [`State`](Self::State) that says it is gone; after that it still counts as long as
    /// its end is on the screen.
    Waited {
        /// Which.
        name: SessionName,
        /// How.
        outcome: Waited,
    },
    /// What the session in view says of itself.
    State {
        /// Which.
        name: SessionName,
        /// None if it has ended or is gone.
        state: Option<SessionState>,
        /// Its verification code, if it told that.
        code: Option<[u8; 6]>,
    },
}

impl std::fmt::Debug for HelperReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Listed(listed) => f.debug_tuple("Listed").field(listed).finish(),
            Self::Checked { number, outcome } => f
                .debug_struct("Checked")
                .field("number", number)
                .field("outcome", outcome)
                .finish(),
            Self::Started { number, result } => f
                .debug_struct("Started")
                .field("number", number)
                .field("result", &result.as_ref().map(|(name, _)| name))
                .finish(),
            Self::Waited { name, outcome } => f
                .debug_struct("Waited")
                .field("name", name)
                .field("outcome", outcome)
                .finish(),
            Self::State { name, state, code } => f
                .debug_struct("State")
                .field("name", name)
                .field("state", state)
                .field("has_code", &code.is_some())
                .finish(),
        }
    }
}

/// What the model wants of the helper's task.
///
/// Of a relay that was entered the task alone holds address and token, from
/// [`Check`](Self::Check) on and under the number of that. It wipes them when it has
/// handed them on to be stored, when the relay refused them, at
/// [`Drop`](Self::Drop) and when another check comes.
///
/// The same holds for an invite: the task alone has it, from [`Start`](Self::Start) until
/// the session process has read it.
///
/// `Debug` leaves out the access token and the invite, whose types do so.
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
    /// Start a session with this invite. Answered with [`HelperReport::Started`].
    Start {
        /// No other start of this run has it.
        number: u64,
        /// The whole text, as the codec writes it. It was checked.
        invite: Zeroizing<String>,
        /// What was typed for who is helped, of which the name of the session is made.
        typed: String,
        /// The session ID in the invite.
        session_id: String,
        /// The fingerprint of the host key in it.
        host_key: String,
        /// What the helper calls themselves, cleaned. None if they left that open.
        label: Option<String>,
    },
    /// Give that start up, wipe its invite and end what was started. Also if it has just
    /// succeeded: nobody has heard of that session.
    CancelStart {
        /// Which.
        number: u64,
    },
    /// The session that the person looks at now; none if it is another screen. Of that
    /// one the decision is waited for and its state is told.
    InView(Option<SessionName>),
}
