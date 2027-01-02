//! The helper's audit log of one session. Appends run off the async threads.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use reach_audit::{AuditWriter, Record, utc_stamp};
use reach_proto::ids::SessionId;
use reach_transfer::blocking;
use tokio::sync::watch;

/// A record could not be made durable. After that the writer takes no more.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AuditFailed;

pub(crate) struct AuditLog {
    /// `None` once the log is closed.
    writer: Arc<Mutex<Option<AuditWriter>>>,
    /// Where it was created, as an absolute path.
    path: PathBuf,
    /// [`AuditWriter::so_far`] after the last record. Kept apart from the writer, which is
    /// locked for as long as the disk takes.
    so_far: watch::Sender<(u64, [u8; 32])>,
}

impl AuditLog {
    /// Creates `<dir>/<UTC time>-<first 8 of the session ID>-helper.jsonl`.
    /// Never replaces a file.
    pub(crate) async fn create(dir: &Path, session: &SessionId) -> io::Result<Self> {
        let prefix: String = session.to_string().chars().take(8).collect();
        let path = dir.join(format!(
            "{}-{prefix}-helper.jsonl",
            utc_stamp(SystemTime::now())
        ));
        // For whoever is told: a directory can be named relative to that of this
        // process.
        let absolute = std::path::absolute(&path)?;
        let writer = blocking(move || AuditWriter::create(&path)).await??;
        Ok(Self {
            writer: Arc::new(Mutex::new(Some(writer))),
            path: absolute,
            so_far: watch::Sender::new((0, [0; 32])),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// How many records are on disk, and the hash of the line of the last one.
    pub(crate) fn so_far(&self) -> (u64, [u8; 32]) {
        *self.so_far.borrow()
    }

    /// Returns once the record is on disk. Fails after [`Self::close`].
    pub(crate) async fn append(&self, record: Record) -> Result<(), AuditFailed> {
        self.write(record, false).await
    }

    /// Writes the last record. Does nothing if the log is closed already.
    pub(crate) async fn close(&self, record: Record) {
        // Nothing to do about a failure: the log then shows as not closed.
        let _ = self.write(record, true).await;
    }

    async fn write(&self, record: Record, last: bool) -> Result<(), AuditFailed> {
        let writer = self.writer.clone();
        let so_far = self.so_far.clone();
        blocking(move || {
            // A poisoned lock means a write was interrupted: write nothing
            // after it.
            let mut slot = writer.lock().map_err(|_| AuditFailed)?;
            let writer = slot.as_mut().ok_or(AuditFailed)?;
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                });
            let written = writer.append(time, &record);
            so_far.send_replace(writer.so_far());
            if last {
                *slot = None;
            }
            written.map(|_| ()).map_err(|_| AuditFailed)
        })
        .await
        .unwrap_or(Err(AuditFailed))
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest as _, Sha256};

    use super::*;

    fn record(reason: &str) -> Record {
        Record::SessionClosed {
            reason: reason.to_owned(),
        }
    }

    #[tokio::test]
    async fn nothing_follows_the_last_record() {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionId::from_bytes([7; 16]);
        let log = AuditLog::create(dir.path(), &session).await.unwrap();
        log.append(record("one")).await.unwrap();
        log.close(record("two")).await;
        assert!(log.append(record("three")).await.is_err());
        log.close(record("four")).await;
        let mut files = std::fs::read_dir(dir.path()).unwrap();
        let path = files.next().unwrap().unwrap().path();
        reach_audit::verify(&path).expect("the log verifies");
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    /// Whoever is told the path has another current directory.
    #[tokio::test]
    async fn the_path_of_a_log_is_absolute_also_in_a_relative_directory() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let relative = Path::new(dir.path().file_name().unwrap());
        let session = SessionId::from_bytes([7; 16]);
        let log = AuditLog::create(relative, &session).await.unwrap();
        log.append(record("one")).await.unwrap();
        assert!(log.path().is_absolute(), "{:?}", log.path());
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert_eq!(log.so_far(), (1, Sha256::digest(text.trim_end()).into()));
    }
}
