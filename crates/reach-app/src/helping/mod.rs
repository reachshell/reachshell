//! The helper's side of the app: what the model keeps of it, what goes between the model
//! and the helper's task, and, as pure functions, what it makes of what a person types
//! and of where the program is: the name of a session, the helper's own name, and the
//! sentence for the agent.

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the helper's task, which names a session, is not there yet"
    )
)]
mod name;
mod seam;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the screen with the sentence is not there yet")
)]
mod sentence;
mod state;

pub use name::SessionName;
pub(crate) use name::{name_to_come, own_label};
pub use seam::{HelperOrder, HelperReport, Listed, SessionState, StartFailed, Waited};
pub use sentence::NoSentence;
pub(crate) use state::Helping;
#[cfg(test)]
pub(crate) use state::LIST_HOLDS_PRESSES;
pub(crate) use state::{Entered, Step};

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
