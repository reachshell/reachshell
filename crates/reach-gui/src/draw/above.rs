//! Output that arrives above the rows in sight while the view follows its end: a
//! line below the rows names the command it is from, so that nothing an older
//! command writes goes unmentioned.
//!
//! The model says where the newest output of each command is, and the window which
//! rows were in sight. Output that was in sight once is not named any more, nor is
//! any that was there when the person scrolled.

use std::collections::HashMap;

use egui::Ui;
use reach_app::{Frame, NewestOutput, RowId};

/// How long the line names one command at the least, in seconds, unless it stops
/// being true: a helper chooses when its commands write.
const STAYS: f64 = 3.0;

/// What the window keeps for it from frame to frame.
#[derive(Clone, Default)]
pub(super) struct Above {
    /// For the commands the model tells of, up to which output there is nothing to
    /// point to.
    done: HashMap<u64, u64>,
    /// The command that is named, and since when.
    named: Option<(u64, f64)>,
}

impl Above {
    /// The command to name after a frame with these rows in sight.
    pub(super) fn name(
        &mut self,
        ui: &Ui,
        frame: &Frame,
        in_sight: &[RowId],
        scrolled: bool,
    ) -> Option<u64> {
        let newest = &frame.newest_output;
        let is_done = |one: &NewestOutput| {
            let before = self.done.get(&one.command);
            let is_done = before.is_some_and(|count| *count >= one.count);
            is_done || scrolled || frame.follows_end && in_sight.contains(&one.row)
        };
        let (done, above): (Vec<NewestOutput>, Vec<NewestOutput>) =
            newest.iter().copied().partition(is_done);
        self.done = done.iter().map(|one| (one.command, one.count)).collect();
        if !frame.follows_end {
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
        self.named.map(|(command, _)| command)
    }
}
