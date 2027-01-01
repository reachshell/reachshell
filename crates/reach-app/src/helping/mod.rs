//! The helper's side of the app. So far what it makes of what a person types and of
//! where the program is: the name of a session, the helper's own name, and the
//! sentence for the agent. Pure functions.

mod name;
mod sentence;

pub use name::SessionName;
pub use sentence::NoSentence;

/// The most characters that a session name has of what was typed. With a hyphen and
/// [`ID_CHARS_AGAIN`] it is as long as a name can be.
const NAME_STEM_CHARS: usize = 23;
/// How many characters of the session ID end a session name.
const ID_CHARS: usize = 4;
/// How many do if a session of the shorter name runs.
const ID_CHARS_AGAIN: usize = 8;
