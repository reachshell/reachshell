//! The session's audit log as the host core uses it: appends run off the async
//! threads, and after one failure nothing more is written.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use reach_audit::{AuditWriter, Record, utc_stamp};
use reach_proto::ids::SessionId;

/// Where the time of records and file names comes from.
pub(crate) type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// A record could not be made durable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AuditFailed;

pub(crate) struct AuditLog {
    /// `None` once the log is closed or a write has failed.
    writer: Mutex<Option<AuditWriter>>,
    path: PathBuf,
    clock: Clock,
    /// Records that can still be written, for the tests of a failing disk.
    #[cfg(test)]
    left: std::sync::atomic::AtomicUsize,
}

impl AuditLog {
    /// Creates `<dir>/<UTC time>-<first 8 of the session ID>-host.jsonl`.
    /// Never replaces a file. The error is for the host person to read.
    pub(crate) async fn create(
        dir: &Path,
        session: &SessionId,
        clock: Clock,
    ) -> io::Result<Arc<Self>> {
        let session = session.to_string();
        let prefix: String = session.chars().take(8).collect();
        let path = dir.join(format!("{}-{prefix}-host.jsonl", utc_stamp(clock())));
        let file = path.clone();
        let writer = tokio::task::spawn_blocking(move || AuditWriter::create(&file))
            .await
            .map_err(reach_transfer::unfinished)??;
        Ok(Arc::new(Self {
            writer: Mutex::new(Some(writer)),
            path,
            clock,
            #[cfg(test)]
            left: std::sync::atomic::AtomicUsize::new(usize::MAX),
        }))
    }

    /// Where the log is.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Lets only `records` more appends succeed.
    #[cfg(test)]
    pub(crate) fn fail_after(&self, records: usize) {
        self.left
            .store(records, std::sync::atomic::Ordering::SeqCst);
    }

    /// Returns once the record is on disk.
    pub(crate) async fn append(self: &Arc<Self>, record: Record) -> Result<(), AuditFailed> {
        let log = self.clone();
        tokio::task::spawn_blocking(move || log.write(&record, false))
            .await
            .unwrap_or(Err(AuditFailed))
    }

    /// Writes the last record. Every later append fails. An error means that
    /// the log does not say how the session ended, whichever record failed.
    pub(crate) async fn close(self: &Arc<Self>, reason: &'static str) -> Result<(), AuditFailed> {
        let log = self.clone();
        let record = Record::SessionClosed {
            reason: reason.to_owned(),
        };
        let written = tokio::task::spawn_blocking(move || log.write(&record, true)).await;
        let written = written.unwrap_or(Err(AuditFailed));
        if written.is_err() {
            tracing::error!("the audit log could not be closed");
        }
        written
    }

    fn write(&self, record: &Record, last: bool) -> Result<(), AuditFailed> {
        // A poisoned lock means a write was interrupted: write nothing after it.
        let mut slot = self.writer.lock().map_err(|_| AuditFailed)?;
        let writer = slot.as_mut().ok_or(AuditFailed)?;
        #[cfg(test)]
        if self
            .left
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |left| left.checked_sub(1),
            )
            .is_err()
        {
            *slot = None;
            return Err(AuditFailed);
        }
        let time = (self.clock)()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            });
        let written = writer.append(time, record);
        if written.is_err() || last {
            *slot = None;
        }
        written.map(|_| ()).map_err(|_| AuditFailed)
    }
}

#[cfg(test)]
mod tests {
    use reach_audit::MAX_LINE_LEN;

    use super::*;

    async fn log() -> (tempfile::TempDir, Arc<AuditLog>) {
        let dir = tempfile::tempdir().unwrap();
        let session = SessionId::from_bytes([7; 16]);
        let clock: Clock = Arc::new(|| UNIX_EPOCH);
        let log = AuditLog::create(dir.path(), &session, clock).await.unwrap();
        (dir, log)
    }

    fn record(reason: &str) -> Record {
        Record::SessionClosed {
            reason: reason.to_owned(),
        }
    }

    fn lines(dir: &tempfile::TempDir) -> usize {
        let mut files = std::fs::read_dir(dir.path()).unwrap();
        let path = files.next().unwrap().unwrap().path();
        reach_audit::verify(&path).expect("the log verifies");
        std::fs::read_to_string(path).unwrap().lines().count()
    }

    #[tokio::test]
    async fn nothing_follows_the_last_record() {
        let (dir, log) = log().await;
        log.append(record("one")).await.unwrap();
        log.close("two").await.unwrap();
        assert_eq!(log.append(record("three")).await, Err(AuditFailed));
        assert_eq!(log.close("four").await, Err(AuditFailed));
        assert_eq!(lines(&dir), 2);
    }

    /// Also if the writer itself could go on: the record that is missing would
    /// not show in the log.
    #[tokio::test]
    async fn nothing_follows_a_record_that_could_not_be_written() {
        let (dir, log) = log().await;
        log.append(record("one")).await.unwrap();
        let too_long = "x".repeat(MAX_LINE_LEN);
        assert_eq!(log.append(record(&too_long)).await, Err(AuditFailed));
        assert_eq!(log.append(record("two")).await, Err(AuditFailed));
        assert_eq!(lines(&dir), 1);
    }
}
