//! The audit log: one hash-chained JSON Lines file per session and side.
//!
//! Each line is `{"prev":"<64 hex>","time":<ms>,"record":{…}}`, where `prev`
//! is the SHA-256 of the previous line without its newline, and 64 zeros on
//! the first line. The log holds command output, so whatever secrets the host
//! printed: it is created readable by its owner only.
//!
//! This crate does blocking file I/O and reads no clock.
#![forbid(unsafe_code)]

mod compare;
mod follow;
mod platform;
mod record;
mod stamp;
mod verify;
mod writer;

pub use compare::{CompareError, Comparison, Difference, Note, check_opening, compare};
pub use follow::{FollowError, Follower, Following};
pub use record::{DEFAULT_SHELL, Exit, OutputDigest, Record, Side, TransferResult, kept_output};
pub use stamp::utc_stamp;
#[doc(hidden)]
pub use verify::verify_reader;
pub use verify::{Verified, verify};
pub use writer::{AuditWriter, prepare_directory};

/// Longest line of an audit log, in bytes, without its newline.
///
/// Sized for the two largest records. A [`Record::CommandStarted`] carries up
/// to `MAX_COMMAND_LEN` (1 MiB) of command text, and JSON writes a control
/// character as six bytes: about 6 MiB at worst. A
/// [`Record::CommandFinished`] carries two streams of `AUDIT_OUTPUT_CAP`
/// (1 MiB) in base64: about 2.7 MiB.
pub const MAX_LINE_LEN: usize = 8 * 1024 * 1024;

/// Why an audit log could not be written or did not verify.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// The file could not be read or written.
    #[error("audit log input/output failed")]
    Io(#[from] std::io::Error),
    /// The line does not carry the hash of the line before it.
    #[error("audit log chain is broken at line {line}")]
    BrokenChain {
        /// Line number, counted from 1.
        line: usize,
    },
    /// The line is not a complete record in the written form.
    #[error("audit log line {line} is malformed")]
    Malformed {
        /// Line number, counted from 1.
        line: usize,
    },
    /// A new log would have replaced an existing file.
    #[error("audit log already exists")]
    AlreadyExists,
    /// The file holds no record.
    #[error("audit log is empty")]
    Empty,
}

impl From<AuditError> for std::io::Error {
    /// The system's own error where there is one, so that whoever is refused
    /// for want of a log can be told what is wrong.
    fn from(error: AuditError) -> Self {
        match error {
            AuditError::Io(error) => error,
            other => Self::other(other),
        }
    }
}

/// One line of the file. Field order here is the order on disk.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Line<P, R> {
    prev: P,
    time: u64,
    record: R,
}
