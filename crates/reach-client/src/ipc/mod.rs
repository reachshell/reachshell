//! The local IPC between the session process and the `reachshell` commands
//! that drive it.
//!
//! Whoever reaches the local socket of a session can run commands on the host,
//! so it is open to the user who started the session and to nobody else
//! (threat 11): on Unix a socket in a directory only its owner can enter, on
//! Windows a named pipe whose access list names only the current user, and whose
//! integrity label keeps out what runs with a lower level than the session
//! process. Both ends check who is at the other one.
//!
//! One connection carries one [`Request`](frame::Request) and its
//! [`Reply`](frame::Reply)s, each a length-checked [frame].

mod client;
pub mod frame;
mod note;
mod path;
pub(crate) mod server;
#[cfg(test)]
mod stuck_notes;

use std::io;

use reach_proto::limits::MAX_COMMAND_LEN;

pub use client::{Replies, request};
pub use note::parse_note;
pub use path::{LocalSockets, list_sessions, resolve, runtime_dir, validate_name};

/// Why the session process could not be reached, or could not serve.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    /// No session process is running under the name, or none at all.
    #[error("no session is running; start one with `reachshell connect`")]
    NoSession,
    /// No name was given and several sessions are running.
    #[error("several sessions are running, name one of them: {}", .0.join(", "))]
    Ambiguous(Vec<String>),
    /// A session process already serves the name.
    #[error("a session with this name is already running; disconnect it or choose another name")]
    NameInUse,
    /// The name is not 1 to 32 of `a-z`, `0-9` and `-`.
    #[error("a session name is 1 to 32 characters of a-z, 0-9 and -")]
    BadName,
    /// The directory of the local sockets belongs to someone else, is open to
    /// others, or is not a directory.
    #[error("the directory for local sockets is not private to this user")]
    UnsafeDirectory,
    /// The other end of the local socket runs as another user.
    #[error("the local session belongs to another user; nothing was sent")]
    Untrusted,
    /// The session process of this name is the user's own and has a higher
    /// integrity level than this process. Only on Windows.
    ///
    /// The message is for the usual case, High above Medium. It is also given to
    /// a process with the level Low beside a session that is not elevated: there
    /// "elevated" is not the word, but the advice still works.
    #[error(
        "session \"{0}\" runs elevated and this command does not; run it from an elevated \
         terminal. Nothing was sent."
    )]
    Elevated(String),
    /// The pipe just made does not carry the integrity level of this process, so
    /// that programs with a lower one could open it. Only on Windows.
    #[error(
        "the local pipe does not keep out programs with fewer rights than this one; no session \
         was started"
    )]
    Unlabelled,
    /// The command text is over [`MAX_COMMAND_LEN`].
    #[error("a command is at most {} bytes long", MAX_COMMAND_LEN)]
    CommandTooLong,
    /// A message is over the size limit.
    #[error("the request is too long")]
    TooLong,
    /// A message is not what the protocol says.
    #[error("the local session sent or received a malformed message")]
    Protocol,
    /// The session process took no connection within the time limit: others
    /// hold all its places.
    #[error(
        "the session process took no connection, others may hold all its places. Nothing was \
         sent; try again."
    )]
    Unreached,
    /// The connection to the session process ended, or it did not answer,
    /// before the result was here.
    #[error("the session process stopped answering; the outcome is unknown")]
    Lost,
    /// The operating system refused something.
    #[error("the local socket cannot be used: {0}")]
    Io(#[from] io::Error),
}
