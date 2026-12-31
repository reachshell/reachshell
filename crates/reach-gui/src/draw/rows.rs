//! The rows of the live view: what the helper does, and the way through it.
//!
//! The model says which rows there are, whether the view follows its end, and which
//! row stands at the top if not. The window says how far the person scrolled. It
//! never scrolls by itself, and tells of one scroll for each frame at the most:
//! the second of two could go past rows that no frame has contained.
//!
//! Rows are as high as their text is in this width. Nobody has to know how high
//! those are that nobody sees: places are counted in rows, and only what is in
//! sight, or passed by a scroll, is laid out.
//!
//! What stands in front of a row is drawn here and by nothing else. A row of
//! foreign text has a ground of its own beside it that begins at the left edge,
//! also where no sign is on it. A sentence of the program begins at that edge
//! itself, where no foreign text can be.

use std::ops::Range;
use std::sync::Arc;

use egui::accesskit::Role;
use egui::{Context, Event, EventFilter, Galley, Id, Key, Rect, Sense, Ui, UiBuilder, WidgetInfo};
use reach_app::{
    Action, FRAME_ROWS, Frame, Language, Row, RowId, RowText, Screen, Shown, Text, fill,
};

use super::above::Above;
use super::look::{self, GAP, Tone};
use super::{Pen, foreign, foreign_lines, toned};

/// The ground beside foreign text, and the space behind it.
const MARGIN: f32 = 30.0;
const BEHIND_MARGIN: f32 = 8.0;
/// The bar at the right that shows the place and can be dragged.
const BAR: f32 = 10.0;
const LEAST_HANDLE: f32 = 24.0;
/// Above and below a sentence of the program, and above the one that begins an
/// entry.
const AROUND_SENTENCE: f32 = 2.0;
const ABOVE_ENTRY: f32 = 8.0;

/// Which rows are in sight if each is this high and the view begins so far down.
/// Never more than a frame has.
pub(crate) fn visible_rows(
    total: usize,
    scroll: f32,
    height: f32,
    row_height: f32,
) -> Range<usize> {
    let row_height = row_height.max(1.0);
    // A cast ends at the bounds of the type; what is no number is 0.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a place among the rows"
    )]
    let row = |at: f32| at.max(0.0) as usize;
    let first = row((scroll / row_height).floor()).min(total);
    let end = row(((scroll + height) / row_height).ceil()).saturating_add(1);
    first..end.clamp(first, total.min(first.saturating_add(FRAME_ROWS)))
}

/// Gets the frame to draw: with the rows in sight, and a page around them for the
/// person to scroll. Which those are is only known once there is a frame, so this
/// may ask twice.
pub(crate) fn take(ctx: &Context, mut ask: impl FnMut(Range<usize>) -> Frame) -> Frame {
    let mut kept = Kept::load(ctx);
    let mut frame = ask(kept.asks.clone());
    if !matches!(frame.screen, Screen::Live(_)) {
        // The next session has rows of its own.
        kept = Kept::default();
    }
    let wanted = kept.wants(ctx, &frame);
    let has = had(&frame);
    if wanted.start < has.start || wanted.end > has.end {
        frame = ask(wanted.clone());
    }
    kept.asks = wanted;
    kept.store(ctx);
    frame
}

/// The places of the rows that a frame has.
fn had(frame: &Frame) -> Range<usize> {
    frame.first_row..frame.first_row.saturating_add(frame.rows.len())
}

/// Where the person wants to go at once.
#[derive(Clone, Copy)]
enum Jump {
    /// To this row, and to this part of its height.
    Row(usize, f32),
    End,
}

/// What the window keeps from frame to frame.
#[derive(Clone, Default)]
struct Kept {
    /// The rows to ask for first.
    asks: Range<usize>,
    /// How much of the row at the top is above the view. The model knows rows only.
    above: Option<(RowId, f32)>,
    /// A jump to rows that the frame it was made in did not have.
    jump: Option<Jump>,
    /// Whether the last press of the pointer began on the rows.
    pressed: bool,
    /// The handle of the bar as it was drawn, how many rows are above the view at
    /// the end of its way, and where the person holds it.
    handle: Option<Rect>,
    most_above: f64,
    held_at: f32,
    /// What there is to say of output above the view.
    output: Above,
}

impl Kept {
    fn place() -> Id {
        Id::unique("reachshell rows, kept")
    }

    fn load(ctx: &Context) -> Self {
        ctx.data(|data| data.get_temp(Self::place()))
            .unwrap_or_default()
    }

    fn store(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Self::place(), self));
    }

    fn wants(&self, ctx: &Context, frame: &Frame) -> Range<usize> {
        // Of the whole window: more than the view has, whatever stands above it.
        let page = ctx.content_rect().height();
        let line = ctx.fonts_mut(|fonts| fonts.row_height(&look::code_font()));
        #[expect(clippy::cast_precision_loss, reason = "a page is asked for around it")]
        let to = |row: usize| row as f32 * line;
        let place = match self.jump {
            Some(Jump::Row(row, _)) => to(row.min(frame.total_rows)),
            Some(Jump::End) => to(frame.total_rows) - page,
            None if frame.follows_end => to(frame.total_rows) - page,
            None => to(frame.top.unwrap_or_default()),
        };
        // For a window of thousands of points a frame has less than three pages.
        let spare = ((to(FRAME_ROWS - 2) - page) / 2.0).clamp(0.0, page);
        visible_rows(frame.total_rows, place - spare, page + 2.0 * spare, line)
    }
}

/// Where the view begins: at which row, and how much of that one is above it.
#[derive(Clone, Copy)]
struct Place {
    row: usize,
    above: f32,
    /// Whether the last row there is ends in sight.
    at_end: bool,
}

impl Place {
    /// Whether nothing is above the view.
    fn is_begin(&self) -> bool {
        self.row == 0 && self.above <= 0.0
    }
}

/// What the person did to scroll.
#[derive(Clone, Copy)]
enum Go {
    /// Down by so much, or up.
    By(f32),
    To(Jump),
}

/// The rows of a frame, laid out for this width.
struct Sheet<'a> {
    frame: &'a Frame,
    has: Range<usize>,
    /// Of the view, without the bar.
    area: Rect,
}

impl Sheet<'_> {
    fn row(&self, row: usize) -> Option<&Row> {
        let at = row.checked_sub(self.frame.first_row)?;
        self.frame.rows.get(at)
    }

    fn text_width(&self) -> f32 {
        self.area.width() - MARGIN - BEHIND_MARGIN
    }

    fn lines(&self, ui: &Ui, text: &Shown) -> Arc<Galley> {
        foreign_lines(ui, text, self.text_width())
    }

    /// How high a row is. A row that the frame does not have has no height.
    fn height(&self, ui: &Ui, row: usize) -> f32 {
        match self.row(row).map(|row| &row.text) {
            None => 0.0,
            Some(RowText::Foreign(text)) => self.lines(ui, text).size().y,
            Some(RowText::Program((text, values))) => {
                let words = fill(&(*text, values.clone()), self.frame.language);
                let height = tone(*text).height(ui, &words, self.area.width());
                height + above(*text) + AROUND_SENTENCE
            }
        }
    }

    /// With the last row at the bottom, or the first at the top if all fit.
    fn end(&self, ui: &Ui) -> Place {
        let at_end = self.has.end == self.frame.total_rows;
        let mut room = self.area.height();
        for row in self.has.clone().rev() {
            room -= self.height(ui, row);
            if room <= 0.0 {
                let above = -room;
                return Place { row, above, at_end };
            }
        }
        Place {
            row: self.has.start,
            above: 0.0,
            at_end,
        }
    }

    /// So far down from this row. As far as the frame has rows: it has a page more
    /// than is in sight at both ends.
    fn from(&self, ui: &Ui, row: usize, down: f32) -> Place {
        let mut row = row.clamp(self.has.start, self.has.end.saturating_sub(1));
        let mut above = down;
        while above < 0.0 && row > self.has.start {
            row -= 1;
            above += self.height(ui, row);
        }
        above = above.max(0.0);
        while row + 1 < self.has.end {
            let height = self.height(ui, row);
            if above < height {
                break;
            }
            above -= height;
            row += 1;
        }
        let mut below = -above;
        let mut rows = row..self.has.end;
        while below <= self.area.height()
            && let Some(row) = rows.next()
        {
            below += self.height(ui, row);
        }
        // Half a point is no row that is out of sight.
        let ends = rows.is_empty() && below <= self.area.height() + 0.5;
        Place {
            row,
            above,
            at_end: ends && self.has.end == self.frame.total_rows,
        }
    }
}

/// Draws the rows in what is left of `ui`, and takes what scrolls them. Gives the
/// command to name whose output arrived above them.
pub(super) fn rows(ui: &mut Ui, pen: &mut Pen<'_>) -> Option<u64> {
    let frame = pen.frame;
    let ctx = ui.ctx().clone();
    let mut kept = Kept::load(&ctx);
    let view = ui.available_rect_before_wrap();
    if frame.rows.is_empty() || !view.is_positive() {
        kept.store(&ctx);
        return None;
    }
    let sheet = Sheet {
        frame,
        has: had(frame),
        area: view.with_max_x(view.right() - BAR - GAP),
    };
    ui.set_clip_rect(view.intersect(ui.clip_rect()));

    let go = scrolled_by(ui, view, &mut kept, frame.language);
    let (place, scrolled) = go_to(ui, &sheet, &mut kept, go);
    let mut in_sight = Vec::new();
    let mut y = view.top() - place.above;
    for at in place.row..sheet.has.end {
        if y >= view.bottom() {
            break;
        }
        let height = sheet.height(ui, at);
        if let Some(row) = sheet.row(at) {
            let area = sheet.area;
            let rect = Rect::from_x_y_ranges(area.x_range(), y..=y + height);
            draw(ui, &sheet, row, rect, pen);
            // Of the row at the top only its last line has to be there, by half.
            if rect.bottom() - view.top() >= foreign_line(ui) / 2.0 {
                in_sight.push(row.id);
            }
        }
        y += height;
    }
    (kept.handle, kept.most_above) = draw_bar(ui, view, &sheet, place);
    if scrolled {
        let top = sheet.row(place.row).map(|row| row.id);
        kept.above = top.map(|id| (id, place.above));
        let at_end = place.at_end;
        pen.out.push(Action::Scrolled { at_end, top });
    }
    // A wheel that turns on at the end goes nowhere.
    let went = scrolled && !(frame.follows_end && place.at_end);
    let named = kept.output.name(ui, frame, &in_sight, went);
    kept.store(&ctx);
    named
}

/// Where the view begins now, and whether the person brought it there.
fn go_to(ui: &Ui, sheet: &Sheet<'_>, kept: &mut Kept, go: Option<Go>) -> (Place, bool) {
    let frame = sheet.frame;
    let place_of = |jump: Jump| match jump {
        Jump::End => (sheet.has.end == frame.total_rows).then(|| sheet.end(ui)),
        Jump::Row(row, part) => {
            let row = row.min(frame.total_rows.saturating_sub(1));
            let has = sheet.has.contains(&row);
            has.then(|| {
                let above = part * sheet.height(ui, row);
                end_at_most(ui, sheet, sheet.from(ui, row, above))
            })
        }
    };
    // Of the frame before. What this frame has not either is given up.
    let mut place = kept.jump.take().and_then(place_of);
    let mut scrolled = place.is_some();
    if let Some(Go::To(jump)) = go {
        if let Some(there) = place_of(jump) {
            place = Some(there);
            scrolled = true;
        } else {
            kept.jump = Some(jump);
            ui.ctx().request_repaint();
        }
    }
    let mut place = place.unwrap_or_else(|| match frame.top {
        Some(top) if !frame.follows_end => {
            let above = kept
                .above
                .filter(|(id, _)| sheet.row(top).is_some_and(|row| row.id == *id))
                // In another width the row is less high than it was.
                .map_or(0.0, |(_, above)| above.min(sheet.height(ui, top)));
            sheet.from(ui, top, above)
        }
        _ => sheet.end(ui),
    });
    if let Some(Go::By(down)) = go {
        let there = sheet.from(ui, place.row, place.above + down);
        let end = sheet.end(ui);
        place = if down < 0.0 && !end.is_begin() {
            // Up is never the end, however little it is, or a slow hand would not
            // get away from it.
            Place {
                at_end: false,
                ..there
            }
        } else {
            end_at_most(ui, sheet, there)
        };
        scrolled = true;
    }
    (place, scrolled)
}

/// A person scrolls to the end and not past it. By itself a view never moves to
/// it, so this is for a scroll only.
fn end_at_most(ui: &Ui, sheet: &Sheet<'_>, place: Place) -> Place {
    if place.at_end { sheet.end(ui) } else { place }
}

/// What the person did in this frame to scroll, put together.
fn scrolled_by(ui: &Ui, view: Rect, kept: &mut Kept, language: Language) -> Option<Go> {
    let id = Id::unique("reachshell rows");
    let rows = ui.interact(view, id, Sense::click());
    let name = Text::RowsOfSession.in_language(language);
    rows.widget_info(|| WidgetInfo::labeled(Role::ScrollView, true, name));
    let bar = view.with_min_x(view.right() - BAR);
    let bar = ui.interact(bar, id.with("bar"), Sense::CLICK | Sense::DRAG);

    let keys = if rows.has_focus() && !rows.gained_focus() {
        keys(ui, view.height())
    } else {
        None
    };
    // The text of a row lies above this and takes the click itself.
    let (pressed, released, at) = ui.input(|input| {
        let pointer = &input.pointer;
        let changed = (pointer.primary_pressed(), pointer.primary_released());
        (changed.0, changed.1, pointer.interact_pos())
    });
    if pressed {
        kept.pressed = at.is_some_and(|at| view.contains(at));
    }
    // At its end too: the toolkit takes the focus away for a click on another widget.
    if kept.pressed && (pressed || released) {
        rows.request_focus();
    }
    if rows.has_focus() {
        // The arrows would go to the next control instead.
        let filter = EventFilter {
            vertical_arrows: true,
            ..EventFilter::default()
        };
        ui.memory_mut(|memory| memory.set_focus_lock_filter(id, filter));
        look::focus_line(ui, view);
    }

    let dragged = dragged(ui, &bar, view, kept).map(Go::To);
    let turned = if ui.rect_contains_pointer(view) {
        ui.input(|input| -input.smooth_scroll_delta().y)
    } else {
        0.0
    };
    let turned = (turned != 0.0).then_some(Go::By(turned));
    match (dragged.or(keys), turned) {
        (Some(Go::By(one)), Some(Go::By(other))) => Some(Go::By(one + other)),
        (go, turned) => go.or(turned),
    }
}

/// What the keys scroll. They do nothing else.
fn keys(ui: &Ui, page: f32) -> Option<Go> {
    let line = foreign_line(ui);
    let mut go = None;
    ui.input(|input| {
        for event in &input.events {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if modifiers.any() {
                continue;
            }
            let by = match key {
                Key::Home => {
                    go = Some(Go::To(Jump::Row(0, 0.0)));
                    continue;
                }
                Key::End => {
                    go = Some(Go::To(Jump::End));
                    continue;
                }
                Key::PageUp => line - page,
                Key::PageDown => page - line,
                Key::ArrowUp => -line,
                Key::ArrowDown => line,
                _ => continue,
            };
            go = Some(match go {
                Some(Go::By(before)) => Go::By(before + by),
                Some(jump) => jump,
                None => Go::By(by),
            });
        }
    });
    go
}

fn foreign_line(ui: &Ui) -> f32 {
    ui.fonts_mut(|fonts| fonts.row_height(&look::code_font()))
}

/// Where the handle of the bar was brought to in this frame.
fn dragged(ui: &Ui, bar: &egui::Response, view: Rect, kept: &mut Kept) -> Option<Jump> {
    let handle = kept.handle?;
    if !bar.is_pointer_button_down_on() {
        return None;
    }
    let (at, pressed, moved) = ui.input(|input| {
        let pointer = &input.pointer;
        (
            pointer.interact_pos(),
            pointer.primary_pressed(),
            pointer.delta().y != 0.0,
        )
    });
    let at = at?.y;
    if pressed {
        let on_handle = handle.y_range().contains(at);
        kept.held_at = if on_handle {
            at - handle.top()
        } else {
            handle.height() / 2.0
        };
        if on_handle {
            return None;
        }
    } else if !moved {
        return None;
    }
    let way = view.height() - handle.height();
    let part = (at - kept.held_at - view.top()) / way;
    if part >= 1.0 {
        return Some(Jump::End);
    }
    let above = f64::from(part.max(0.0)) * kept.most_above;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a place among the rows"
    )]
    let jump = Jump::Row(above as usize, above.fract() as f32);
    Some(jump)
}

/// How many rows are above the view, with the part of the one that is cut.
fn rows_above(ui: &Ui, sheet: &Sheet<'_>, place: Place) -> f64 {
    let high = sheet.height(ui, place.row).max(1.0);
    #[expect(clippy::cast_precision_loss, reason = "a place in a bar")]
    let row = place.row as f64;
    row + f64::from(place.above / high)
}

/// Draws the bar if something is out of sight. Gives its handle, and how many rows
/// are above the view at the end of its way.
fn draw_bar(ui: &Ui, view: Rect, sheet: &Sheet<'_>, place: Place) -> (Option<Rect>, f64) {
    if place.at_end && place.is_begin() {
        return (None, 0.0);
    }
    let bar = view.with_min_x(view.right() - BAR);
    #[expect(clippy::cast_precision_loss, reason = "a place in a bar")]
    let total = sheet.frame.total_rows as f64;
    let shown = f64::from(view.height() / foreign_line(ui));
    let end = sheet.end(ui);
    // Far from the end nobody knows how high its rows are.
    let most_above = if end.at_end {
        rows_above(ui, sheet, end)
    } else {
        (total - shown).max(1.0)
    };
    let part = if place.at_end {
        1.0
    } else {
        (rows_above(ui, sheet, place) / most_above.max(f64::EPSILON)).clamp(0.0, 1.0)
    };
    #[expect(clippy::cast_possible_truncation, reason = "a part of 1")]
    let [part, shown] = [part, (shown / total).min(1.0)].map(|part| part as f32);
    let height = (view.height() * shown).max(LEAST_HANDLE);
    // Not a `clamp`, which panics in a view with no room for the least of it.
    let height = height.min(view.height() / 2.0);
    let top = view.top() + (view.height() - height) * part;
    let handle = Rect::from_x_y_ranges(bar.x_range(), top..=top + height);
    look::scroll_bar(ui, bar, handle);
    (Some(handle), most_above)
}

fn draw(ui: &mut Ui, sheet: &Sheet<'_>, row: &Row, rect: Rect, pen: &Pen<'_>) {
    // By which row it is: what a person selected stays with its row.
    let scope = Id::unique(("reachshell row", row.id));
    let mut place = |rect: Rect| {
        let clip = ui.clip_rect();
        let mut place = ui.new_child(UiBuilder::new().scope_id(scope).max_rect(rect));
        place.set_clip_rect(clip);
        place
    };
    match &row.text {
        RowText::Program(filled) => {
            let rect = rect.with_min_y(rect.top() + above(filled.0));
            toned(&mut place(rect), filled, pen.language(), tone(filled.0));
        }
        RowText::Foreign(text) => {
            let left = rect.left() + MARGIN;
            let mut place = place(rect.with_min_x(left + BEHIND_MARGIN));
            let ground = rect.with_max_x(left);
            let lines = sheet.lines(&place, text);
            look::margin(&mut place, ground, &lines, row.margin, row.of);
            foreign(&mut place, text);
        }
    }
}

/// Whether a sentence begins an entry.
fn begins(text: Text) -> bool {
    matches!(
        text,
        Text::CommandHead
            | Text::FileFromThisComputer
            | Text::FileToThisComputer
            | Text::FileToThisComputerMayReplace
            | Text::InfoAsked
    )
}

fn tone(text: Text) -> Tone {
    if begins(text) {
        Tone::Strong
    } else {
        Tone::Plain
    }
}

fn above(text: Text) -> f32 {
    // The size of a long command is said before it.
    if begins(text) || text == Text::LongCommandAhead {
        ABOVE_ENTRY
    } else {
        AROUND_SENTENCE
    }
}
