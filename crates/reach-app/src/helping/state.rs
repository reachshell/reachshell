//! What the model keeps of the helper's side.

use std::time::{Duration, Instant};

use super::{Listed, SessionName};
use crate::screen::{SessionRow, StartScreen};

/// The most sessions that Start shows. The others are counted.
pub(crate) const SESSIONS_SHOWN: usize = 32;

/// How long a press on the list does nothing after its order changed: it was meant for
/// the row that was there before.
pub(crate) const LIST_HOLDS_PRESSES: Duration = Duration::from_secs(1);

/// The sessions in which this computer's agents help.
#[derive(Default)]
pub(crate) struct Helping {
    /// By name, each once.
    listed: Vec<Listed>,
    /// Those of them that were told to end.
    ending: Vec<SessionName>,
    /// When another session came to stand on a row that is in sight.
    moved_at: Option<Instant>,
}

impl Helping {
    /// Takes what was found, in the place of what was there.
    pub(crate) fn found(&mut self, mut listed: Vec<Listed>) {
        listed.sort_by(|one, next| one.name.as_str().cmp(next.name.as_str()));
        listed.dedup_by_key(|one| one.name);
        self.ending
            .retain(|name| listed.iter().any(|one| one.name == *name));
        self.listed = listed;
    }

    /// The rows for Start, and how many more there are.
    pub(crate) fn rows(&self) -> (Vec<SessionRow>, u64) {
        let rows = self.listed.iter().take(SESSIONS_SHOWN);
        let rows = rows.map(|&Listed { name, state }| SessionRow {
            name,
            state,
            ending: self.ending.contains(&name),
        });
        let more = self.listed.len().saturating_sub(SESSIONS_SHOWN);
        (rows.collect(), u64::try_from(more).unwrap_or(u64::MAX))
    }

    /// Brings the rows of this screen up to date, and says whether that changed it.
    pub(crate) fn show_on(&mut self, start: &mut StartScreen, now: Instant) -> bool {
        let (rows, more) = self.rows();
        let names = |rows: &[SessionRow]| rows.iter().map(|row| row.name).collect::<Vec<_>>();
        if names(&start.sessions) != names(&rows) {
            self.moved_at = Some(now);
        }
        let changed = start.sessions != rows || start.more != more;
        start.sessions = rows;
        start.more = more;
        changed
    }

    /// Whether the rows moved so recently that a press on one may be meant for another.
    pub(crate) fn holds_presses(&self, now: Instant) -> bool {
        self.moved_at
            .is_some_and(|at| now.saturating_duration_since(at) < LIST_HOLDS_PRESSES)
    }

    /// This one was told to end.
    pub(crate) fn ends(&mut self, name: SessionName) {
        if !self.ending.contains(&name) {
            self.ending.push(name);
        }
    }
}
