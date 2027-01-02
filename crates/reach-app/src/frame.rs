//! What the window draws of the model at one moment.

use std::ops::Range;

use crate::screen::title;
use crate::{App, Language, NewestOutput, Offer, Row, Screen, Text};

/// How many rows of the live view or the work view one [`Frame`] has at most, whatever was asked
/// for: they are copied while everything else waits for the model.
pub const FRAME_ROWS: usize = 512;

/// What one frame draws: a copy, so that the window holds up nothing while it
/// draws, however long that takes.
///
/// `Debug` leaves out the invite and the digits that were typed.
#[derive(Clone, Debug)]
pub struct Frame {
    /// The screen.
    pub screen: Screen,
    /// Its controls, in reading order.
    pub offers: Vec<Offer>,
    /// The language of its sentences.
    pub language: Language,
    /// The title of the window.
    pub title: Text,
    /// What to report as drawn with [`Driver::drawn`](crate::Driver::drawn).
    pub revision: u64,
    /// Rows of the live view or the work view; none on any other screen.
    pub rows: Vec<Row>,
    /// The place of the first of them.
    pub first_row: usize,
    /// How many rows that view shows.
    pub total_rows: usize,
    /// Whether the window keeps the last row in sight.
    pub follows_end: bool,
    /// The place of the row to keep at the top while it does not.
    pub top: Option<usize>,
    /// The newest output of the commands that run or ended just now, also of those
    /// whose rows are not in this frame.
    pub newest_output: Vec<NewestOutput>,
}

impl Frame {
    pub(crate) fn of(app: &App, rows: Range<usize>) -> Self {
        let view = app.view();
        let total_rows = view.map_or(0, crate::View::rows);
        let first_row = rows.start.min(total_rows);
        let end = rows
            .end
            .min(total_rows)
            .min(first_row.saturating_add(FRAME_ROWS));
        Self {
            screen: app.screen().clone(),
            offers: app.offers(),
            language: app.language(),
            title: title(app.screen()),
            revision: app.revision(),
            rows: view.map_or_else(Vec::new, |view| view.copy_rows(first_row..end)),
            first_row,
            total_rows,
            follows_end: view.is_none_or(crate::View::follows_end),
            top: view.and_then(crate::View::top),
            newest_output: view.map_or_else(Vec::new, crate::View::newest_output),
        }
    }
}
