//! The helper's side of the app: what the model keeps of it, what goes between the model
//! and the helper's task, and, as pure functions, what it makes of what a person types
//! and of where the program is: the name of a session, the helper's own name, and the
//! sentence for the agent.

mod helpers;
mod log;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the helper's task, which names a session, is not there yet"
    )
)]
mod name;
mod real;
mod seam;
mod sentence;
mod state;
mod which_log;

pub use helpers::{Helpers, NamedLog, Wanted};
pub use name::SessionName;
pub(crate) use name::{name_to_come, own_label};
pub use real::{RealHelpers, sentence_runtime_dir};
pub use seam::{
    EndFailed, HelperOrder, HelperReport, Listed, LogFound, SessionState, StartFailed, Waited, Why,
};
pub use sentence::NoSentence;
pub(crate) use sentence::agent_sentence;
#[cfg(test)]
pub(crate) use state::LIST_HOLDS_PRESSES;
pub(crate) use state::{END_ANSWERS_WITHIN, Entered, Helping, Over, Step};

/// The most of the address field that is kept, in bytes. An address and a token are much
/// shorter, so what is cut was neither.
pub(crate) const MOST_ENTERED: usize = 4096;

/// The most characters that a session name has of what was typed. With a hyphen and
/// [`ID_CHARS_AGAIN`] it is as long as a name can be.
const NAME_STEM_CHARS: usize = 23;
/// How many characters of the session ID end a session name.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the helper's task, which names a session, is not there yet"
    )
)]
const ID_CHARS: usize = 4;
/// How many do if a session of the shorter name runs.
const ID_CHARS_AGAIN: usize = 8;

/// How much of a log is read for its first line, in bytes. What a session process writes
/// there is much shorter.
const FIRST_LINE_READ: usize = 64 * 1024;
/// The most that is read of a log at once, in bytes.
const LOG_READ_AT_ONCE: usize = 16 * 1024 * 1024;
/// The most that is read of a log to know whether it is that of a session, in bytes. It is
/// kept in memory until it is known, and a session with a longer log has no work view.
const LOG_LOOKED_AT: usize = 4 * LOG_READ_AT_ONCE;
