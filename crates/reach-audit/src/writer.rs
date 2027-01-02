//! Appending to an audit log.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};

use crate::{AuditError, Line, MAX_LINE_LEN, Record, platform};

/// Makes `directory` ready for audit logs, creating it and what is missing above
/// it if need be.
///
/// On Unix a new one is this user's alone, and one that exists has to be a
/// directory of this user's that nobody else can write in, and no link: whoever
/// can write there can put another file in the place of a log. Others may be
/// able to read it. On Windows the access list it inherits is what protects it.
///
/// # Errors
///
/// Says what is wrong, without the name of the directory.
pub fn prepare_directory(directory: &Path) -> io::Result<()> {
    platform::prepare_directory(directory)
}

/// Writes the audit log of one session.
pub struct AuditWriter {
    file: File,
    /// Where the file was created, and has to stay.
    path: PathBuf,
    last_hash: [u8; 32],
    /// How many records it has written.
    records: u64,
    /// How long the file is if nobody else has touched it.
    written: u64,
    /// Set when a write failed: the end of the file is then unknown.
    failed: bool,
}

impl AuditWriter {
    /// Creates the log. Fails if the file exists.
    ///
    /// On Unix only the owner can read or write it, from the moment it exists,
    /// and it fails unless the directory is one that [`prepare_directory`]
    /// takes: looked at while it is open, and the log made in what was looked
    /// at.
    /// On Windows it inherits the access list of its directory, so the caller
    /// chooses a directory private to the user; and for as long as the writer
    /// lives the file cannot be removed, renamed or opened to write.
    pub fn create(path: &Path) -> Result<Self, AuditError> {
        let file = platform::create_log(path).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => AuditError::AlreadyExists,
            _ => AuditError::Io(error),
        })?;
        Ok(Self {
            file,
            path: path.to_owned(),
            last_hash: [0; 32],
            records: 0,
            written: 0,
            failed: false,
        })
    }

    /// Appends one record, syncs it to disk and returns the hash of its line.
    ///
    /// A record whose line would exceed [`MAX_LINE_LEN`] is refused and nothing
    /// is written. On Unix so is a record for a log whose path no longer names
    /// the file this writer created, because it was removed or replaced. On
    /// every system so is one for a file that is not as long as what this
    /// writer has written, because it was cut or added to in place. After
    /// that, as after a failed write, every later call fails, so that no record
    /// is ever chained onto a damaged end or written where nobody will look.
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
        if let Err(error) =
            platform::still_named(&self.file, &self.path).and_then(|()| self.untouched())
        {
            self.failed = true;
            return Err(error.into());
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
        self.written = self.written.saturating_add(line.len() as u64);
        self.last_hash = hash;
        self.records = self.records.saturating_add(1);
        Ok(hash)
    }

    /// How many records this writer has written, and the hash of the line of the last
    /// one, which is zeros if there is none. From memory: the file is not looked at.
    #[must_use]
    pub fn so_far(&self) -> (u64, [u8; 32]) {
        (self.records, self.last_hash)
    }

    /// Fails unless the file is as long as what was written to it.
    fn untouched(&self) -> io::Result<()> {
        if self.file.metadata()?.len() == self.written {
            Ok(())
        } else {
            Err(io::Error::other(
                "the audit log was changed by something else",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On every system, through the writer's own handle: on Windows nobody else
    /// gets one that writes.
    #[test]
    fn no_append_to_a_log_of_another_length() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record::SessionClosed { reason: "r".into() };
        for (name, change) in [("shorter", -1_i64), ("longer", 1)] {
            let path = dir.path().join(name);
            let mut writer = AuditWriter::create(&path).unwrap();
            assert_eq!(writer.so_far(), (0, [0; 32]));
            writer.append(1, &record).unwrap();
            let so_far = (2, writer.append(2, &record).unwrap());
            assert_eq!(writer.so_far(), so_far);
            let length = std::fs::metadata(&path).unwrap().len();
            let changed = length.checked_add_signed(change).unwrap();
            writer.file.set_len(changed).unwrap();
            assert!(writer.append(3, &record).is_err(), "{name}");
            // Nor once the length fits again.
            writer.file.set_len(length).unwrap();
            assert!(writer.append(4, &record).is_err(), "{name}");
            // What was not written does not count.
            assert_eq!(writer.so_far(), so_far);
        }
    }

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
