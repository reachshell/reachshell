//! The live view: what the helper does, as rows, and how much of it is kept.
//!
//! A row is either a sentence of the program or a line of foreign text, never
//! both, and its margin says which. The text of a command is always whole;
//! output has a bound, and what is over it is counted and said. An entry that
//! has ended goes once too much is kept, the oldest first, and one that runs
//! never does.

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use reach_audit::{Exit, TransferResult};
use reach_host::HostEvent;
use reach_proto::exec::Shell;
use reach_proto::limits::{MAX_COMMAND_LEN, MAX_CONCURRENT_COMMANDS};
use reach_proto::transfer::{Direction, Failure};
use reach_text::{
    Begin, COMMAND_BYTE_COST, Kind, LineStep, OUTPUT_BYTE_COST, Piece, Shown, TEXT_FIXED_COST,
    Utf8, shown_line,
};

use crate::ended::may_have_left;
use crate::screen::Note;
use crate::{Filled, Text, Value};

/// Most bytes of one command's output, both streams together, that are shown:
/// the first ones. The rest is counted.
pub const OUTPUT_SHOWN: usize = 256 * 1024;

/// Most that the live view keeps, counted as [`View::kept_bytes`] does.
pub const VIEW_KEPT_BYTES: usize = 96 * 1024 * 1024;

/// What the place of a row counts for, beside its text.
pub const ROW_COST: usize = 4;

/// What an entry counts for, beside its text and the rows of that. The rows that
/// are sentences of the program are in it: they are made when they are drawn.
pub const ENTRY_COST: usize = 256;

/// Most characters of one row. The rest of a longer line is a row of its own.
pub const MAX_ROW_CHARS: usize = 1024;

/// A command text longer than this many bytes is announced as unusually long.
pub const LONG_COMMAND: usize = 4096;

/// Most that a byte of output counts for: itself, and one more row if the stream
/// changed before it.
pub const OUTPUT_KEPT_PER_BYTE: usize = OUTPUT_BYTE_COST + ROW_COST;

/// Most that the entry of one command counts for: the text, the rows that the
/// cut at [`MAX_ROW_CHARS`] adds to it, and the output.
const MOST_OF_ONE: usize = MAX_COMMAND_LEN * COMMAND_BYTE_COST
    + MAX_COMMAND_LEN * COMMAND_BYTE_COST / 256
    + OUTPUT_SHOWN * OUTPUT_KEPT_PER_BYTE
    + 2 * TEXT_FIXED_COST
    + ENTRY_COST;

/// What runs always fits, so only what has ended ever has to go. A transfer
/// takes the place of a command and counts for less.
const _: () = assert!(MAX_CONCURRENT_COMMANDS * MOST_OF_ONE <= VIEW_KEPT_BYTES);
const _: () = assert!(MOST_OF_ONE <= RowStart::MOST);
const _: () = assert!(size_of::<RowStart>() == ROW_COST);
const _: () = assert!(size_of::<Entry>() <= ENTRY_COST);

/// Most bytes of a text that are taken through the line step at once. The pieces
/// of a text take many times its size, and only memory would show the
/// difference: no test sees this one.
const STEP: usize = 4096;

/// How many entries are counted together, so that the place of a row is found
/// without a look at every entry.
const GROUP: u64 = 1024;

/// What the window draws in front of a row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Margin {
    /// `>`: a line of a command's text or of a path.
    Text,
    /// Blank: a line of standard output, a hash, or what the system said.
    Output,
    /// `!`: a line of standard error.
    Error,
    /// `+`: the rest of a line that is too long for one row.
    Rest,
    /// `^`: what follows a carriage return that no newline follows.
    Return,
    /// None. Exactly the rows that are a sentence of the program have it.
    Program,
}

/// One row of the live view.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// What stands in front of it.
    pub margin: Margin,
    /// What it is a row of: [`Margin::Text`], [`Margin::Output`],
    /// [`Margin::Error`] or [`Margin::Program`]. The same as the margin, except
    /// where that is [`Margin::Rest`] or [`Margin::Return`]: there it tells
    /// standard error, and output from the text of the command above it.
    pub of: Margin,
    /// What it says.
    pub text: RowText,
}

/// What a row says.
#[derive(Clone, Debug, PartialEq)]
pub enum RowText {
    /// Text of foreign origin.
    Foreign(Shown),
    /// A sentence of the program.
    Program(Filled),
}

/// Where a row begins in the text of its entry, and its margins, in the four
/// bytes that [`ROW_COST`] says.
#[derive(Clone, Copy)]
struct RowStart(u32);

impl RowStart {
    const OFFSET_BITS: u32 = 26;
    const MOST: usize = (1 << Self::OFFSET_BITS) - 1;
    /// In the order of [`Margin`].
    const MARGINS: [Margin; 5] = [
        Margin::Text,
        Margin::Output,
        Margin::Error,
        Margin::Rest,
        Margin::Return,
    ];

    fn new(margin: Margin, of: Margin, at: usize) -> Self {
        // The host core lets no text through that is near this.
        let at = u32::try_from(at.min(Self::MOST)).unwrap_or(u32::MAX >> 6);
        Self((margin as u32) << 29 | (of as u32) << Self::OFFSET_BITS | at)
    }

    fn at(self) -> usize {
        usize::try_from(self.0).unwrap_or(usize::MAX) & Self::MOST
    }

    fn margins(self) -> (Margin, Margin) {
        let margin = |bits: u32| {
            let of = usize::try_from(bits & 7).ok();
            of.and_then(|of| Self::MARGINS.get(of).copied())
                .unwrap_or(Margin::Output)
        };
        (margin(self.0 >> 29), margin(self.0 >> Self::OFFSET_BITS))
    }
}

/// The foreign text of an entry in one buffer, and where each row of it begins.
#[derive(Default)]
struct Body {
    text: Shown,
    rows: Vec<RowStart>,
    /// Characters of the last row.
    in_row: usize,
}

impl Body {
    fn begin(&mut self, margin: Margin, of: Margin) {
        self.rows.push(RowStart::new(margin, of, self.text.len()));
        self.in_row = 0;
    }

    /// Goes on in the last row, and in as many more as it takes.
    fn run(&mut self, run: &Shown, of: Margin) {
        let mut from = 0;
        while let Some(rest) = run.as_str().get(from..).filter(|rest| !rest.is_empty()) {
            let room = MAX_ROW_CHARS.saturating_sub(self.in_row);
            if room == 0 {
                self.begin(Margin::Rest, of);
                continue;
            }
            let (chars, bytes) = match rest.char_indices().nth(room) {
                Some((at, _)) => (room, at),
                None => (rest.chars().count(), rest.len()),
            };
            // Consecutive parts of one line, so exactly these bytes are added.
            self.text.push(&run.part(from..from + bytes));
            self.in_row += chars;
            from += bytes;
        }
    }

    fn take(&mut self, pieces: &mut Vec<Piece>, of: Margin) {
        for piece in pieces.drain(..) {
            match piece {
                Piece::Begin(Begin::Line) => self.begin(of, of),
                Piece::Begin(Begin::Return) => self.begin(Margin::Return, of),
                Piece::Run(run) => self.run(&run, of),
            }
        }
    }

    /// Adds more of the text that `step` is of.
    fn text(&mut self, step: &mut LineStep, text: &str, of: Margin) {
        let mut pieces = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let (now, later) = rest.split_at(rest.floor_char_boundary(STEP));
            step.push(now, &mut pieces);
            self.take(&mut pieces, of);
            rest = later;
        }
    }

    /// Adds what is left once the text of `step` is over.
    fn finish(&mut self, step: &mut LineStep, of: Margin) {
        let mut pieces = Vec::new();
        step.finish(&mut pieces);
        self.take(&mut pieces, of);
    }

    /// Adds a whole text.
    fn whole(&mut self, kind: Kind, text: &str, of: Margin) {
        let mut step = LineStep::new(kind);
        self.text(&mut step, text, of);
        self.finish(&mut step, of);
    }

    /// Adds a line that was made elsewhere.
    fn line(&mut self, line: &Shown, of: Margin) {
        self.begin(of, of);
        self.run(line, of);
    }

    /// Gives back the room to grow, once nothing is added any more. No test can
    /// see it.
    fn close(&mut self) {
        self.text = self.text.clone();
        self.rows.shrink_to_fit();
    }

    fn cost(&self) -> usize {
        self.text.len() + ROW_COST * self.rows.len()
    }

    /// The bytes of the text that are a row.
    fn bytes(&self, row: usize) -> Range<usize> {
        let start = |row: usize| self.rows.get(row).map(|start| start.at());
        start(row).unwrap_or(self.text.len())..start(row + 1).unwrap_or(self.text.len())
    }

    fn row(&self, row: usize) -> Option<Row> {
        let (margin, of) = self.rows.get(row)?.margins();
        // Not the part itself: a mark that was cut from its character is a sign
        // here, as at the start of a wrapped line in terminal mode.
        let mut text = Shown::new();
        text.push(&self.text.part(self.bytes(row)));
        Some(Row {
            margin,
            of,
            text: RowText::Foreign(text),
        })
    }
}

/// Goes over rows in their order and copies those of a range.
struct Walk {
    /// Rows still to be passed over.
    skip: usize,
    /// Rows still to be copied.
    left: usize,
    rows: Vec<Row>,
}

impl Walk {
    fn program(&mut self, filled: impl FnOnce() -> Filled) {
        if self.skip > 0 {
            self.skip -= 1;
        } else if self.left > 0 {
            self.left -= 1;
            self.rows.push(Row {
                margin: Margin::Program,
                of: Margin::Program,
                text: RowText::Program(filled()),
            });
        }
    }

    fn body(&mut self, body: &Body, rows: Range<usize>) {
        let passed = self.skip.min(rows.len());
        self.skip -= passed;
        let copied = self.left.min(rows.len() - passed);
        self.left -= copied;
        let from = rows.start + passed;
        self.rows
            .extend((from..from + copied).filter_map(|row| body.row(row)));
    }
}

/// The output of a command that runs, on its way to rows.
#[derive(Default)]
struct Reader {
    stdout: Utf8,
    stderr: Utf8,
    /// The text that was written to last, and whether it is standard error. A
    /// change of the stream begins another one.
    step: Option<(bool, LineStep)>,
}

impl Reader {
    fn decoder(&mut self, stderr: bool) -> &mut Utf8 {
        if stderr {
            &mut self.stderr
        } else {
            &mut self.stdout
        }
    }

    fn write(&mut self, body: &mut Body, stderr: bool, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.step.as_ref().is_some_and(|(last, _)| *last != stderr) {
            self.end_step(body);
        }
        let (_, step) = self
            .step
            .get_or_insert_with(|| (stderr, LineStep::new(Kind::Output)));
        body.text(step, text, stream(stderr));
    }

    fn end_step(&mut self, body: &mut Body) {
        if let Some((stderr, mut step)) = self.step.take() {
            body.finish(&mut step, stream(stderr));
        }
    }

    /// Nothing more is shown: a character whose rest did not come is a sign.
    fn finish(&mut self, body: &mut Body) {
        for stderr in [false, true] {
            let rest = self.decoder(stderr).finish();
            self.write(body, stderr, rest);
        }
        self.end_step(body);
    }
}

fn stream(stderr: bool) -> Margin {
    if stderr {
        Margin::Error
    } else {
        Margin::Output
    }
}

struct Command {
    shell: Shell,
    /// Bytes and lines of its text.
    bytes: usize,
    lines: usize,
    /// How many rows of the body are its text. The others are output.
    text_rows: usize,
    /// Bytes of its output that are shown, that are over the bound, and that the
    /// host core left out.
    shown: usize,
    hidden: u64,
    missing: u64,
    began: Instant,
    reader: Reader,
    /// How it ended, and after how long.
    end: Option<(Exit, Duration)>,
}

impl Command {
    fn new(shell: Shell, text: &str, now: Instant, body: &mut Body) -> Self {
        body.whole(Kind::CommandText, text, Margin::Text);
        Self {
            shell,
            bytes: text.len(),
            lines: text.lines().count(),
            text_rows: body.rows.len(),
            shown: 0,
            hidden: 0,
            missing: 0,
            began: now,
            reader: Reader::default(),
            end: None,
        }
    }

    fn output(&mut self, body: &mut Body, stderr: bool, bytes: &[u8]) {
        let room = OUTPUT_SHOWN.saturating_sub(self.shown).min(bytes.len());
        let text = self
            .reader
            .decoder(stderr)
            .decode(bytes.get(..room).unwrap_or_default());
        self.shown += room;
        self.reader.write(body, stderr, &text);
        if bytes.len() > room {
            if self.hidden == 0 {
                self.reader.finish(body);
            }
            self.hidden = self.hidden.saturating_add(count(bytes.len() - room));
        }
    }

    fn finish(&mut self, body: &mut Body, exit: Exit, now: Instant) {
        self.reader.finish(body);
        self.end = Some((exit, now.saturating_duration_since(self.began)));
    }

    fn walk(&self, seq: u64, body: &Body, now: Instant, to: &mut Walk) {
        let long = self.bytes > LONG_COMMAND;
        let size = || {
            [
                ("bytes", Value::Count(count(self.bytes))),
                ("lines", Value::Count(count(self.lines))),
            ]
        };
        let n = |text, n| (text, vec![("n", Value::Count(n))]);
        let number = ("n", Value::Number(seq));
        if long {
            to.program(|| (Text::LongCommandAhead, size().into()));
        }
        to.program(|| {
            let shell = ("shell", Value::Shell(self.shell));
            (Text::CommandHead, vec![number.clone(), shell])
        });
        to.body(body, 0..self.text_rows);
        if long {
            to.program(|| {
                let values = std::iter::once(number.clone()).chain(size()).collect();
                (Text::LongCommandBehind, values)
            });
        }
        to.body(body, self.text_rows..body.rows.len());
        if self.hidden > 0 {
            to.program(|| (Text::OutputNotShown, Vec::new()));
        }
        let Some((exit, took)) = &self.end else {
            let passed = now.saturating_duration_since(self.began).as_secs();
            return to.program(|| n(Text::CommandRunning, passed));
        };
        if self.hidden > 0 {
            to.program(|| n(Text::OutputHidden, self.hidden));
        }
        if self.missing > 0 {
            to.program(|| n(Text::OutputMissing, self.missing));
        }
        to.program(|| match exit {
            Exit::Code(code) => {
                let code = ("code", Value::Code((*code).into()));
                let time = ("time", Value::Seconds(*took));
                (Text::CommandEnded, vec![code, time])
            }
            Exit::TimedOut => (Text::CommandTimedOut, Vec::new()),
            Exit::Killed => (Text::CommandStopped, Vec::new()),
        });
    }
}

struct Transfer {
    direction: Direction,
    /// Bytes of content the helper stated.
    size: u64,
    force: bool,
    /// How many rows of the body are its path. The one after is the hash.
    path_rows: usize,
    end: Option<TransferEnd>,
}

enum TransferEnd {
    /// With the bytes of content.
    Said(TransferResult, u64),
    /// The session was over first.
    Unsaid,
}

impl Transfer {
    fn finish(&mut self, body: &mut Body, result: &TransferResult, size: u64, sha256: &str) {
        // Of a failed one it is the hash of whatever part there was, which would
        // read as that of the file. The log has it.
        if !matches!(result, TransferResult::Failed(_)) {
            body.line(&shown_line(sha256), Margin::Output);
        }
        self.end = Some(TransferEnd::Said(result.clone(), size));
    }

    fn walk(&self, seq: u64, body: &Body, to: &mut Walk) {
        to.program(|| {
            let number = ("n", Value::Number(seq));
            let size = ("size", Value::Size(self.size));
            match (self.direction, self.force) {
                (Direction::FromHost, _) => (Text::FileFromThisComputer, vec![number]),
                (Direction::ToHost, false) => (Text::FileToThisComputer, vec![number, size]),
                (Direction::ToHost, true) => {
                    (Text::FileToThisComputerMayReplace, vec![number, size])
                }
            }
        });
        to.body(body, 0..self.path_rows);
        let Some(end) = &self.end else { return };
        to.program(|| match end {
            TransferEnd::Unsaid => (Text::FileEndNotSaid, Vec::new()),
            // Without the size: of a failed one it can be more than what left.
            TransferEnd::Said(TransferResult::Failed(failure), _) => (failed(*failure), Vec::new()),
            TransferEnd::Said(TransferResult::Replaced, _) => (Text::FileReplaced, Vec::new()),
            TransferEnd::Said(TransferResult::Done, size) => match self.direction {
                Direction::FromHost => (Text::FileSent, vec![("size", Value::Size(*size))]),
                Direction::ToHost => (Text::FileWritten, Vec::new()),
            },
        });
        let left = match end {
            TransferEnd::Unsaid => true,
            TransferEnd::Said(TransferResult::Failed(failure), size) => {
                may_have_left(*failure, *size)
            }
            TransferEnd::Said(TransferResult::Done | TransferResult::Replaced, _) => false,
        };
        if left && self.direction == Direction::FromHost {
            to.program(|| (Text::FileMayHaveLeft, Vec::new()));
        }
        to.body(body, self.path_rows..body.rows.len());
    }
}

fn failed(failure: Failure) -> Text {
    match failure {
        Failure::Exists => Text::FailedExists,
        Failure::NotFound => Text::FailedNotFound,
        Failure::NotAFile => Text::FailedNotAFile,
        Failure::IsADirectory => Text::FailedIsADirectory,
        Failure::TooLarge => Text::FailedTooLarge,
        Failure::NoParent => Text::FailedNoParent,
        Failure::Denied => Text::FailedDenied,
        Failure::NoSpace => Text::FailedNoSpace,
        Failure::Mismatch => Text::FailedMismatch,
        Failure::Overrun => Text::FailedOverrun,
        Failure::Stalled => Text::FailedStalled,
        Failure::Io => Text::FailedIo,
    }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

enum What {
    Command(Command),
    Transfer(Transfer),
    Info,
}

struct Entry {
    /// The number of the command or transfer.
    seq: u64,
    what: What,
    body: Body,
}

impl Entry {
    fn runs(&self) -> bool {
        match &self.what {
            What::Command(command) => command.end.is_none(),
            What::Transfer(transfer) => transfer.end.is_none(),
            What::Info => false,
        }
    }

    fn walk(&self, now: Instant, to: &mut Walk) {
        match &self.what {
            What::Command(command) => command.walk(self.seq, &self.body, now, to),
            What::Transfer(transfer) => transfer.walk(self.seq, &self.body, to),
            What::Info => to.program(|| (Text::InfoAsked, Vec::new())),
        }
    }

    fn rows(&self, now: Instant) -> usize {
        let mut walk = Walk {
            skip: usize::MAX,
            left: 0,
            rows: Vec::new(),
        };
        self.walk(now, &mut walk);
        usize::MAX - walk.skip
    }

    fn cost(&self) -> usize {
        ENTRY_COST + self.body.cost()
    }
}

/// The row that stays at the top of what the person reads while the view does not
/// follow its end.
struct Anchor {
    at: Place,
    /// Where that row is now. Kept with every change above it, so that a frame
    /// does not have to look for it.
    top: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Among the notes, which only ever get more behind them.
    Notes,
    /// The row that says how many entries were dropped.
    Dropped,
    /// In an entry. Its rows stay where they are in it, except the last one of a
    /// command that runs, which output pushes down.
    Entry { id: u64, last_of_running: bool },
}

/// The rows of a session, the oldest first.
///
/// An entry is a command, a transfer or a question about the computer, and all
/// its rows stand together, in the order in which the entries began.
pub struct View {
    /// What the host found when it started. Never dropped: the log has none of
    /// it.
    notes: Vec<(Text, Body)>,
    /// By a number of their own, which rises.
    entries: BTreeMap<u64, Entry>,
    next: u64,
    /// The entries that run. The host core bounds them.
    running: Vec<u64>,
    /// The rows of each [`GROUP`] of entries.
    groups: BTreeMap<u64, usize>,
    /// All rows, those of the notes and the one about dropped entries aside.
    entry_rows: usize,
    kept: usize,
    /// [`VIEW_KEPT_BYTES`]; less in a test.
    most_kept: usize,
    dropped: u64,
    now: Instant,
    /// None while the view follows its end.
    anchor: Option<Anchor>,
    /// Whether anything happened since the view stopped following.
    news: bool,
    /// Whether the session has ended.
    over: bool,
}

impl View {
    pub(crate) fn new(notes: &[Note], now: Instant) -> Self {
        let mut view = Self {
            notes: Vec::new(),
            entries: BTreeMap::new(),
            next: 0,
            running: Vec::new(),
            groups: BTreeMap::new(),
            entry_rows: 0,
            kept: 0,
            most_kept: VIEW_KEPT_BYTES,
            dropped: 0,
            now,
            anchor: None,
            news: false,
            over: false,
        };
        for note in notes {
            view.note(note);
        }
        view
    }

    /// How many rows there are now.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows_above_entries() + self.entry_rows
    }

    fn note_rows(&self) -> usize {
        self.notes.iter().map(|(_, body)| 1 + body.rows.len()).sum()
    }

    fn rows_above_entries(&self) -> usize {
        self.note_rows() + usize::from(self.dropped > 0)
    }

    /// A copy of these rows, or of those of them that there are.
    #[must_use]
    pub fn copy_rows(&self, rows: Range<usize>) -> Vec<Row> {
        let mut walk = Walk {
            skip: rows.start,
            left: rows.len(),
            rows: Vec::new(),
        };
        for (sentence, body) in &self.notes {
            walk.program(|| (*sentence, Vec::new()));
            walk.body(body, 0..body.rows.len());
        }
        if self.dropped > 0 {
            let n = ("n", Value::Count(self.dropped));
            walk.program(|| (Text::EarlierNotShown, vec![n]));
        }
        for (group, rows) in &self.groups {
            if walk.skip >= *rows {
                walk.skip -= rows;
                continue;
            }
            for (_, entry) in self.entries.range(group * GROUP..(group + 1) * GROUP) {
                if walk.left == 0 {
                    return walk.rows;
                }
                entry.walk(self.now, &mut walk);
            }
        }
        walk.rows
    }

    /// What is kept: the bytes of every text, [`ROW_COST`] for each row of it and
    /// [`ENTRY_COST`] for each entry. Never more than [`VIEW_KEPT_BYTES`].
    #[must_use]
    pub fn kept_bytes(&self) -> usize {
        self.kept
    }

    /// How many entries were dropped to keep to that.
    #[must_use]
    pub fn dropped_entries(&self) -> u64 {
        self.dropped
    }

    /// Whether the window keeps the last row in sight.
    #[must_use]
    pub fn follows_end(&self) -> bool {
        self.anchor.is_none()
    }

    /// The row to keep at the top of the window while the view stands still, by
    /// its place now; none while it follows the end.
    ///
    /// It is the row that was at the top when the person scrolled, wherever that
    /// is after rows came or went above it. If its entry was dropped, it is the
    /// row that says how many were.
    #[must_use]
    pub fn top(&self) -> Option<usize> {
        self.anchor.as_ref().map(|anchor| anchor.top)
    }

    /// Whether something happened below while the view stood still.
    pub(crate) fn has_news(&self) -> bool {
        self.news
    }

    /// The person scrolled: this row is at the top now, or none is as the end is
    /// in sight. Gives whether that changed anything.
    pub(crate) fn scrolled(&mut self, top: Option<usize>) -> bool {
        let before = (self.top(), self.news);
        self.anchor = top.map(|top| {
            let top = top.min(self.rows().saturating_sub(1));
            let at = self.place(top);
            Anchor { at, top }
        });
        self.news &= self.anchor.is_some();
        before != (self.top(), self.news)
    }

    /// What is at a row. A view without rows gets its first one where notes are.
    fn place(&self, row: usize) -> Place {
        let Some(mut row) = row.checked_sub(self.rows_above_entries()) else {
            return if row < self.note_rows() {
                Place::Notes
            } else {
                Place::Dropped
            };
        };
        for (group, rows) in &self.groups {
            if row >= *rows {
                row -= rows;
                continue;
            }
            for (&id, entry) in self.entries.range(group * GROUP..(group + 1) * GROUP) {
                let rows = entry.rows(self.now);
                if row < rows {
                    let command = matches!(entry.what, What::Command(_));
                    return Place::Entry {
                        id,
                        last_of_running: command && entry.runs() && row + 1 == rows,
                    };
                }
                row -= rows;
            }
        }
        Place::Notes
    }

    /// Something is new that the person may have to scroll to.
    fn happened(&mut self) {
        self.news = self.anchor.is_some();
    }

    pub(crate) fn set_time(&mut self, now: Instant) {
        self.now = now;
    }

    pub(crate) fn note(&mut self, note: &Note) {
        let mut body = Body::default();
        for (at, row) in note.rows.iter().enumerate() {
            // Two paths at most, and then what the system said.
            let of = if at < 2 { Margin::Text } else { Margin::Output };
            body.line(row, of);
        }
        body.close();
        self.kept += ENTRY_COST + body.cost();
        if let Some(anchor) = &mut self.anchor
            && anchor.at != Place::Notes
        {
            anchor.top += 1 + body.rows.len();
        }
        self.notes.push((note.sentence, body));
        self.make_room();
    }

    /// Takes what the host core said, if it is of a row.
    ///
    /// The host core says the begin of a command or transfer before anything else
    /// of it, and gives no number twice, so what is said of a number that does not
    /// run is of nothing that could be shown.
    pub(crate) fn event(&mut self, event: &HostEvent) {
        let now = self.now;
        match event {
            HostEvent::CommandStarted { seq, shell, text } => {
                let mut body = Body::default();
                let command = Command::new(*shell, text, now, &mut body);
                self.add(*seq, What::Command(command), body);
            }
            HostEvent::CommandOutput { seq, stderr, bytes } => {
                self.change(*seq, |what, body| match what {
                    What::Command(command) => command.output(body, *stderr, bytes),
                    What::Transfer(_) | What::Info => {}
                });
            }
            HostEvent::CommandFinished {
                seq,
                exit,
                output_skipped,
            } => self.change(*seq, |what, body| {
                if let What::Command(command) = what {
                    command.missing = *output_skipped;
                    command.finish(body, exit.clone(), now);
                }
            }),
            HostEvent::TransferStarted {
                seq,
                direction,
                path,
                size,
                force,
            } => {
                let mut body = Body::default();
                body.whole(Kind::Name, path, Margin::Text);
                let transfer = Transfer {
                    direction: *direction,
                    size: size.unwrap_or_default(),
                    force: *force,
                    path_rows: body.rows.len(),
                    end: None,
                };
                self.add(*seq, What::Transfer(transfer), body);
            }
            HostEvent::TransferFinished {
                seq,
                result,
                size,
                sha256,
            } => self.change(*seq, |what, body| {
                if let What::Transfer(transfer) = what {
                    transfer.finish(body, result, *size, sha256);
                }
            }),
            HostEvent::InfoSent { seq } => self.add(*seq, What::Info, Body::default()),
            HostEvent::SessionEnded { .. } => {
                self.over = true;
                self.end_all();
            }
            _ => {}
        }
    }

    fn add(&mut self, seq: u64, what: What, body: Body) {
        let entry = Entry { seq, what, body };
        let id = self.next;
        self.next += 1;
        if entry.runs() {
            self.running.push(id);
        }
        self.count(id, (0, 0), (entry.rows(self.now), entry.cost()));
        self.entries.insert(id, entry);
        self.happened();
        if self.over {
            // Its begin was on its way when everything was ended.
            self.end_all();
        }
        self.make_room();
    }

    /// Changes the entry that runs under this number, if there is one.
    fn change(&mut self, seq: u64, change: impl FnOnce(&mut What, &mut Body)) {
        let runs = |id: &&u64| self.entries.get(id).is_some_and(|entry| entry.seq == seq);
        if let Some(id) = self.running.iter().find(runs).copied() {
            self.change_entry(id, change);
        }
    }

    fn change_entry(&mut self, id: u64, change: impl FnOnce(&mut What, &mut Body)) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let before = (entry.rows(self.now), entry.cost());
        change(&mut entry.what, &mut entry.body);
        let ended = !entry.runs();
        if ended {
            entry.body.close();
            self.running.retain(|one| *one != id);
        }
        let after = (entry.rows(self.now), entry.cost());
        self.count(id, before, after);
        if ended || before != after {
            self.happened();
        }
        self.make_room();
    }

    /// The session is over, and everything it started with it.
    fn end_all(&mut self) {
        let now = self.now;
        for id in self.running.clone() {
            self.change_entry(id, |what, body| match what {
                What::Command(command) => command.finish(body, Exit::Killed, now),
                What::Transfer(transfer) => transfer.end = Some(TransferEnd::Unsaid),
                What::Info => {}
            });
        }
    }

    /// Counts the rows and the cost of an entry as they are now.
    fn count(&mut self, id: u64, before: (usize, usize), after: (usize, usize)) {
        let group = self.groups.entry(id / GROUP).or_default();
        *group = *group + after.0 - before.0;
        if *group == 0 {
            self.groups.remove(&(id / GROUP));
        }
        self.entry_rows = self.entry_rows + after.0 - before.0;
        self.kept = self.kept + after.1 - before.1;
        if let Some(anchor) = &mut self.anchor
            && let Place::Entry {
                id: anchored,
                last_of_running,
            } = anchor.at
            && (id < anchored || (id == anchored && last_of_running))
        {
            anchor.top = anchor.top + after.0 - before.0;
        }
    }

    /// Drops the oldest entries that have ended until what is kept is within its
    /// bound. What runs stays, and fits.
    fn make_room(&mut self) {
        while self.kept > self.most_kept {
            let ended = self.entries.iter().find(|(_, entry)| !entry.runs());
            let Some((&id, entry)) = ended else { return };
            let size = (entry.rows(self.now), entry.cost());
            self.entries.remove(&id);
            self.dropped = self.dropped.saturating_add(1);
            let said_at = self.note_rows();
            if let Some(anchor) = &mut self.anchor
                && let Place::Entry { id: anchored, .. } = anchor.at
            {
                if anchored == id {
                    *anchor = Anchor {
                        at: Place::Dropped,
                        top: said_at,
                    };
                } else if self.dropped == 1 {
                    // The row that says so is new above it.
                    anchor.top += 1;
                }
            }
            self.count(id, size, (0, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use reach_host::{EndReason, SpendReason};

    use super::*;
    use crate::model::tests::{active, at_approval, at_live, live, offer, secs, spent};
    use crate::{Action, App, Control, Language, Screen, fill};

    fn started(seq: u64, text: impl Into<String>) -> HostEvent {
        HostEvent::CommandStarted {
            seq,
            shell: Shell::Powershell,
            text: text.into(),
        }
    }

    fn output(seq: u64, stderr: bool, bytes: impl Into<Vec<u8>>) -> HostEvent {
        HostEvent::CommandOutput {
            seq,
            stderr,
            bytes: bytes.into().into(),
        }
    }

    fn finished(seq: u64, exit: Exit) -> HostEvent {
        HostEvent::CommandFinished {
            seq,
            exit,
            output_skipped: 0,
        }
    }

    fn push(seq: u64, path: &str, force: bool) -> HostEvent {
        HostEvent::TransferStarted {
            seq,
            direction: Direction::ToHost,
            path: path.into(),
            size: Some(2_202_010),
            force,
        }
    }

    fn up(top: usize) -> Action {
        Action::Scrolled { at_end: false, top }
    }

    fn to_end() -> Action {
        Action::Scrolled {
            at_end: true,
            top: 0,
        }
    }

    fn pull(seq: u64, path: &str) -> HostEvent {
        HostEvent::TransferStarted {
            seq,
            direction: Direction::FromHost,
            path: path.into(),
            size: None,
            force: false,
        }
    }

    fn transferred(seq: u64, result: TransferResult) -> HostEvent {
        HostEvent::TransferFinished {
            seq,
            result,
            size: 17,
            sha256: "ab12".into(),
        }
    }

    fn view(app: &App) -> &View {
        app.view().expect("a live view")
    }

    fn all(app: &App) -> Vec<Row> {
        let rows = view(app).copy_rows(0..usize::MAX);
        assert_eq!(rows.len(), view(app).rows());
        for row in &rows {
            let program = matches!(row.text, RowText::Program(_));
            assert_eq!(program, row.margin == Margin::Program);
            assert_eq!(program, row.of == Margin::Program);
        }
        rows
    }

    /// A row with its margin in front, a sentence of the program with `# `.
    fn draw(row: &Row) -> String {
        let margin = match row.margin {
            Margin::Text => '>',
            Margin::Output => ' ',
            Margin::Error => '!',
            Margin::Rest => '+',
            Margin::Return => '^',
            Margin::Program => '#',
        };
        match &row.text {
            RowText::Foreign(text) => format!("{margin} {}", text.as_str()),
            RowText::Program(filled) => {
                // `fill` leaves a value out without a word if it has no place.
                for (name, _) in &filled.1 {
                    let sentence = filled.0.in_language(Language::En);
                    assert!(sentence.contains(&format!("{{{name}}}")), "{filled:?}");
                }
                let sentence = fill(filled, Language::En);
                assert!(!sentence.contains(['{', '}']), "{sentence}");
                format!("{margin} {sentence}")
            }
        }
    }

    fn drawn(app: &App) -> Vec<String> {
        all(app).iter().map(draw).collect()
    }

    /// What a live view shows after these events.
    fn after(events: impl IntoIterator<Item = HostEvent>) -> Vec<String> {
        let now = Instant::now();
        let mut app = at_live(now);
        for event in events {
            app.event(event, now);
        }
        drawn(&app)
    }

    #[test]
    fn a_command_is_its_head_its_text_and_its_end() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(4, "one\ntwo"), now);
        app.event(output(4, false, "out\n"), now);
        app.event(output(4, true, "err"), now);
        app.event(finished(4, Exit::Code(0)), now + Duration::from_millis(450));
        let number = ("n", Value::Number(4));
        let shell = ("shell", Value::Shell(Shell::Powershell));
        assert_eq!(
            all(&app)[0].text,
            RowText::Program((Text::CommandHead, vec![number, shell]))
        );
        assert_eq!(
            drawn(&app),
            [
                "# #4 · powershell",
                "> one",
                "> two",
                "  out",
                "! err",
                "# ended with code 0 · 0.4 s"
            ]
        );
        for (exit, end) in [
            (Exit::Code(-1), "# ended with code -1 · 0.0 s"),
            (Exit::TimedOut, "# stopped because it took too long"),
            (Exit::Killed, "# stopped"),
        ] {
            assert_eq!(after([started(1, "a"), finished(1, exit)])[2], end);
        }
    }

    #[test]
    fn a_command_that_runs_says_for_how_long() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        assert_eq!(drawn(&app)[2], "# running for 0 s …");
        app.tick(now + Duration::from_millis(3900));
        assert_eq!(drawn(&app)[2], "# running for 3 s …");
    }

    /// Each with its own output, however it arrives.
    #[test]
    fn commands_that_run_at_once_keep_their_rows_together() {
        let shown = after([
            started(1, "a"),
            started(2, "b"),
            output(2, false, "of b\n"),
            output(1, false, "of a"),
            output(2, false, "more of b"),
            finished(2, Exit::Killed),
        ]);
        assert_eq!(
            shown,
            [
                "# #1 · powershell",
                "> a",
                "  of a",
                "# running for 0 s …",
                "# #2 · powershell",
                "> b",
                "  of b",
                "  more of b",
                "# stopped"
            ]
        );
    }

    /// Output that begins with a carriage return stands right below the text and
    /// has the margin of a line that goes on. `of` tells the two apart, and
    /// standard error from standard output.
    #[test]
    fn a_row_that_goes_on_says_in_what() {
        let long = "x".repeat(MAX_ROW_CHARS + 1);
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, format!("a\r{long}")), now);
        app.event(output(1, false, format!("\r{long}")), now);
        app.event(output(1, true, format!("\r{long}")), now);
        let margins: Vec<_> = all(&app).iter().map(|row| (row.margin, row.of)).collect();
        assert_eq!(
            margins[1..8],
            [
                (Margin::Text, Margin::Text),
                (Margin::Return, Margin::Text),
                (Margin::Rest, Margin::Text),
                (Margin::Return, Margin::Output),
                (Margin::Rest, Margin::Output),
                (Margin::Return, Margin::Error),
                (Margin::Rest, Margin::Error),
            ]
        );
    }

    #[test]
    fn a_line_over_1024_characters_is_cut_into_rows_with_the_rest_margin() {
        assert_eq!(MAX_ROW_CHARS, 1024);
        // By characters, not bytes; a line that is exactly full has no rest.
        for c in ["x", "é"] {
            let row = c.repeat(1024);
            let mut shown = after([started(1, format!("{row}{row}{c}\n{row}\nend"))]);
            shown.retain(|row| !row.starts_with('#'));
            assert_eq!(
                shown,
                [
                    format!("> {row}"),
                    format!("+ {row}"),
                    format!("+ {c}"),
                    format!("> {row}"),
                    "> end".into()
                ]
            );
        }
        // Also where the line arrives in pieces.
        let pieces = std::iter::repeat_n("x", 1025).map(|x| output(1, false, x));
        let shown = after(std::iter::once(started(1, "a")).chain(pieces));
        assert_eq!(shown[2].len(), 2 + 1024);
        assert_eq!(shown[3], "+ x");
    }

    /// As at the start of a wrapped line in terminal mode. The text that is kept
    /// has the mark itself.
    #[test]
    fn a_mark_cut_from_its_character_is_a_sign_in_its_row() {
        let text = format!("{}\u{301}b", "x".repeat(1024));
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, text.as_str()), now);
        assert_eq!(drawn(&app)[2], "+ \u{fffd}b");
        assert_eq!(view(&app).entries[&0].body.text.as_str(), text);
    }

    #[test]
    fn nothing_in_a_text_steers_the_view() {
        let shown = after([
            started(1, "a\u{1b}[2J\u{202e}\rb"),
            output(1, false, "\u{1b}[H\tc"),
            push(2, "/x\ty\n", false),
        ]);
        assert_eq!(
            shown[1..],
            [
                "> a\u{fffd}[2J\u{fffd}\u{fffd}",
                "^ b",
                "  \u{fffd}[H    c",
                "# running for 0 s …",
                "# #2 · File to this computer (2.1 MiB)",
                "> /x\u{fffd}y\u{fffd}",
                "> "
            ]
        );
    }

    #[test]
    fn a_command_over_4_kib_is_announced_before_and_after() {
        assert_eq!(LONG_COMMAND, 4096);
        let text = |len: usize| format!("a\n{}", "x".repeat(len - 2));
        let shown = after([started(1, text(4096))]);
        assert_eq!(shown[0], "# #1 · powershell");
        assert_eq!(shown.last().unwrap(), "# running for 0 s …");
        assert!(!shown.concat().contains("unusually"));
        let shown = after([started(1, text(4097)), output(1, false, "out")]);
        assert_eq!(
            shown[0],
            "# The next command is unusually long (bytes: 4097, lines: 2). Read it to the end."
        );
        assert_eq!(shown[1], "# #1 · powershell");
        assert_eq!(
            shown[shown.len() - 3..],
            [
                "# That was the end of command #1 (bytes: 4097, lines: 2).",
                "  out",
                "# running for 0 s …"
            ]
        );
    }

    #[test]
    fn output_over_256_kib_is_counted_not_shown() {
        assert_eq!(OUTPUT_SHOWN, 256 * 1024);
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        // Both streams together.
        app.event(output(1, false, vec![b'x'; 100 * 1024]), now);
        app.event(output(1, true, vec![b'y'; 156 * 1024]), now);
        let note = "# the rest of its output is not shown here";
        assert!(!drawn(&app).contains(&note.to_owned()));
        let full = view(&app).rows();
        app.event(output(1, false, "z"), now);
        assert_eq!(view(&app).rows(), full + 1);
        app.event(output(1, true, "zz"), now);
        assert_eq!(view(&app).rows(), full + 1);
        app.event(finished(1, Exit::Code(0)), now);
        let shown = drawn(&app);
        assert_eq!(
            shown[shown.len() - 3..],
            [
                note,
                "# further bytes of output that are not shown: 3",
                "# ended with code 0 · 0.0 s"
            ]
        );
        assert!(!shown.concat().contains('z'));
        let bytes = |of| {
            let rows = all(&app).into_iter().filter(|row| row.of == of);
            rows.map(|row| draw(&row).len() - 2).sum::<usize>()
        };
        assert_eq!(bytes(Margin::Output), 100 * 1024);
        assert_eq!(bytes(Margin::Error), 156 * 1024);
    }

    #[test]
    fn output_skipped_by_the_host_core_is_said() {
        let end = HostEvent::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            output_skipped: 9,
        };
        assert_eq!(
            after([started(1, "a"), output(1, false, "b"), end])[3..],
            [
                "# bytes of output missing above, because this window could not keep up: 9",
                "# ended with code 0 · 0.0 s"
            ]
        );
    }

    #[test]
    fn output_cut_inside_a_character_is_one_sign() {
        // By the end of the command, on each stream.
        for stderr in [false, true] {
            let events = [
                started(1, "a"),
                output(1, stderr, b"b\xe2\x82"),
                finished(1, Exit::Killed),
            ];
            assert!(after(events)[2].ends_with(" b\u{fffd}"));
        }
        // By the bound: the sign stands above the note, and nothing comes later.
        let mut bytes = vec![b'x'; OUTPUT_SHOWN - 2];
        bytes.extend("€".as_bytes());
        // It is there while the command still runs.
        let shown = after([started(1, "a"), output(1, false, bytes.as_slice())]);
        assert!(shown[shown.len() - 3].ends_with("x\u{fffd}"));
        let shown = after([
            started(1, "a"),
            output(1, false, bytes),
            output(1, false, "y"),
            finished(1, Exit::Killed),
        ]);
        let tail = &shown[shown.len() - 4..];
        assert!(tail[0].ends_with("x\u{fffd}"), "{}", tail[0].len());
        assert_eq!(
            tail[1..],
            [
                "# the rest of its output is not shown here",
                "# further bytes of output that are not shown: 2",
                "# stopped"
            ]
        );
        assert_eq!(shown.concat().matches('\u{fffd}').count(), 1);
        // One that arrives in two pieces is whole, also around the other stream.
        let shown = after([
            started(1, "a"),
            output(1, false, b"\xe2\x82"),
            output(1, true, "b"),
            output(1, false, b"\xac"),
        ]);
        assert_eq!(shown[2..4], ["! b", "  €"]);
    }

    #[test]
    fn a_change_of_stream_starts_a_row() {
        let shown = after([
            started(1, "a"),
            output(1, false, "one"),
            output(1, false, " line"),
            output(1, true, "\u{301}two\r"),
            output(1, false, "three"),
        ]);
        // A mark has nothing to sit on there, and the carriage return is of the
        // line that is over.
        assert_eq!(
            shown[2..5],
            ["  one line", "! \u{fffd}two", "  three"],
            "{shown:?}"
        );
    }

    #[test]
    fn both_transfers_and_information_have_their_rows() {
        assert_eq!(
            after([
                push(1, "/a", false),
                transferred(1, TransferResult::Done),
                push(2, "/b", true),
                transferred(2, TransferResult::Replaced),
                pull(3, "/c"),
                transferred(3, TransferResult::Done),
                HostEvent::InfoSent { seq: 4 },
                pull(5, "/d"),
            ]),
            [
                "# #1 · File to this computer (2.1 MiB)",
                "> /a",
                "# written",
                "  ab12",
                "# #2 · File to this computer (2.1 MiB), may replace a file that is there",
                "> /b",
                "# replaced the file that was there",
                "  ab12",
                "# #3 · File from this computer",
                "> /c",
                "# sent 17 B",
                "  ab12",
                "# The helper asked what kind of computer this is.",
                "# #5 · File from this computer",
                "> /d",
            ]
        );
        // A failed one has neither a size nor a hash: they are of a part.
        for failure in Failure::ALL {
            for start in [push(1, "/a", false), pull(1, "/a")] {
                let shown = after([start, transferred(1, TransferResult::Failed(*failure))]);
                let why = match failure {
                    Failure::Mismatch => {
                        "it was cut short, or the content is not what was announced"
                    }
                    other => other.line(),
                };
                assert_eq!(shown[2], format!("# failed: {why}"));
                assert!(!shown.concat().contains("ab12"));
                assert!(!shown.concat().contains("17 B"));
            }
        }
    }

    #[test]
    fn a_session_end_closes_open_entries() {
        let reason = EndReason::ConnectionLost;
        let shown = after([
            started(1, "a"),
            output(1, false, b"b\xe2"),
            push(2, "/a", false),
            HostEvent::SessionEnded { reason },
            // Nothing is changed any more.
            output(1, false, "late"),
        ]);
        assert_eq!(
            shown,
            [
                "# #1 · powershell",
                "> a",
                "  b\u{fffd}",
                "# stopped",
                "# #2 · File to this computer (2.1 MiB)",
                "> /a",
                "# The session was over before the end of this transfer was reported.",
            ]
        );
    }

    /// The bar counts it, so it is shown. Nothing of it runs.
    #[test]
    fn what_begins_after_the_session_ended_has_ended_too() {
        let reason = EndReason::ConnectionLost;
        let shown = after([
            HostEvent::SessionEnded { reason },
            started(1, "a"),
            output(1, false, "late"),
            push(2, "/a", false),
        ]);
        assert_eq!(
            shown,
            [
                "# #1 · powershell",
                "> a",
                "# stopped",
                "# #2 · File to this computer (2.1 MiB)",
                "> /a",
                "# The session was over before the end of this transfer was reported.",
            ]
        );
    }

    /// By the same rule as the end screen counts it as broken off.
    #[test]
    fn a_file_that_may_have_left_says_so() {
        let may = "# Some or all of its content may have left this computer.";
        for failure in Failure::ALL {
            for size in [0, 1] {
                for start in [push(1, "/a", false), pull(1, "/a")] {
                    let from_here = matches!(
                        start,
                        HostEvent::TransferStarted {
                            direction: Direction::FromHost,
                            ..
                        }
                    );
                    let now = Instant::now();
                    let mut app = at_live(now);
                    app.event(start, now);
                    let end = HostEvent::TransferFinished {
                        seq: 1,
                        result: TransferResult::Failed(*failure),
                        size,
                        sha256: "ab12".into(),
                    };
                    app.event(end, now);
                    let said = drawn(&app).contains(&may.to_owned());
                    let amid = matches!(failure, Failure::Mismatch | Failure::Stalled);
                    assert_eq!(said, from_here && (size > 0 || amid), "{failure:?} {size}");
                    app.event(spent(SpendReason::SessionEnded), now);
                    let Screen::Ended(ended) = app.screen() else {
                        panic!("not the end");
                    };
                    let counted = ended.summary.as_ref().unwrap().broken_off;
                    assert_eq!(counted, u64::from(said));
                }
            }
        }
        // One whose end was never said counts there as well; a whole one does not.
        let reason = EndReason::ConnectionLost;
        let over = || HostEvent::SessionEnded { reason };
        assert_eq!(after([pull(1, "/a"), over()])[3..], [may]);
        assert_eq!(after([push(1, "/a", false), over()]).len(), 3);
        let whole = after([pull(1, "/a"), transferred(1, TransferResult::Done)]);
        assert!(!whole.contains(&may.to_owned()));
    }

    #[test]
    fn what_changes_no_row_is_no_news() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.event(output(1, false, vec![b'x'; OUTPUT_SHOWN + 1]), now);
        app.action(up(0), now);
        for event in [
            output(9, false, "of nothing"),
            finished(9, Exit::Code(0)),
            transferred(9, TransferResult::Done),
            // Over the bound, which was said.
            output(1, false, "more"),
        ] {
            app.event(event, now);
            assert_eq!(offer(&app, Control::NewActivity), None);
        }
        app.event(finished(1, Exit::Code(0)), now);
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
    }

    #[test]
    fn there_is_a_view_only_while_the_session_is_shown() {
        let now = Instant::now();
        let mut app = at_approval(now);
        assert!(app.view().is_none());
        app.event(active(), now);
        assert_eq!(view(&app).rows(), 0);
        assert_eq!(view(&app).kept_bytes(), 0);
        app.event(spent(SpendReason::SessionEnded), now);
        assert!(app.view().is_none());
        // Its rows are given back too.
        app.tick(now);
        assert!(app.view_mut().is_none());
        let mut app = at_live(now);
        app.action(Action::CloseWindow, now);
        assert!(app.view().is_none());
    }

    #[test]
    fn what_the_host_found_comes_first() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let left = || HostEvent::LeftoversRemain {
            directory: "/run".into(),
            entry: "/run/a\u{202e}".into(),
            reason: "in use".into(),
        };
        let directory = "/run".into();
        app.event(left(), now);
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        app.event(active(), now);
        app.event(started(1, "a"), now);
        let shown = drawn(&app);
        assert!(shown[0].starts_with("# Some files of earlier commands"));
        assert_eq!(shown[1..4], ["> /run", "> /run/a\u{fffd}", "  in use"]);
        assert!(shown[4].starts_with("# Files of earlier commands are not"));
        assert_eq!(shown[5..7], ["> /run", "# #1 · powershell"]);
        // They count, and one that comes late has its rows all the same.
        assert!(view(&app).kept_bytes() > 2 * ENTRY_COST + "/run".len());
        app.event(left(), now);
        assert_eq!(drawn(&app).len(), shown.len() + 4);
    }

    #[test]
    fn any_range_of_rows_is_that_part_of_all() {
        let now = Instant::now();
        let mut app = at_live(now);
        // More entries than are counted together.
        for seq in 1..=GROUP + 3 {
            app.event(HostEvent::InfoSent { seq }, now);
            if seq % 400 == 0 {
                app.event(started(seq, "a\nb"), now);
                app.event(output(seq, true, "c\nd"), now);
            }
        }
        let rows = all(&app);
        for from in (0..rows.len() + 3).step_by(7).chain([rows.len() - 1]) {
            for len in [0, 1, 9] {
                let part: Vec<_> = rows.iter().skip(from).take(len).cloned().collect();
                assert_eq!(view(&app).copy_rows(from..from + len), part);
            }
        }
        let (from, to) = (3, 1);
        assert_eq!(view(&app).copy_rows(from..to), []);
    }

    /// Texts that count for as much as a text of their length can.
    fn worst_text() -> String {
        "\r".repeat(MAX_COMMAND_LEN)
    }

    #[test]
    fn the_oldest_ended_entries_go_first_and_a_row_says_how_many() {
        assert_eq!(VIEW_KEPT_BYTES, 96 * 1024 * 1024);
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "runs"), now);
        // 7 MiB each, so the fourteenth is one too many.
        for seq in 2..=14 {
            app.event(started(seq, worst_text()), now);
            app.event(finished(seq, Exit::Code(0)), now);
            assert_eq!(view(&app).dropped_entries(), 0, "{seq}");
        }
        app.event(started(15, worst_text()), now);
        assert_eq!(view(&app).dropped_entries(), 1);
        assert!(view(&app).kept_bytes() <= VIEW_KEPT_BYTES);
        app.event(finished(15, Exit::Code(0)), now);
        app.event(started(16, worst_text()), now);
        assert_eq!(view(&app).dropped_entries(), 2);
        // The one that runs is the oldest, and stays.
        let first: Vec<_> = view(&app).copy_rows(0..6).iter().map(draw).collect();
        assert_eq!(
            first,
            [
                "# Earlier entries that are no longer shown here: 2. The log has them.",
                "# #1 · powershell",
                "> runs",
                "# running for 0 s …",
                "# The next command is unusually long (bytes: 1048576, lines: 1). Read it to \
                 the end.",
                "# #4 · powershell",
            ]
        );
    }

    /// The most that can run at once, each with the worst text and output there
    /// are, beside something that has ended.
    #[test]
    fn an_entry_that_runs_never_goes() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(HostEvent::InfoSent { seq: 100 }, now);
        for seq in 1..=8 {
            app.event(started(seq, worst_text()), now);
        }
        for seq in 1..=8 {
            for at in 0..OUTPUT_SHOWN {
                app.event(output(seq, at % 2 == 1, "\t"), now);
            }
            app.event(output(seq, false, "over"), now);
        }
        let view = view(&app);
        assert!(view.kept_bytes() <= VIEW_KEPT_BYTES);
        assert_eq!(view.dropped_entries(), 0);
        // Ahead, head, behind, the note and how long it runs.
        let rows = MAX_COMMAND_LEN + OUTPUT_SHOWN + 5;
        assert_eq!(view.rows(), 1 + 8 * rows);
        for entry in view.entries.values().skip(1) {
            let What::Command(command) = &entry.what else {
                panic!("not a command");
            };
            assert_eq!(command.text_rows, MAX_COMMAND_LEN);
            assert_eq!(entry.body.rows.len(), MAX_COMMAND_LEN + OUTPUT_SHOWN);
            let bytes = 3 * MAX_COMMAND_LEN + 4 * OUTPUT_SHOWN;
            assert_eq!(entry.body.text.len(), bytes);
            assert_eq!(command.hidden, 4);
        }
        // With no room at all, everything else goes.
        for seq in 101..=103 {
            app.event(HostEvent::InfoSent { seq }, now);
        }
        app.view_mut().expect("a live view").most_kept = 0;
        app.event(output(1, false, "more"), now);
        assert_eq!(app.view().unwrap().dropped_entries(), 4);
        assert_eq!(app.view().unwrap().rows(), 1 + 8 * rows);
    }

    #[test]
    fn the_counts_in_the_bar_do_not_fall_when_entries_go() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.view_mut().expect("a live view").most_kept = 3 * ENTRY_COST;
        for seq in 1..=10 {
            app.event(started(2 * seq, "a"), now);
            app.event(finished(2 * seq, Exit::Code(0)), now);
            app.event(pull(2 * seq + 1, "/a"), now);
            app.event(transferred(2 * seq + 1, TransferResult::Done), now);
        }
        assert!(view(&app).dropped_entries() >= 17);
        assert_eq!((live(&app).commands, live(&app).files), (10, 10));
        app.event(spent(SpendReason::SessionEnded), now);
        let Screen::Ended(ended) = app.screen() else {
            panic!("not the end");
        };
        let summary = ended.summary.as_ref().expect("a summary");
        assert_eq!((summary.commands, summary.stopped), (10, 0));
        assert_eq!((summary.sent, summary.broken_off), (10, 0));
    }

    #[test]
    fn scrolled_up_the_view_stands_still_and_follow_end_returns() {
        let now = Instant::now();
        let mut app = at_live(now);
        let news = |app: &App| offer(app, Control::NewActivity);
        app.event(started(1, "a"), now);
        assert!(view(&app).follows_end());
        assert_eq!(news(&app), None);
        let before = app.revision();
        app.action(up(0), now);
        assert!(app.revision() > before);
        assert!(!view(&app).follows_end());
        // Nothing is new yet, and time that passes is nothing new.
        app.tick(now + secs(2));
        assert_eq!(news(&app), None);
        app.action(Action::FollowEnd, now + secs(2));
        assert!(!view(&app).follows_end());
        let seen = view(&app).copy_rows(0..2);
        for event in [
            started(2, "b"),
            output(1, false, "c"),
            finished(1, Exit::Code(0)),
            HostEvent::InfoSent { seq: 3 },
        ] {
            app.action(up(0), now + secs(2));
            app.event(event, now + secs(2));
            assert_eq!(news(&app), Some(true));
            assert!(!view(&app).follows_end());
            assert_eq!(view(&app).copy_rows(0..2), seen);
            // The bar goes on.
            assert_eq!(live(&app).commands, 2);
            // Either way back to the end.
            app.action(Action::FollowEnd, now + secs(2));
            assert!(view(&app).follows_end());
            assert_eq!(news(&app), None);
            app.action(up(0), now + secs(2));
            app.event(output(2, false, "d"), now + secs(2));
            app.action(to_end(), now + secs(2));
            assert!(view(&app).follows_end());
            assert_eq!(news(&app), None);
        }
        let before = app.revision();
        app.action(to_end(), now + secs(2));
        assert_eq!(app.revision(), before);
    }

    /// The row at the top while the view stands still.
    fn top(app: &App) -> String {
        let top = view(app).top().expect("a view that stands still");
        draw(&view(app).copy_rows(top..top + 1)[0])
    }

    #[test]
    fn growth_above_and_below_moves_nothing_for_the_reader() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.event(started(2, "read me"), now);
        assert_eq!(view(&app).top(), None);
        app.action(up(4), now);
        assert_eq!(view(&app).top(), Some(4));
        let below = view(&app).copy_rows(3..5);
        app.event(output(1, false, "x\ny\nz"), now);
        assert_eq!(view(&app).top(), Some(7));
        assert_eq!(view(&app).copy_rows(6..8), below);
        // Its own entry grows below it, and another one begins.
        app.event(output(2, false, "p\nq"), now);
        app.event(started(3, "c"), now);
        assert_eq!(top(&app), "> read me");
        // One row becomes two above it.
        let end = HostEvent::CommandFinished {
            seq: 1,
            exit: Exit::Code(0),
            output_skipped: 5,
        };
        app.event(end, now);
        assert_eq!(top(&app), "> read me");
        assert_eq!(view(&app).top(), Some(8));
        // Scrolled on, it is the other row.
        app.action(up(9), now);
        assert_eq!(top(&app), "  p");
        // Either way to the end lets go of it.
        for back in [Action::FollowEnd, to_end()] {
            app.action(up(3), now);
            app.event(output(2, false, "r"), now);
            app.action(back, now);
            assert_eq!(view(&app).top(), None);
            assert!(view(&app).follows_end());
        }
        // Past the last row there is none to stay at.
        app.action(up(usize::MAX), now);
        assert_eq!(view(&app).top(), Some(view(&app).rows() - 1));
    }

    /// Output comes above how long a command runs, so that row is the last one
    /// all the time, and then the end.
    #[test]
    fn the_last_row_of_a_command_that_runs_stays_in_sight() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.action(up(2), now);
        app.event(output(1, false, "x\ny"), now);
        assert_eq!(top(&app), "# running for 0 s …");
        app.event(finished(1, Exit::Killed), now);
        assert_eq!(top(&app), "# stopped");
        assert_eq!(view(&app).top(), Some(4));
        // It goes as any other does, here from the very top.
        let view = app.view_mut().unwrap();
        view.most_kept = 0;
        view.make_room();
        assert_eq!(view.top(), Some(0));
        assert!(top(&app).starts_with("# Earlier entries"));
    }

    #[test]
    fn what_goes_above_the_reader_moves_nothing_and_what_is_read_can_go() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let directory = "/run".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        app.event(active(), now);
        app.event(started(1, "runs"), now);
        for seq in 2..=4 {
            app.event(started(seq, format!("text {seq}")), now);
            app.event(finished(seq, Exit::Code(0)), now);
        }
        // Two rows of notes, and three for each entry.
        app.action(up(2 + 6 + 1), now);
        assert_eq!(top(&app), "> text 3");
        let room = |app: &mut App, entries: usize| {
            let view = app.view_mut().unwrap();
            view.most_kept = view.kept - entries * (ENTRY_COST + "text 2".len() + ROW_COST);
            view.make_room();
        };
        // The first that goes brings the row that says so.
        room(&mut app, 1);
        assert_eq!(view(&app).dropped_entries(), 1);
        assert_eq!(top(&app), "> text 3");
        assert_eq!(view(&app).top(), Some(2 + 1 + 3 + 1));
        room(&mut app, 1);
        assert_eq!(view(&app).dropped_entries(), 2);
        let gone = "# Earlier entries that are no longer shown here: 2. The log has them.";
        assert_eq!(top(&app), gone);
        assert_eq!(view(&app).top(), Some(2));
        assert!(!view(&app).follows_end());
        // And stays there, whatever comes.
        app.event(output(1, false, "x\ny"), now);
        room(&mut app, 1);
        assert_eq!(view(&app).top(), Some(2));
        assert_eq!(top(&app), gone.replace('2', "3"));
        // A note that comes late stands above it.
        let directory = "/late".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        assert_eq!(top(&app), gone.replace('2', "3"));
        app.action(up(3), now);
        app.event(output(1, false, "x\ny"), now);
        assert_eq!(top(&app), "> /late");
    }

    /// A step of a session: what happens to which of the places.
    #[derive(Clone, Debug)]
    enum Step {
        Command(usize, String),
        Transfer(usize, String),
        Output(usize, Vec<(bool, Vec<u8>)>),
        End(usize),
        Info,
        SessionEnd,
    }

    fn hostile_text(most: usize) -> impl Strategy<Value = String> {
        let unit = prop::sample::select(vec![
            "\r",
            "\t",
            "\n",
            "\n\t",
            "\r\t",
            "\r\n",
            "x",
            "\u{301}",
            "e\u{301}\u{302}\u{303}",
            "\u{1b}",
            "€",
            " ",
        ]);
        let run = (unit, 0..most).prop_map(|(unit, n)| unit.repeat(n));
        prop::collection::vec(run, 0..4).prop_map(|runs| runs.concat())
    }

    fn step() -> impl Strategy<Value = Step> {
        let place = 0..MAX_CONCURRENT_COMMANDS;
        let chunk = prop_oneof![
            3 => prop::sample::select(b"\t\n\rx\xe2".to_vec()).prop_map(|byte| vec![byte]),
            1 => hostile_text(40).prop_map(String::into_bytes),
        ];
        let chunks = prop::collection::vec((any::<bool>(), chunk), 0..60);
        prop_oneof![
            4 => (place.clone(), hostile_text(1500)).prop_map(|(at, text)| Step::Command(at, text)),
            1 => (place.clone(), hostile_text(40)).prop_map(|(at, path)| Step::Transfer(at, path)),
            6 => (place.clone(), chunks).prop_map(|(at, chunks)| Step::Output(at, chunks)),
            4 => place.prop_map(Step::End),
            1 => Just(Step::Info),
            1 => Just(Step::SessionEnd),
        ]
    }

    /// The number and the text of what runs in each place, and the bytes of its
    /// output.
    type Places = [Option<(u64, String, usize, Kind)>; MAX_CONCURRENT_COMMANDS];

    fn play(view: &mut View, places: &mut Places, seq: u64, step: Step) {
        match step {
            Step::Command(at, text) if places[at].is_none() => {
                view.event(&started(seq, text.as_str()));
                // Nothing runs after the end of the session.
                places[at] = (!view.over).then_some((seq, text, 0, Kind::CommandText));
            }
            Step::Transfer(at, path) if places[at].is_none() => {
                view.event(&pull(seq, &path));
                places[at] = (!view.over).then_some((seq, path, 0, Kind::Name));
            }
            Step::Output(at, chunks) => {
                if let Some((seq, _, bytes, Kind::CommandText)) = &mut places[at] {
                    for (stderr, chunk) in chunks {
                        *bytes += chunk.len();
                        view.event(&output(*seq, stderr, chunk));
                    }
                }
            }
            Step::End(at) => match places[at].take() {
                Some((seq, _, _, Kind::Name)) => {
                    view.event(&transferred(seq, TransferResult::Done));
                }
                Some((seq, ..)) => view.event(&finished(seq, Exit::Code(0))),
                None => {}
            },
            Step::Info => view.event(&HostEvent::InfoSent { seq }),
            Step::SessionEnd => {
                let reason = EndReason::HelperDisconnected;
                view.event(&HostEvent::SessionEnded { reason });
                *places = Places::default();
            }
            Step::Command(..) | Step::Transfer(..) => {}
        }
    }

    /// The entry a row is of, looked for one by one; none for those above all.
    fn entry_at(view: &View, row: usize) -> Option<u64> {
        let mut end = view.rows_above_entries();
        if row < end {
            return None;
        }
        for (id, entry) in &view.entries {
            end += entry.rows(view.now);
            if row < end {
                return Some(*id);
            }
        }
        panic!("no such row");
    }

    fn is_said(row: &Row, texts: &[Text]) -> bool {
        matches!(&row.text, RowText::Program((text, _)) if texts.contains(text))
    }

    /// Whether `now` is what `before` can have become without another row in its
    /// place: a line that goes on, a number that counts, or how a command ended.
    fn still(before: &Row, now: &Row) -> bool {
        const ENDS: &[Text] = &[
            Text::CommandRunning,
            Text::CommandEnded,
            Text::CommandStopped,
        ];
        match (&before.text, &now.text) {
            (RowText::Foreign(before), RowText::Foreign(now)) => {
                now.as_str().starts_with(before.as_str())
            }
            (RowText::Program((text, _)), RowText::Program((other, _))) if text == other => true,
            _ => is_said(before, &ENDS[..1]) && is_said(now, ENDS),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        /// Against a small bound too. The row at the top is looked at after every
        /// step, whatever is above it and wherever it is.
        #[test]
        fn scrolled_up_the_row_at_the_top_stays(
            first in prop::collection::vec(step(), 1..15),
            top in any::<prop::sample::Index>(),
            then in prop::collection::vec(step(), 1..30),
            most_kept in prop_oneof![1 => Just(usize::MAX), 3 => 0usize..40_000],
        ) {
            let now = Instant::now();
            let mut view = View::new(&[], now);
            view.most_kept = most_kept;
            let mut places = Places::default();
            let last = first.len() as u64;
            for (seq, step) in (1..).zip(first) {
                play(&mut view, &mut places, seq, step);
            }
            prop_assume!(view.rows() > 0);
            let mut top = top.index(view.rows());
            view.scrolled(Some(top));
            prop_assert_eq!(view.top(), Some(top));
            for (seq, step) in (last + 1..).zip(then) {
                let row = view.copy_rows(top..top + 1).remove(0);
                let entry = entry_at(&view, top);
                play(&mut view, &mut places, seq, step);
                prop_assert!(!view.follows_end());
                top = view.top().unwrap();
                let now = view.copy_rows(top..top + 1).remove(0);
                if entry.is_none_or(|entry| view.entries.contains_key(&entry)) {
                    prop_assert_eq!(entry_at(&view, top), entry);
                    prop_assert!(still(&row, &now), "{:?} became {:?}", row, now);
                } else {
                    prop_assert!(is_said(&now, &[Text::EarlierNotShown]), "{:?}", now);
                }
            }
        }

        /// Against a small bound, so that entries go in nearly every case; what
        /// is asserted does not depend on its size. The real one is in
        /// `an_entry_that_runs_never_goes` and in `tests/model_properties.rs`.
        #[test]
        fn what_is_kept_is_bounded_and_what_runs_is_whole(
            steps in prop::collection::vec(step(), 0..40),
            most_kept in 0usize..40_000,
        ) {
            let now = Instant::now();
            let mut view = View::new(&[], now);
            view.most_kept = most_kept;
            let mut places = Places::default();
            for (seq, step) in (1..).zip(steps) {
                play(&mut view, &mut places, seq, step);

                // Counted again from nothing.
                let entries = || view.entries.values();
                prop_assert_eq!(view.kept, entries().map(Entry::cost).sum::<usize>());
                prop_assert_eq!(view.rows(), view.copy_rows(0..usize::MAX).len());
                let running: Vec<_> = entries().filter(|entry| entry.runs()).collect();
                prop_assert_eq!(running.len(), places.iter().flatten().count());
                if view.kept > most_kept {
                    prop_assert_eq!(running.len(), view.entries.len());
                }
                for (seq, text, bytes, kind) in places.iter().flatten() {
                    let entry = running.iter().find(|entry| entry.seq == *seq);
                    let entry = entry.expect("what runs is there");
                    let rows = match &entry.what {
                        What::Command(command) => command.text_rows,
                        What::Transfer(transfer) => transfer.path_rows,
                        What::Info => 0,
                    };
                    // Every byte of the text, and every line where it begins.
                    let mut pieces = Vec::new();
                    let mut step = LineStep::new(*kind);
                    step.push(text, &mut pieces);
                    step.finish(&mut pieces);
                    let mut whole: Vec<(Margin, String)> = Vec::new();
                    for piece in pieces {
                        match piece {
                            Piece::Begin(Begin::Line) => whole.push((Margin::Text, String::new())),
                            Piece::Begin(Begin::Return) => {
                                whole.push((Margin::Return, String::new()));
                            }
                            Piece::Run(run) => whole.last_mut().unwrap().1.push_str(run.as_str()),
                        }
                    }
                    let mut read: Vec<(Margin, String)> = Vec::new();
                    for row in 0..rows {
                        let part = entry.body.text.part(entry.body.bytes(row));
                        prop_assert!(part.as_str().chars().count() <= MAX_ROW_CHARS);
                        let (margin, of) = entry.body.rows[row].margins();
                        prop_assert_eq!(of, Margin::Text);
                        if margin == Margin::Rest {
                            read.last_mut().unwrap().1.push_str(part.as_str());
                        } else {
                            read.push((margin, part.as_str().to_owned()));
                        }
                    }
                    prop_assert_eq!(read, whole);
                    // What the assertion about `MOST_OF_ONE` is made of.
                    let most = text.len() * COMMAND_BYTE_COST
                        + text.len() * COMMAND_BYTE_COST / 256
                        + bytes * OUTPUT_KEPT_PER_BYTE
                        + 2 * TEXT_FIXED_COST
                        + ENTRY_COST;
                    prop_assert!(entry.cost() <= most, "{} > {}", entry.cost(), most);
                }
            }
        }
    }
}
