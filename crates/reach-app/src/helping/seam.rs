//! What goes between the model and the helper's task, which alone talks to session
//! processes. Types only.

use reach_audit::Record;
use reach_client::{Checked, Ended};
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

/// What the one look for the log of a session came to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogFound {
    /// One, which is followed from now on.
    One,
    /// None.
    None,
    /// More than one fits, so none is taken.
    Several,
}

/// Why a session ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Why {
    /// What the line that says so means.
    pub known: Ended,
    /// That line if it is none that has a meaning, shown in English below the general
    /// sentence.
    pub line: Option<Shown>,
}

/// Why it is not known that a session ended that was told to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EndFailed {
    /// Nobody answered in time, or the order found nobody.
    NoAnswer,
    /// The answer cannot be read.
    OtherVersion,
}

/// What the helper's task found or did. It comes from there alone, by
/// [`App::helper`](crate::App::helper).
///
/// `Debug` leaves out the verification code, and what is in a log.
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
    /// What the look for the log of a session came to. There is one look: another answer
    /// for the same session changes nothing.
    ///
    /// Which file on the disk it is, the task decides, in a module of its own:
    /// `helping/log.rs` is there already and is the model's part, what it makes of the
    /// records.
    Log {
        /// Of which session.
        name: SessionName,
        /// What was found.
        found: LogFound,
    },
    /// The next records of the log that was found, each with its time in Unix
    /// milliseconds. Every one was verified, from the first line on, and is one that a
    /// session process writes.
    ///
    /// `SessionClosed` is to be held back for as long as the session process says that the
    /// session is active. The model takes it at its word: what ran is shown as stopped, the
    /// time stands still, and nothing that comes later takes that back,
    /// [`LogStops`](Self::LogStops) neither. In a log that somebody else wrote it can stand
    /// while the session goes on. If that is so, send `LogStops` in its place.
    Records {
        /// Of which session.
        name: SessionName,
        /// In the order of the log.
        records: Vec<(u64, Record)>,
        /// The time now, by the clock that gave the others.
        now_ms: u64,
        /// Whether that was all there is so far.
        caught_up: bool,
    },
    /// From here on the log cannot be shown. Nothing more is read of it.
    LogStops {
        /// Of which session.
        name: SessionName,
        /// Where it is.
        path: Shown,
    },
    /// What came of [`HelperOrder::End`]. Each of those is answered, one that found
    /// nobody too; only an [`Over`](Self::Over) of the same session can stand in its place.
    ///
    /// Ok reads as "ended on this computer" today, and the model takes it as the reason: a
    /// true one that comes later in `Over` is then not shown. Nor does it look whether
    /// anybody waits for this answer, since one that comes after the 55 seconds that the
    /// model waits still counts. So the task has to see to both:
    ///
    /// - Ok only if this order ended the session. If it was gone already, send `Over` in
    ///   its place, with what is known of why.
    /// - No answer for a session that is not the one the order was given for. Another one
    ///   can have taken its name since, and would be shown as ended while it runs.
    EndAnswered {
        /// Which.
        name: SessionName,
        /// Ok if the session has ended.
        result: Result<(), EndFailed>,
    },
    /// A session has ended. Best after the last records of its log.
    Over {
        /// Which.
        name: SessionName,
        /// None if nothing says why.
        why: Option<Why>,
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
            Self::Log { name, found } => f
                .debug_struct("Log")
                .field("name", name)
                .field("found", found)
                .finish(),
            Self::Records {
                name,
                records,
                now_ms,
                caught_up,
            } => f
                .debug_struct("Records")
                .field("name", name)
                .field("records", &records.len())
                .field("now_ms", now_ms)
                .field("caught_up", caught_up)
                .finish(),
            Self::LogStops { name, path } => f
                .debug_struct("LogStops")
                .field("name", name)
                .field("path", path)
                .finish(),
            Self::EndAnswered { name, result } => f
                .debug_struct("EndAnswered")
                .field("name", name)
                .field("result", result)
                .finish(),
            Self::Over { name, why } => f
                .debug_struct("Over")
                .field("name", name)
                .field("why", why)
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
    /// End this session. Always answered with [`HelperReport::EndAnswered`], also if the
    /// order reaches nobody.
    End(SessionName),
}
