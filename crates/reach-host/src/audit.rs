//! The session's audit log as the host core uses it: appends run off the async
//! threads, and after one failure nothing more is written.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use reach_audit::{AuditWriter, Record};
use reach_proto::ids::SessionId;

/// Where the time of records and file names comes from.
pub(crate) type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// A record could not be made durable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AuditFailed;

pub(crate) struct AuditLog {
    /// `None` once the log is closed or a write has failed.
    writer: Mutex<Option<AuditWriter>>,
    clock: Clock,
    /// Records that can still be written, for the tests of a failing disk.
    #[cfg(test)]
    left: std::sync::atomic::AtomicUsize,
}

impl AuditLog {
    /// Creates `<dir>/<UTC time>-<first 8 of the session ID>-host.jsonl`.
    /// Never replaces a file.
    pub(crate) async fn create(
        dir: &Path,
        session: &SessionId,
        clock: Clock,
    ) -> Result<Arc<Self>, AuditFailed> {
        let session = session.to_string();
        let prefix: String = session.chars().take(8).collect();
        let path = dir.join(format!("{}-{prefix}-host.jsonl", utc_stamp(clock())));
        let writer = tokio::task::spawn_blocking(move || AuditWriter::create(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(AuditFailed)?;
        Ok(Arc::new(Self {
            writer: Mutex::new(Some(writer)),
            clock,
            #[cfg(test)]
            left: std::sync::atomic::AtomicUsize::new(usize::MAX),
        }))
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

    /// Writes the last record. Every later append fails.
    pub(crate) async fn close(self: &Arc<Self>, reason: &'static str) {
        let log = self.clone();
        let record = Record::SessionClosed {
            reason: reason.to_owned(),
        };
        let written = tokio::task::spawn_blocking(move || log.write(&record, true)).await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::error!("the audit log could not be closed");
        }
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

/// `YYYYMMDDThhmmssZ`, the proleptic Gregorian calendar in UTC.
fn utc_stamp(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's `civil_from_days`, for days from 1970 on. The era
    // starts on 1 March of year 0, so that a leap day is the last of a year.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let of_era = shifted % 146_097;
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn stamps_are_utc_calendar_time() {
        let at = |seconds| utc_stamp(UNIX_EPOCH + Duration::from_secs(seconds));
        assert_eq!(at(0), "19700101T000000Z");
        assert_eq!(at(951_782_399), "20000228T235959Z");
        assert_eq!(at(951_782_400), "20000229T000000Z");
        assert_eq!(at(1_798_372_800), "20261227T120000Z");
        assert_eq!(at(4_107_542_400), "21000301T000000Z");
    }
}
