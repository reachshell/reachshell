//! The log of a helper's session, as the work view shows it.
//!
//! Which file that is, and that each line of it verifies, is the matter of the helper's
//! task. What it hands on can be forged all the same: every program of the same user can
//! write a log with a good chain. So nothing here takes a record for more than what it
//! says, and nothing that it says makes the model keep more than its bounds.

use std::time::{Duration, Instant};

use reach_audit::{Record, Side as WrittenBy};
use reach_text::Shown;

use super::LogFound;
use crate::ended::Counts;
use crate::screen::{LogShown, WorkCounts};
use crate::view::{Side, View, ViewInput, WORK_RUNNING_KEPT, inputs_of};

/// What came of the one look for the log of a session, and what was read since.
#[derive(Default)]
pub(crate) struct SessionLog {
    /// None before the look.
    found: Option<LogFound>,
    /// There if one was found.
    open: Option<Box<OpenLog>>,
}

struct OpenLog {
    view: View,
    counts: Counts,
    /// When the session began, as the first record says.
    began: Option<Instant>,
    /// When it ended, as the last one says or as was heard otherwise.
    ended: Option<Instant>,
    /// Whether what has been read was all there was.
    caught_up: bool,
    /// Whether it is read on. Not after a record with which a log ends, or that none has
    /// there.
    is_read: bool,
}

impl SessionLog {
    /// Takes what the look came to. There is one: a log that was found is never
    /// exchanged for another, nor is one taken after it was said that there is none.
    pub(crate) fn is_found(&mut self, found: LogFound, now: Instant) {
        if self.found.is_some() {
            return;
        }
        self.found = Some(found);
        if found == LogFound::One {
            self.open = Some(Box::new(OpenLog {
                view: View::new(&[], Side::Helper, now),
                counts: Counts::default(),
                began: None,
                ended: None,
                caught_up: false,
                is_read: true,
            }));
        }
    }

    /// Takes the next records, each with its time. `now_ms` is what the clock that gave
    /// those times says now.
    pub(crate) fn takes(
        &mut self,
        records: &[(u64, Record)],
        now_ms: u64,
        caught_up: bool,
        now: Instant,
    ) {
        let Some(log) = &mut self.open else { return };
        log.caught_up = caught_up;
        log.view.set_time(now);
        // The clock can have been set back since, and a forged time can be any. An
        // instant reaches back to where the system begins to count, if not further.
        let at = |written: u64| {
            let age = Duration::from_millis(now_ms.saturating_sub(written));
            now.checked_sub(age).unwrap_or(now)
        };
        for record in records {
            log.takes(record, at);
        }
    }

    /// It cannot be shown from here on. `path` is where it is, for a row of its own.
    pub(crate) fn stops(&mut self, path: Shown) {
        if let Some(log) = &mut self.open {
            log.stops(Some(&path));
        }
    }

    /// The session has ended, which its log need not have said yet.
    pub(crate) fn is_over(&mut self, now: Instant) {
        if let Some(log) = &mut self.open {
            log.ended.get_or_insert(now);
        }
    }

    /// What the work view says of the log.
    pub(crate) fn shown(&self) -> LogShown {
        match (self.found, &self.open) {
            (None, _) => LogShown::Looking,
            (Some(LogFound::Several), _) => LogShown::Several,
            (Some(LogFound::One), Some(log)) if log.is_read && !log.caught_up => LogShown::Reading,
            (Some(LogFound::One), Some(_)) => LogShown::Shown,
            (Some(LogFound::None | LogFound::One), _) => LogShown::NotFound,
        }
    }

    pub(crate) fn view(&self) -> Option<&View> {
        self.open.as_ref().map(|log| &log.view)
    }

    pub(crate) fn view_mut(&mut self) -> Option<&mut View> {
        self.open.as_mut().map(|log| &mut log.view)
    }

    /// How long the session has been active, or was. None without a log that says since
    /// when.
    pub(crate) fn since(&self, now: Instant) -> Option<Duration> {
        let log = self.open.as_ref()?;
        let until = log.ended.unwrap_or(now);
        Some(until.saturating_duration_since(log.began?))
    }

    /// What there was in it until now.
    pub(crate) fn counts(&self, now: Instant) -> Option<WorkCounts> {
        let lasted = self.since(now)?;
        let log = self.open.as_ref()?;
        Some(log.counts.of_work(lasted, log.ended.is_some()))
    }
}

impl OpenLog {
    fn takes(&mut self, record: &(u64, Record), at: impl Fn(u64) -> Instant) {
        if !self.is_read {
            return;
        }
        // A log of a session of this side begins with that record, and has it once.
        let begins = match &record.1 {
            Record::SessionOpened { side, .. } => Some(*side == WrittenBy::Helper),
            _ => None,
        };
        let has_its_place = begins == self.began.is_none().then_some(true);
        let mut inputs = Vec::new();
        if !has_its_place || inputs_of(record, &at, &mut inputs).is_err() {
            // The task looks for that before it hands a record on.
            self.stops(None);
            return;
        }
        for input in &inputs {
            self.view.take(input);
        }
        match &record.1 {
            Record::SessionOpened { .. } => self.began = Some(at(record.0)),
            Record::CommandStarted { .. } => self.counts.command_began(),
            Record::CommandFinished { exit, .. } => self.counts.command_ended(exit),
            Record::TransferStarted { seq, direction, .. } => {
                // As many as the view keeps, which a true log never has at once.
                if self.counts.transfers_that_run() < WORK_RUNNING_KEPT {
                    self.counts.transfer_began(*seq, *direction);
                }
            }
            Record::TransferFinished {
                seq, result, size, ..
            } => self.counts.transfer_ended(*seq, result, *size),
            Record::InfoSent { .. } => {}
            // A session process writes nothing after it, and has ended what still ran.
            Record::SessionClosed { .. } => {
                let at = at(record.0);
                self.ended = Some(at);
                self.view.take(&ViewInput::SessionEnded { at });
                self.is_read = false;
            }
        }
    }

    fn stops(&mut self, path: Option<&Shown>) {
        self.is_read = false;
        self.view.stops(path);
    }
}

#[cfg(test)]
mod tests {
    use reach_client::{Ended, ended_of};
    use reach_proto::transfer::Direction;

    use super::*;
    use crate::view::tests::draw;

    /// What ran when the session process wrote this reason, through
    /// [`inputs_of`] as every record.
    #[track_caller]
    fn ends_what_ran(reason: &str, expected: Ended) {
        assert_eq!(ended_of(reason), expected);
        let now = Instant::now();
        let mut log = SessionLog::default();
        log.is_found(LogFound::One, now);
        let records = [
            Record::SessionOpened {
                side: WrittenBy::Helper,
                session_id: String::new(),
                host_key: String::new(),
                device_key: String::new(),
                helper_label: String::new(),
                verification_code: String::new(),
                relay: String::new(),
                elevated: None,
                version: String::new(),
            },
            Record::CommandStarted {
                seq: 1,
                shell: "default".into(),
                text: "sleep 60".into(),
                text_sha256: String::new(),
            },
            Record::TransferStarted {
                seq: 2,
                direction: Direction::FromHost,
                path: "/b".into(),
                force: false,
            },
            Record::SessionClosed {
                reason: reason.into(),
            },
        ];
        let records: Vec<_> = records.into_iter().map(|record| (0, record)).collect();
        log.takes(&records[..3], 0, true, now);
        let drawn = |log: &SessionLog| -> Vec<String> {
            let rows = log.view().unwrap().copy_rows(0..usize::MAX);
            rows.iter().map(draw).collect()
        };
        assert!(drawn(&log).contains(&"# running for 0 s …".to_owned()));
        log.takes(&records[3..], 0, true, now);
        assert_eq!(
            drawn(&log),
            [
                "# #1",
                "> sleep 60",
                "# stopped",
                "# #2 · File from the other computer",
                "> /b",
                "# The session was over before the end of this transfer was reported."
            ]
        );
        assert_eq!(log.counts(now).unwrap().stopped, 1);
    }

    #[test]
    fn what_ran_has_ended_when_the_host_disconnected() {
        ends_what_ran("host disconnected", Ended::ByHost);
    }

    #[test]
    fn what_ran_has_ended_when_the_connection_was_lost() {
        ends_what_ran("connection lost", Ended::ConnectionLost);
    }

    #[test]
    fn what_ran_has_ended_when_the_helper_disconnected() {
        ends_what_ran("helper disconnected", Ended::Here);
    }

    /// Of another version, or forged. The record says all the same that it is over.
    #[test]
    fn what_ran_has_ended_whatever_reason_is_written() {
        ends_what_ran("something else", Ended::Unknown);
    }
}
