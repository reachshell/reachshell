//! The helper's audit log of one session. Appends run off the async threads.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use reach_audit::{AuditWriter, Record};
use reach_proto::ids::SessionId;

/// A record could not be made durable. After that the writer takes no more.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AuditFailed;

pub(crate) struct AuditLog(Arc<Mutex<AuditWriter>>);

impl AuditLog {
    /// Creates `<dir>/<UTC time>-<first 8 of the session ID>-helper.jsonl`.
    /// Never replaces a file.
    pub(crate) async fn create(dir: &Path, session: &SessionId) -> Result<Self, AuditFailed> {
        let prefix: String = session.to_string().chars().take(8).collect();
        let path = dir.join(format!(
            "{}-{prefix}-helper.jsonl",
            utc_stamp(SystemTime::now())
        ));
        let writer = tokio::task::spawn_blocking(move || AuditWriter::create(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(AuditFailed)?;
        Ok(Self(Arc::new(Mutex::new(writer))))
    }

    /// Returns once the record is on disk.
    pub(crate) async fn append(&self, record: Record) -> Result<(), AuditFailed> {
        let writer = self.0.clone();
        tokio::task::spawn_blocking(move || {
            // A poisoned lock means a write was interrupted: write nothing
            // after it.
            let mut writer = writer.lock().map_err(|_| AuditFailed)?;
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                });
            writer
                .append(time, &record)
                .map(|_| ())
                .map_err(|_| AuditFailed)
        })
        .await
        .unwrap_or(Err(AuditFailed))
    }
}

/// `YYYYMMDDThhmmssZ`, the proleptic Gregorian calendar in UTC. The host names
/// its logs the same way.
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
        assert_eq!(at(951_782_400), "20000229T000000Z");
        assert_eq!(at(1_798_372_800), "20261227T120000Z");
    }
}
