//! Appending to an audit log.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

use crate::{AuditError, Line, MAX_LINE_LEN, Record, platform};

/// Writes the audit log of one session.
pub struct AuditWriter {
    file: File,
    last_hash: [u8; 32],
    /// Set when a write failed: the end of the file is then unknown.
    failed: bool,
}

impl AuditWriter {
    /// Creates the log. Fails if the file exists.
    ///
    /// On Unix only the owner can read or write it, from the moment it exists.
    /// On Windows it inherits the access list of its directory, so the caller
    /// chooses a directory private to the user.
    pub fn create(path: &Path) -> Result<Self, AuditError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        platform::owner_only(&mut options);
        let file = options.open(path).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => AuditError::AlreadyExists,
            _ => AuditError::Io(error),
        })?;
        Ok(Self {
            file,
            last_hash: [0; 32],
            failed: false,
        })
    }

    /// Appends one record, syncs it to disk and returns the hash of its line.
    ///
    /// A record whose line would exceed [`MAX_LINE_LEN`] is refused and nothing
    /// is written. After a failed write every later call fails, so that no
    /// record is ever chained onto a damaged end.
    pub fn append(&mut self, time_unix_ms: u64, record: &Record) -> Result<[u8; 32], AuditError> {
        if self.failed {
            return Err(io::Error::other("an earlier audit log write failed").into());
        }
        let mut line = serde_json::to_vec(&Line {
            prev: HEXLOWER.encode(&self.last_hash),
            time: time_unix_ms,
            record,
        })
        .map_err(io::Error::from)?;
        if line.len() > MAX_LINE_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "record is too long for the audit log",
            )
            .into());
        }
        let hash = Sha256::digest(&line).into();
        line.push(b'\n');
        let written = self
            .file
            .write_all(&line)
            .and_then(|()| self.file.flush())
            .and_then(|()| self.file.sync_data());
        if let Err(error) = written {
            self.failed = true;
            return Err(error.into());
        }
        self.last_hash = hash;
        Ok(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_append_after_a_failed_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let record = Record::SessionClosed { reason: "r".into() };
        let mut writer = AuditWriter::create(&path).unwrap();
        // A read-only handle stands in for a disk that stops accepting writes.
        let working = std::mem::replace(&mut writer.file, File::open(&path).unwrap());
        assert!(writer.append(1, &record).is_err());
        writer.file = working;
        assert!(matches!(writer.append(2, &record), Err(AuditError::Io(_))));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
    }
}
