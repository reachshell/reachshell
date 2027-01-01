//! Output that arrives above the rows in sight while the view follows its end: a
//! line below the rows names the command it is from, so that nothing an older
//! command writes goes unmentioned.
//!
//! The model says where the newest output of each command is, and the window which
//! rows were in sight. Output that was in sight once is not named any more. Who
//! scrolls has done with what was named, and with what came while the view followed
//! its end. What came while the view stood still is named once it follows its end
//! again.

use std::collections::HashMap;

use egui::Ui;
use reach_app::{Frame, NewestOutput, RowId};

/// How long the line names one command at the least, in seconds, unless it stops
/// being true: a helper chooses when its commands write.
const STAYS: f64 = 3.0;

/// What there is to know of the newest output of a command.
#[derive(Clone, Copy)]
struct Seen {
    /// Which output it is.
    count: u64,
    /// Whether it was named, or came while the view followed its end and nothing
    /// before it was left to name: then a scroll is the end of it.
    told: bool,
    /// Whether there is nothing to point to any more.
    done: bool,
}

/// What the window keeps for it from frame to frame.
#[derive(Clone, Default)]
pub(super) struct Above {
    /// For the commands the model tells of.
    seen: HashMap<u64, Seen>,
    /// The command that is named, and since when.
    named: Option<(u64, f64)>,
}

impl Above {
    /// The command to name after a frame with these rows in sight, and whether the
    /// person scrolled away in it from where the view was.
    pub(super) fn name(
        &mut self,
        ui: &Ui,
        frame: &Frame,
        in_sight: &[RowId],
        scrolled: bool,
    ) -> Option<u64> {
        let seen = frame.newest_output.iter().map(|one| {
            let mut seen = match self.seen.get(&one.command) {
                Some(seen) if seen.count >= one.count => *seen,
                before => Seen {
                    count: one.count,
                    // What came before it and was never named still has to be.
                    told: frame.follows_end && before.is_none_or(|seen| seen.told || seen.done),
                    done: false,
                },
            };
            seen.done |= in_sight.contains(&one.row) || scrolled && seen.told;
            (one.command, seen)
        });
        self.seen = seen.collect();
        let is_above = |one: &&NewestOutput| {
            let seen = self.seen.get(&one.command);
            seen.is_some_and(|seen| !seen.done)
        };
        let above: Vec<_> = frame.newest_output.iter().filter(is_above).collect();
        // In the frame of the scroll too: nothing else is named on the way.
        if !frame.follows_end || scrolled {
            self.named = None;
            return None;
        }
        let now = ui.input(|input| input.time);
        let stays = self.named.filter(|(command, since)| {
            now - since < STAYS && above.iter().any(|one| one.command == *command)
        });
        self.named = stays.or_else(|| {
            let new = above.iter().filter(|one| one.is_new);
            let last = new.max_by_key(|one| one.count)?.command;
            let same = self.named.filter(|(command, _)| *command == last);
            same.or(Some((last, now)))
        });
        let command = self.named.map(|(command, _)| command)?;
        if let Some(seen) = self.seen.get_mut(&command) {
            seen.told = true;
        }
        Some(command)
    }
}
