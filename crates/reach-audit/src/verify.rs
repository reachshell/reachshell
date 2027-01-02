//! Checking an audit log.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

use crate::{AuditError, Line, MAX_LINE_LEN, Record};

/// The contents of a log whose chain holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    /// Time in Unix milliseconds and record, in file order.
    pub records: Vec<(u64, Record)>,
    /// Hash of the last line: the value that pins the whole log.
    pub last_hash: [u8; 32],
    /// Whether the final record is [`Record::SessionClosed`].
    pub closed: bool,
}

/// Reads a log and checks its form and its chain.
///
/// Every line must be byte for byte what [`AuditWriter`](crate::AuditWriter)
/// writes for its content, end with a newline, be at most [`MAX_LINE_LEN`]
/// bytes, and carry the hash of the line before it. Hashes inside records are
/// not compared with the text or output beside them.
///
/// Success proves that no line before the last one was changed, removed or
/// reordered relative to the last line. It proves **nothing about the final
/// record**: no later line carries its hash. A well-formed change to it (other
/// characters in a string, other digits in a number) passes, and so does
/// cutting whole lines off the end or rewriting the whole file. Only comparing
/// [`Verified::last_hash`], or the records, with a copy kept elsewhere (the
/// other side's log) shows those.
///
/// A log that verifies with [`Verified::closed`] false is either from a
/// session that did not end cleanly or has been cut off at the end. The chain
/// is unkeyed: anyone who can write the file can rewrite it from any line
/// onward, and the other side's copy is the cross-check.
///
/// A changed line is reported as [`AuditError::BrokenChain`] on the line
/// after it.
///
/// Memory for reading is bounded per line; the returned records take memory
/// in proportion to the size of the file.
pub fn verify(path: &Path) -> Result<Verified, AuditError> {
    verify_reader(BufReader::new(File::open(path)?))
}

/// [`verify`] for a log that is already open: the parser itself, which the fuzz
/// target feeds from memory.
#[doc(hidden)]
pub fn verify_reader(mut reader: impl BufRead) -> Result<Verified, AuditError> {
    let mut records = Vec::new();
    let mut last_hash = [0; 32];
    let mut buffer = Vec::new();
    // One byte more than the longest line: its newline.
    let limit = (MAX_LINE_LEN as u64).saturating_add(1);
    for number in 1.. {
        buffer.clear();
        if reader.by_ref().take(limit).read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        // No newline: the line is over-long, or the last write was torn.
        let bytes = buffer
            .strip_suffix(b"\n")
            .ok_or(AuditError::Malformed { line: number })?;
        records.push(line(bytes, number, &mut last_hash)?);
    }
    if records.is_empty() {
        return Err(AuditError::Empty);
    }
    let closed = matches!(records.last(), Some((_, Record::SessionClosed { .. })));
    Ok(Verified {
        records,
        last_hash,
        closed,
    })
}

/// Checks the form of one line, without its newline, and that it goes on from
/// `last_hash`, which becomes the hash of this line if it does. How long it may be
/// is for the caller to check, before it keeps the line.
pub(crate) fn line(
    bytes: &[u8],
    number: usize,
    last_hash: &mut [u8; 32],
) -> Result<(u64, Record), AuditError> {
    let malformed = || AuditError::Malformed { line: number };
    let line: Line<String, Record> = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    // One content, one spelling: no spaces, other escapes or key order.
    if serde_json::to_vec(&line).map_err(|_| malformed())? != bytes {
        return Err(malformed());
    }
    let is_hash = line.prev.len() == 64
        && line
            .prev
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !is_hash {
        return Err(malformed());
    }
    if line.prev != HEXLOWER.encode(last_hash) {
        return Err(AuditError::BrokenChain { line: number });
    }
    *last_hash = Sha256::digest(bytes).into();
    Ok((line.time, line.record))
}
