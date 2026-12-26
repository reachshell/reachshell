//! The audit log: one hash-chained JSON Lines file per session and side.
//!
//! Each line is `{"prev":"<64 hex>","time":<ms>,"record":{…}}`, where `prev`
//! is the SHA-256 of the previous line without its newline, and 64 zeros on
//! the first line. The log holds command output, so whatever secrets the host
//! printed: it is created readable by its owner only.
//!
//! This crate does blocking file I/O and reads no clock.
#![forbid(unsafe_code)]

mod platform;
mod record;
mod verify;
mod writer;

pub use record::{Exit, OutputDigest, Record, Side};
pub use verify::{Verified, verify};
pub use writer::AuditWriter;

/// Longest line of an audit log, in bytes, without its newline. Room for a
/// [`Record::CommandFinished`] with two full output streams in base64.
pub const MAX_LINE_LEN: usize = 4 * 1024 * 1024;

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

/// One line of the file. Field order here is the order on disk.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Line<P, R> {
    prev: P,
    time: u64,
    record: R,
}
