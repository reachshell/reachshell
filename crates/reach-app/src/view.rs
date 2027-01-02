//! The live view: what the helper does, as rows, and how much of it is kept. The
//! work view of a helper is the same over the records of their own audit log.
//!
//! A row is either a sentence of the program or a line of foreign text, never
//! both, and its margin says which. The text of a command is always whole;
//! output has a bound, and what is over it is counted and said. An entry that
//! has ended goes once too much is kept, the oldest first, and one that runs
//! never does.

mod input;

use std::collections::{BTreeMap, VecDeque};
use std::num::{NonZeroU32, NonZeroU64};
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

use input::WORK_RUNNING_FULL;
pub use input::work_view_keeps;
pub(crate) use input::{Side, ViewInput, WORK_RUNNING_KEPT, inputs_of};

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
    /// Which row it is, wherever it stands.
    pub id: RowId,
}

/// Which row of a live view a row is. It stays the same while its place changes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RowId(Place);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Place {
    /// Among the notes, which come first and never go.
    Note(usize),
    /// The row that says how many entries were dropped.
    Dropped,
    /// The row that says how many entries were never kept, since too many ran.
    NotKept,
    /// In an entry, by its number and the place in it. Output goes behind these.
    Entry(u64, usize),
    /// The last row of an entry, that said how long it had been running. Output
    /// goes before it.
    Last(u64),
    /// That the log stops, and the path below that.
    Stop(usize),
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

    /// Adds the first row of a whole text, and nothing of the others.
    fn first_row(&mut self, kind: Kind, text: &str, of: Margin) {
        let mut step = LineStep::new(kind);
        let mut rest = text;
        while !rest.is_empty() && self.rows.len() < 2 {
            let (now, later) = rest.split_at(rest.floor_char_boundary(STEP));
            self.text(&mut step, now, of);
            rest = later;
        }
        self.finish(&mut step, of);
        self.text = self.text.part(0..self.bytes(0).end);
        self.rows.truncate(1);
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

    /// A row, of the text up to `end`.
    fn row(&self, row: usize, end: usize, id: RowId) -> Option<Row> {
        let (margin, of) = self.rows.get(row)?.margins();
        // Not the part itself: a mark that was cut from its character is a sign
        // here, as at the start of a wrapped line in terminal mode.
        let mut text = Shown::new();
        let bytes = self.bytes(row);
        text.push(&self.text.part(bytes.start..bytes.end.min(end)));
        Some(Row {
            margin,
            of,
            text: RowText::Foreign(text),
            id,
        })
    }
}

/// How much of an entry is shown.
#[derive(Clone, Copy)]
struct Seen {
    /// Rows of the body, and bytes of its text.
    rows: usize,
    bytes: usize,
    /// Whether output was over the bound.
    hidden: bool,
    /// Whether the end is shown, if there is one.
    end: bool,
    now: Instant,
}

/// Goes over rows in their order and copies those of a range.
struct Walk {
    /// Rows still to be passed over.
    skip: usize,
    /// Rows still to be copied.
    left: usize,
    rows: Vec<Row>,
    /// The next row.
    at: Place,
}

impl Walk {
    fn new(rows: Range<usize>) -> Self {
        Self {
            skip: rows.start,
            left: rows.len(),
            rows: Vec::new(),
            at: Place::Note(0),
        }
    }

    /// Goes on by so many rows and gives the first of them.
    fn step(&mut self, rows: usize) -> Place {
        let first = self.at;
        if let Place::Note(row) | Place::Entry(_, row) | Place::Stop(row) = &mut self.at {
            *row += rows;
        }
        first
    }

    fn program(&mut self, filled: impl FnOnce() -> Filled) {
        let id = RowId(self.step(1));
        if self.skip > 0 {
            self.skip -= 1;
        } else if self.left > 0 {
            self.left -= 1;
            self.rows.push(Row {
                margin: Margin::Program,
                of: Margin::Program,
                text: RowText::Program(filled()),
                id,
            });
        }
    }

    /// Copies rows of a body whose text is shown up to `end`.
    fn body(&mut self, body: &Body, rows: Range<usize>, end: usize) {
        let passed = self.skip.min(rows.len());
        self.skip -= passed;
        let copied = self.left.min(rows.len() - passed);
        self.left -= copied;
        self.step(passed);
        for row in (rows.start + passed..).take(copied) {
            let id = RowId(self.step(1));
            self.rows.extend(body.row(row, end, id));
        }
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
    shell: Option<Shell>,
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
    /// Which output of the session the newest one in its rows was.
    newest: Option<NonZeroU64>,
    /// How it ended, and after how long.
    end: Option<(Exit, Duration)>,
    /// Whether the log says that it does not have all of the output.
    cut: bool,
    /// Whether only the first row of its text is kept, and no output.
    short: bool,
    /// How many rows of the body there are up to the first of standard error and with
    /// it, in the work view, which has a heading above that one. So small because
    /// [`ENTRY_COST`] has to hold an entry.
    errors_from: Option<NonZeroU32>,
}

impl Command {
    fn new(shell: Option<Shell>, text: &str, short: bool, now: Instant, body: &mut Body) -> Self {
        if short {
            body.first_row(Kind::CommandText, text, Margin::Text);
        } else {
            body.whole(Kind::CommandText, text, Margin::Text);
        }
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
            newest: None,
            end: None,
            cut: false,
            short,
            errors_from: None,
        }
    }

    /// Takes all there is of one stream, as a log has it.
    fn whole_output(&mut self, body: &mut Body, stderr: bool, bytes: &[u8]) {
        if self.short {
            return;
        }
        let rows = body.rows.len();
        self.output(body, stderr, bytes);
        // A character that is cut off at the end is of this stream, and not behind
        // the next one.
        self.reader.finish(body);
        if stderr && body.rows.len() > rows {
            let first = u32::try_from(rows + 1).ok().and_then(NonZeroU32::new);
            self.errors_from = self.errors_from.or(first);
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

    /// The place of the last row of its body among all its rows.
    fn last_row(&self, body: &Body, side: Side) -> usize {
        // The head, and what is said before and after a long text.
        let program = if self.is_long(side) { 3 } else { 1 };
        program + usize::from(self.errors_from.is_some()) + body.rows.len().saturating_sub(1)
    }

    /// Whether it is announced as long: to a host person, who is asked to read it.
    fn is_long(&self, side: Side) -> bool {
        side == Side::Host && self.bytes > LONG_COMMAND
    }

    fn finish(&mut self, body: &mut Body, exit: Exit, now: Instant) {
        self.reader.finish(body);
        self.end = Some((exit, now.saturating_duration_since(self.began)));
    }

    fn walk(&self, side: Side, seq: u64, body: &Body, seen: Seen, to: &mut Walk) {
        let long = self.is_long(side);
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
        to.program(|| match self.shell {
            Some(shell) => {
                let shell = ("shell", Value::Shell(shell));
                (Text::CommandHead, vec![number.clone(), shell])
            }
            None => (Text::CommandHeadNoShell, vec![number.clone()]),
        });
        to.body(body, 0..self.text_rows, seen.bytes);
        if long {
            to.program(|| {
                let values = std::iter::once(number.clone()).chain(size()).collect();
                (Text::LongCommandBehind, values)
            });
        }
        if self.short {
            to.program(|| (Text::RestOfCommandNotShown, Vec::new()));
        }
        let mut output = self.text_rows..seen.rows;
        let errors = self
            .errors_from
            .and_then(|from| usize::try_from(from.get() - 1).ok());
        if let Some(errors) = errors.filter(|from| *from < seen.rows) {
            to.body(body, output.start..errors, seen.bytes);
            to.program(|| (Text::ErrorOutput, Vec::new()));
            output.start = errors;
        }
        to.body(body, output, seen.bytes);
        if seen.hidden {
            to.program(|| (Text::OutputNotShown, Vec::new()));
        }
        let Some((exit, took)) = self.end.as_ref().filter(|_| seen.end) else {
            // Of a short one none will appear.
            if side == Side::Helper && !self.short {
                to.program(|| (Text::OutputWhenEnded, Vec::new()));
            }
            if let Place::Entry(id, _) = to.at {
                to.at = Place::Last(id);
            }
            let passed = seen.now.saturating_duration_since(self.began).as_secs();
            return to.program(|| n(Text::CommandRunning, passed));
        };
        if self.hidden > 0 {
            to.program(|| n(Text::OutputHidden, self.hidden));
        }
        if self.missing > 0 {
            to.program(|| n(Text::OutputMissing, self.missing));
        }
        if self.cut {
            to.program(|| (Text::LogLacksOutput, Vec::new()));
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
    fn finish(
        &mut self,
        body: &mut Body,
        result: &TransferResult,
        size: u64,
        sha256: Option<&str>,
    ) {
        // Of a failed one it is the hash of whatever part there was, which would
        // read as that of the file. The log has it.
        if let Some(sha256) = sha256.filter(|_| !matches!(result, TransferResult::Failed(_))) {
            body.line(&shown_line(sha256), Margin::Output);
        }
        self.end = Some(TransferEnd::Said(result.clone(), size));
    }

    fn walk(&self, side: Side, seq: u64, body: &Body, seen: Seen, to: &mut Walk) {
        to.program(|| {
            let number = ("n", Value::Number(seq));
            let size = ("size", Value::Size(self.size));
            match (side, self.direction, self.force) {
                (Side::Helper, Direction::FromHost, _) => {
                    (Text::FileFromOtherComputer, vec![number])
                }
                (Side::Helper, Direction::ToHost, _) => (Text::FileToOtherComputer, vec![number]),
                (Side::Host, Direction::FromHost, _) => (Text::FileFromThisComputer, vec![number]),
                (Side::Host, Direction::ToHost, false) => {
                    (Text::FileToThisComputer, vec![number, size])
                }
                (Side::Host, Direction::ToHost, true) => {
                    (Text::FileToThisComputerMayReplace, vec![number, size])
                }
            }
        });
        to.body(body, 0..self.path_rows, seen.bytes);
        let Some(end) = self.end.as_ref().filter(|_| seen.end) else {
            return;
        };
        // The result and the size: a file that replaced another one has both rows.
        if side == Side::Helper
            && let TransferEnd::Said(TransferResult::Done | TransferResult::Replaced, size) = end
        {
            to.program(|| (Text::FileTransferred, vec![("size", Value::Size(*size))]));
            if matches!(end, TransferEnd::Said(TransferResult::Replaced, _)) {
                to.program(|| (Text::FileReplaced, Vec::new()));
            }
            return;
        }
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
        if left && side == Side::Host && self.direction == Direction::FromHost {
            to.program(|| (Text::FileMayHaveLeft, Vec::new()));
        }
        to.body(body, self.path_rows..seen.rows, seen.bytes);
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
    /// Set while the view stands still, if more can come.
    still: Option<Still>,
}

/// What a view that stands still shows of an entry.
enum Still {
    /// It ran: what there was of it. Apart from the entry, since few run.
    Ran(Box<Seen>),
    /// It began since: nothing.
    Unseen,
}

impl Entry {
    fn runs(&self) -> bool {
        match &self.what {
            What::Command(command) => command.end.is_none(),
            What::Transfer(transfer) => transfer.end.is_none(),
            What::Info => false,
        }
    }

    /// All there is of it now.
    fn all(&self, now: Instant) -> Seen {
        Seen {
            rows: self.body.rows.len(),
            bytes: self.body.text.len(),
            hidden: matches!(&self.what, What::Command(command) if command.hidden > 0),
            end: true,
            now,
        }
    }

    fn walk(&self, side: Side, id: u64, now: Instant, to: &mut Walk) {
        let seen = match &self.still {
            None => self.all(now),
            Some(Still::Ran(seen)) => **seen,
            Some(Still::Unseen) => return,
        };
        to.at = Place::Entry(id, 0);
        match &self.what {
            What::Command(command) => command.walk(side, self.seq, &self.body, seen, to),
            What::Transfer(transfer) => transfer.walk(side, self.seq, &self.body, seen, to),
            What::Info => to.program(|| match side {
                Side::Host => (Text::InfoAsked, Vec::new()),
                Side::Helper => (Text::AgentAskedInfo, Vec::new()),
            }),
        }
    }

    /// Whether there is more of it than is shown. Time that passes is not more.
    fn has_more(&self) -> bool {
        match &self.still {
            None => false,
            Some(Still::Ran(seen)) => {
                let all = self.all(seen.now);
                // A line that ends adds a row and no text.
                !self.runs()
                    || all.rows != seen.rows
                    || all.bytes != seen.bytes
                    || all.hidden != seen.hidden
            }
            Some(Still::Unseen) => true,
        }
    }

    /// How many rows are shown.
    fn rows(&self, side: Side, now: Instant) -> usize {
        let mut walk = Walk::new(usize::MAX..usize::MAX);
        self.walk(side, 0, now, &mut walk);
        usize::MAX - walk.skip
    }

    fn cost(&self) -> usize {
        ENTRY_COST + self.body.cost()
    }
}

/// The view while it does not follow its end.
struct Standing {
    /// The row at the top.
    top: Place,
    /// Where that row is now. Kept with every change above it, so that a frame
    /// does not have to look for it.
    row: usize,
    /// The entries that ran when it began to stand.
    ran: Vec<u64>,
    /// The first entry that is not shown.
    unseen: u64,
}

/// The newest output of a command, for the window to tell whether it is in sight.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NewestOutput {
    /// The number of the command.
    pub command: u64,
    /// Rises with each output of the session that is shown in a row.
    pub count: u64,
    /// The last row of it.
    pub row: RowId,
    /// Whether the command runs, or ended less than [`OUTPUT_IS_NEW`] ago.
    pub is_new: bool,
}

/// For how long the output of a command that has ended is still new.
pub const OUTPUT_IS_NEW: Duration = Duration::from_secs(5);

/// For how long after the end of the command it is told of at all: longer than it is
/// new, so that a line that names it can stand for the time it takes to read it.
pub const OUTPUT_IS_TOLD: Duration = Duration::from_secs(8);

/// Of how many commands that have ended it is told at the most.
pub const ENDED_TOLD: usize = 1024;

/// The rows of a session, the oldest first.
///
/// An entry is a command, a transfer or a question about the computer, and all
/// its rows stand together, in the order in which the entries began.
///
/// While the person has scrolled up, the view stands still: it shows what there
/// was when they last scrolled, and only the oldest entries can still go from it,
/// for the bound.
pub struct View {
    /// What the host found when it started. Never dropped: the log has none of
    /// it.
    notes: Vec<(Text, Body)>,
    /// How many of them are shown.
    notes_shown: usize,
    /// By a number of their own, which rises.
    entries: BTreeMap<u64, Entry>,
    next: u64,
    /// The entries that run. The host core bounds them, and in the work view
    /// [`View::place`] does.
    running: Vec<u64>,
    /// How many outputs there were that are in a row.
    outputs: u64,
    /// The last [`ENDED_TOLD`] commands with output that ended, and when.
    ended: VecDeque<(u64, Instant)>,
    /// The rows of each [`GROUP`] of entries.
    groups: BTreeMap<u64, usize>,
    /// All rows, those of the notes and the one about dropped entries aside.
    entry_rows: usize,
    kept: usize,
    /// [`VIEW_KEPT_BYTES`]; less in a test.
    most_kept: usize,
    dropped: u64,
    /// How many began while [`WORK_RUNNING_KEPT`] ran, in the work view. Nothing else
    /// is known of them.
    not_kept: u64,
    side: Side,
    now: Instant,
    /// None while the view follows its end.
    standing: Option<Standing>,
    /// Whether the session has ended.
    over: bool,
    /// That the log cannot be shown from here on, and where it is. It stands below
    /// everything else, and nothing comes after it. Never dropped.
    stop: Option<Body>,
    /// Whether that is shown.
    stop_shown: bool,
}

impl View {
    pub(crate) fn new(notes: &[Note], side: Side, now: Instant) -> Self {
        let mut view = Self {
            notes: Vec::new(),
            notes_shown: 0,
            entries: BTreeMap::new(),
            next: 0,
            running: Vec::new(),
            outputs: 0,
            ended: VecDeque::new(),
            groups: BTreeMap::new(),
            entry_rows: 0,
            kept: 0,
            most_kept: VIEW_KEPT_BYTES,
            dropped: 0,
            not_kept: 0,
            side,
            now,
            standing: None,
            over: false,
            stop: None,
            stop_shown: false,
        };
        for note in notes {
            view.note(note);
        }
        view
    }

    /// How many rows are shown now.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows_above_the_stop() + self.shown_stop().map_or(0, |path| 1 + path.rows.len())
    }

    fn rows_above_the_stop(&self) -> usize {
        self.rows_above_entries() + self.entry_rows
    }

    fn shown_stop(&self) -> Option<&Body> {
        self.stop.as_ref().filter(|_| self.stop_shown)
    }

    /// The notes that are shown.
    fn shown_notes(&self) -> impl Iterator<Item = &(Text, Body)> {
        self.notes.iter().take(self.notes_shown)
    }

    fn note_rows(&self) -> usize {
        self.shown_notes()
            .map(|(_, body)| 1 + body.rows.len())
            .sum()
    }

    fn rows_above_entries(&self) -> usize {
        self.note_rows() + usize::from(self.dropped > 0) + usize::from(self.not_kept() > 0)
    }

    /// A copy of these rows, or of those of them that are shown.
    #[must_use]
    pub fn copy_rows(&self, rows: Range<usize>) -> Vec<Row> {
        let mut walk = Walk::new(rows);
        for (sentence, body) in self.shown_notes() {
            walk.program(|| (*sentence, Vec::new()));
            walk.body(body, 0..body.rows.len(), body.text.len());
        }
        if self.dropped > 0 {
            walk.at = Place::Dropped;
            let n = ("n", Value::Count(self.dropped));
            walk.program(|| (Text::EarlierNotShown, vec![n]));
        }
        if self.not_kept() > 0 {
            walk.at = Place::NotKept;
            let n = ("n", Value::Count(self.not_kept()));
            walk.program(|| (Text::CommandsNotShown, vec![n]));
        }
        for (group, rows) in &self.groups {
            if walk.skip >= *rows {
                walk.skip -= rows;
                continue;
            }
            for (&id, entry) in self.entries.range(group * GROUP..(group + 1) * GROUP) {
                if walk.left == 0 {
                    return walk.rows;
                }
                entry.walk(self.side, id, self.now, &mut walk);
            }
        }
        if let Some(path) = self.shown_stop() {
            walk.at = Place::Stop(0);
            walk.program(|| (Text::LogDamaged, Vec::new()));
            walk.body(path, 0..path.rows.len(), path.text.len());
        }
        walk.rows
    }

    /// What is kept, shown or not: the bytes of every text, [`ROW_COST`] for
    /// each row of it and [`ENTRY_COST`] for each entry. Never more than
    /// [`VIEW_KEPT_BYTES`].
    #[must_use]
    pub fn kept_bytes(&self) -> usize {
        self.kept
    }

    /// How many entries were dropped to keep to that.
    #[must_use]
    pub fn dropped_entries(&self) -> u64 {
        self.dropped
    }

    /// How many entries of a log were never kept, because [`WORK_RUNNING_KEPT`] ran
    /// when they began. They are not among those that were dropped.
    pub(crate) fn not_kept(&self) -> u64 {
        self.not_kept
    }

    /// Whether the window keeps the last row in sight.
    #[must_use]
    pub fn follows_end(&self) -> bool {
        self.standing.is_none()
    }

    /// The row to keep at the top of the window while the view stands still, by
    /// its place now; none while it follows the end.
    ///
    /// It is the row that was at the top when the person scrolled. If its entry
    /// was dropped, it is the first row below that is still there, and if there
    /// is none, the row that says how many were dropped.
    #[must_use]
    pub fn top(&self) -> Option<usize> {
        self.standing.as_ref().map(|standing| standing.row)
    }

    /// Whether something is kept that is not shown, since the view stands still.
    /// If not, the last row shown is the end.
    pub(crate) fn has_news(&self) -> bool {
        let Some(standing) = &self.standing else {
            return false;
        };
        let more = |id| self.entries.get(id).is_some_and(Entry::has_more);
        self.notes_shown < self.notes.len()
            || (self.stop.is_some() && !self.stop_shown)
            || self.entries.range(standing.unseen..).next().is_some()
            || standing.ran.iter().any(more)
    }

    /// The person scrolled, and this row is at the top now. The view shows what
    /// there is at this moment, and stands still from then on.
    pub(crate) fn stand_still(&mut self, top: Option<RowId>) {
        self.let_go();
        let top = top.map_or(Place::Note(0), |RowId(place)| place);
        let (top, row) = self.find(top);
        for id in &self.running {
            if let Some(entry) = self.entries.get_mut(id) {
                let seen = Seen {
                    end: false,
                    ..entry.all(self.now)
                };
                entry.still = Some(Still::Ran(Box::new(seen)));
            }
        }
        self.standing = Some(Standing {
            top,
            row,
            ran: self.running.clone(),
            unseen: self.next,
        });
    }

    /// The person scrolled to the last row that is shown, and this row is at the
    /// top now. That is the end only if nothing is hidden: the window may have
    /// drawn before something came. Gives whether anything changed.
    pub(crate) fn scrolled_to_end(&mut self, top: Option<RowId>) -> bool {
        if self.has_news() {
            self.stand_still(top);
            return true;
        }
        self.follow_end()
    }

    /// The person went back to the end. Gives whether they were away from it.
    pub(crate) fn follow_end(&mut self) -> bool {
        self.let_go()
    }

    /// Shows everything there is. Gives whether the view stood still.
    fn let_go(&mut self) -> bool {
        let Some(standing) = self.standing.take() else {
            return false;
        };
        self.notes_shown = self.notes.len();
        self.stop_shown = self.stop.is_some();
        let since = self.entries.range(standing.unseen..).map(|(id, _)| *id);
        let ids: Vec<u64> = standing.ran.into_iter().chain(since).collect();
        for id in ids {
            let Some(entry) = self.entries.get_mut(&id) else {
                continue;
            };
            let before = (entry.rows(self.side, self.now), 0);
            entry.still = None;
            let after = (entry.rows(self.side, self.now), 0);
            self.count(id, before, after);
        }
        true
    }

    /// Where a row is now. For a row of an entry that was dropped it is the first
    /// row behind that entry, or if there is none the one that says so. One that
    /// was drawn in an earlier session names no row here, but never gives a place
    /// behind the last one.
    fn find(&self, place: Place) -> (Place, usize) {
        let end = self.rows().saturating_sub(1);
        let said_at = self.note_rows().min(end);
        let (id, row) = match place {
            Place::Note(row) if row < self.note_rows() => return (place, row),
            // There is no such note: the first row behind them.
            Place::Note(_) => (0, Some(0)),
            Place::Dropped => return (place, said_at),
            Place::Stop(row) => return (place, (self.rows_above_the_stop() + row).min(end)),
            Place::NotKept => {
                let row = self.rows_above_entries().saturating_sub(1);
                return (place, row.min(end));
            }
            Place::Entry(id, row) => (id, Some(row)),
            Place::Last(id) => (id, None),
        };
        // If it is gone, the first row that is still there of those behind it.
        let Some((&found, entry)) = self.entries.range(id..).next() else {
            return (Place::Dropped, said_at);
        };
        let (place, id, row) = if found == id {
            (place, id, row)
        } else {
            (Place::Entry(found, 0), found, Some(0))
        };
        let group = id / GROUP;
        let groups: usize = self.groups.range(..group).map(|(_, rows)| rows).sum();
        let before = self.entries.range(group * GROUP..id);
        let entries: usize = before
            .map(|(_, entry)| entry.rows(self.side, self.now))
            .sum();
        let last = entry.rows(self.side, self.now).saturating_sub(1);
        let (place, row) = match row {
            Some(row) => (Place::Entry(id, row.min(last)), row.min(last)),
            None => (place, last),
        };
        (place, self.rows_above_entries() + groups + entries + row)
    }

    /// The newest output of each command that runs or ended just now.
    #[must_use]
    pub fn newest_output(&self) -> Vec<NewestOutput> {
        let running = self.running.iter().map(|id| (*id, Duration::ZERO));
        let ended = self.ended.iter().map(|(id, at)| {
            let since = self.now.saturating_duration_since(*at);
            (*id, since)
        });
        let told = running
            .chain(ended)
            .filter(|(_, since)| *since < OUTPUT_IS_TOLD);
        let newest = told.filter_map(|(id, since)| {
            let entry = self.entries.get(&id)?;
            let What::Command(command) = &entry.what else {
                return None;
            };
            Some(NewestOutput {
                command: entry.seq,
                count: command.newest?.get(),
                row: RowId(Place::Entry(id, command.last_row(&entry.body, self.side))),
                is_new: since < OUTPUT_IS_NEW,
            })
        });
        newest.collect()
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
        self.notes.push((note.sentence, body));
        if self.standing.is_none() {
            self.notes_shown = self.notes.len();
        }
        self.make_room();
    }

    /// The log cannot be shown from here on, and it is there, if that is known. Said once:
    /// what was said first stays.
    pub(crate) fn stops(&mut self, path: Option<&Shown>) {
        if self.stop.is_some() {
            return;
        }
        let mut body = Body::default();
        if let Some(path) = path {
            body.line(path, Margin::Text);
        }
        body.close();
        self.kept += ENTRY_COST + body.cost();
        self.stop = Some(body);
        self.stop_shown = self.standing.is_none();
        self.make_room();
    }

    /// Takes what the host core said, if it is of a row.
    pub(crate) fn event(&mut self, event: &HostEvent) {
        if let Some(input) = input::input_of(event, self.now) {
            self.take(&input);
        }
    }

    /// Takes one thing of the host core or of a log.
    ///
    /// The host core says the begin of a command or transfer before anything else
    /// of it, and gives no number twice, so what is said of a number that does not
    /// run is of nothing that could be shown. A log can have anything in it: an end
    /// without a begin is ignored, and of a number that runs twice the older entry
    /// takes what is said.
    pub(crate) fn take(&mut self, input: &ViewInput<'_>) {
        match input {
            ViewInput::CommandStarted {
                seq,
                shell,
                text,
                at,
            } => {
                let Some(short) = self.place() else { return };
                let mut body = Body::default();
                let command = Command::new(*shell, text, short, *at, &mut body);
                self.add(*seq, What::Command(command), body);
            }
            ViewInput::Output { seq, stderr, bytes } => self.output(*seq, *stderr, bytes),
            ViewInput::CommandFinished {
                seq,
                exit,
                cut,
                skipped,
                at,
            } => self.change(*seq, *at, |what, body| {
                if let What::Command(command) = what {
                    command.missing = *skipped;
                    command.cut = *cut;
                    command.finish(body, exit.clone(), *at);
                }
            }),
            ViewInput::TransferStarted {
                seq,
                to_host,
                path,
                size,
                force,
                at: _,
            } => {
                // Whole in every place: a path that is cut reads as another one.
                if self.place().is_none() {
                    return;
                }
                let mut body = Body::default();
                body.whole(Kind::Name, path, Margin::Text);
                let transfer = Transfer {
                    direction: if *to_host {
                        Direction::ToHost
                    } else {
                        Direction::FromHost
                    },
                    size: size.unwrap_or_default(),
                    force: *force,
                    path_rows: body.rows.len(),
                    end: None,
                };
                self.add(*seq, What::Transfer(transfer), body);
            }
            ViewInput::TransferFinished {
                seq,
                result,
                size,
                sha256,
                at,
            } => self.change(*seq, *at, |what, body| {
                if let What::Transfer(transfer) = what {
                    transfer.finish(body, result, *size, *sha256);
                }
            }),
            // Nothing is said of it later, so its number is not kept.
            ViewInput::InfoSent { at: _ } => self.add(0, What::Info, Body::default()),
            ViewInput::SessionEnded { at } => {
                self.over = true;
                self.end_all(*at);
            }
        }
    }

    /// Whether there is a place for one more entry that runs, and whether a command
    /// there is short. If there is none, it is counted.
    ///
    /// Every entry in full began with fewer than [`WORK_RUNNING_FULL`] running, so
    /// there are never more of them than that.
    fn place(&mut self) -> Option<bool> {
        if self.side == Side::Host || self.running.len() < WORK_RUNNING_FULL {
            return Some(false);
        }
        if self.running.len() < WORK_RUNNING_KEPT {
            return Some(true);
        }
        self.not_kept = self.not_kept.saturating_add(1);
        if self.not_kept == 1
            && let Some(standing) = &mut self.standing
            && let Place::Entry(..) | Place::Last(_) = standing.top
        {
            // The row that says so is new above it.
            standing.row += 1;
        }
        None
    }

    fn output(&mut self, seq: u64, stderr: bool, bytes: &[u8]) {
        let count = self.outputs + 1;
        let (side, now) = (self.side, self.now);
        let mut shown = false;
        self.change(seq, now, |what, body| match what {
            What::Command(command) => {
                let before = body.cost();
                match side {
                    Side::Host => command.output(body, stderr, bytes),
                    Side::Helper => command.whole_output(body, stderr, bytes),
                }
                shown = body.cost() != before;
                if shown {
                    command.newest = NonZeroU64::new(count);
                }
            }
            What::Transfer(_) | What::Info => {}
        });
        if shown {
            self.outputs = count;
        }
    }

    fn add(&mut self, seq: u64, what: What, mut body: Body) {
        if self.side == Side::Helper {
            // Nothing is added before the output comes, all at once.
            body.close();
        }
        let still = self.standing.as_ref().map(|_| Still::Unseen);
        let entry = Entry {
            seq,
            what,
            body,
            still,
        };
        let id = self.next;
        self.next += 1;
        if entry.runs() {
            self.running.push(id);
        }
        self.count(id, (0, 0), (entry.rows(self.side, self.now), entry.cost()));
        self.entries.insert(id, entry);
        if self.over {
            // Its begin was on its way when everything was ended.
            self.end_all(self.now);
        }
        self.make_room();
    }

    /// Changes the entry that runs under this number, if there is one. `at` is when it
    /// ended, if that is the change.
    fn change(&mut self, seq: u64, at: Instant, change: impl FnOnce(&mut What, &mut Body)) {
        let runs = |id: &&u64| self.entries.get(id).is_some_and(|entry| entry.seq == seq);
        if let Some(id) = self.running.iter().find(runs).copied() {
            self.change_entry(id, at, change);
        }
    }

    fn change_entry(&mut self, id: u64, at: Instant, change: impl FnOnce(&mut What, &mut Body)) {
        let Some(entry) = self.entries.get_mut(&id) else {
            return;
        };
        let before = (entry.rows(self.side, self.now), entry.cost());
        change(&mut entry.what, &mut entry.body);
        let ended = !entry.runs();
        if ended {
            entry.body.close();
            let has_output = matches!(&entry.what, What::Command(one) if one.newest.is_some());
            self.running.retain(|one| *one != id);
            if has_output {
                self.ended.push_back((id, at));
                if self.ended.len() > ENDED_TOLD {
                    self.ended.pop_front();
                }
            }
        }
        let after = (entry.rows(self.side, self.now), entry.cost());
        self.count(id, before, after);
        self.make_room();
    }

    /// The session is over, and everything it started with it.
    fn end_all(&mut self, at: Instant) {
        for id in self.running.clone() {
            self.change_entry(id, at, |what, body| match what {
                What::Command(command) => command.finish(body, Exit::Killed, at),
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
        if let Some(standing) = &mut self.standing
            && let Place::Entry(top, _) | Place::Last(top) = standing.top
            && id < top
        {
            // Only a drop: nothing else changes what is shown of one.
            standing.row = standing.row + after.0 - before.0;
        }
    }

    /// Drops the oldest entries that have ended until what is kept is within its
    /// bound. What runs stays, and fits.
    fn make_room(&mut self) {
        while self.kept > self.most_kept {
            let ended = self.entries.iter().find(|(_, entry)| !entry.runs());
            let Some((&id, entry)) = ended else { return };
            let size = (entry.rows(self.side, self.now), entry.cost());
            self.entries.remove(&id);
            self.dropped = self.dropped.saturating_add(1);
            let said_at = self.note_rows();
            if let Some(standing) = &mut self.standing
                && let Place::Entry(top, _) | Place::Last(top) = standing.top
                && top == id
            {
                // What was below it is what the person reads on, and the row
                // that says so can be far above that.
                let below = self.entries.range(id..standing.unseen).next();
                if let Some((&next, _)) = below {
                    let row = match standing.top {
                        Place::Entry(_, row) => row,
                        _ => size.0.saturating_sub(1),
                    };
                    standing.top = Place::Entry(next, 0);
                    standing.row = standing.row + size.0 - row;
                } else {
                    standing.top = Place::Dropped;
                    standing.row = said_at;
                }
            }
            if self.dropped == 1
                && let Some(standing) = &mut self.standing
                && let Place::Entry(..) | Place::Last(_) | Place::NotKept = standing.top
            {
                // The row that says so is new above it.
                standing.row += 1;
            }
            self.count(id, size, (0, 0));
        }
    }
}

#[cfg(test)]
mod work_tests;

#[cfg(test)]
pub(crate) mod tests {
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

    /// Scrolls up, to the row that is at this place now.
    fn up(app: &mut App, top: usize) {
        let id = view(app).copy_rows(top..top + 1)[0].id;
        up_to(app, id);
    }

    fn up_to(app: &mut App, id: RowId) {
        let now = view(app).now;
        let top = Some(id);
        app.action(Action::Scrolled { at_end: false, top }, now);
        assert!(!view(app).follows_end());
    }

    fn to_end() -> Action {
        Action::Scrolled {
            at_end: true,
            top: None,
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
    pub(crate) fn draw(row: &Row) -> String {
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
        up(&mut app, 0);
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
    pub(super) fn worst_text() -> String {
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
        up(&mut app, 0);
        assert!(app.revision() > before);
        assert!(!view(&app).follows_end());
        // Nothing is new yet, and time that passes is nothing new.
        app.tick(now + secs(2));
        assert_eq!(news(&app), None);
        app.action(Action::FollowEnd, now + secs(2));
        assert!(view(&app).follows_end());
        up(&mut app, 0);
        let seen = view(&app).copy_rows(0..2);
        for event in [
            started(2, "b"),
            output(1, false, "c"),
            finished(1, Exit::Code(0)),
            HostEvent::InfoSent { seq: 3 },
        ] {
            up(&mut app, 0);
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
            up(&mut app, 0);
            app.event(output(2, false, "d"), now + secs(2));
            // Scrolling there first brings what was hidden.
            app.action(to_end(), now + secs(2));
            assert!(!view(&app).follows_end());
            assert_eq!(news(&app), None);
            app.action(to_end(), now + secs(2));
            assert!(view(&app).follows_end());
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

    fn all_drawn_from(app: &App, row: usize) -> Vec<String> {
        drawn(app).split_off(row)
    }

    /// The top is inside an older command that writes on, and the person reads
    /// what is below that.
    #[test]
    fn scrolled_up_nothing_that_is_shown_moves_or_changes() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a\nb"), now);
        app.event(output(1, false, "half a line"), now);
        app.event(started(2, "read me"), now);
        app.event(push(3, "/a", false), now);
        for top in 0..view(&app).rows() {
            up(&mut app, top);
            let (rows, seen) = (view(&app).rows(), all(&app));
            assert_eq!(view(&app).top(), Some(top));
            let kept = view(&app).kept_bytes();
            let later = now + secs(60);
            for event in [
                output(1, false, " goes on\nx\ny\nz"),
                output(2, true, "p"),
                started(10 + top as u64, "new"),
                output(10 + top as u64, false, "of it"),
                HostEvent::InfoSent { seq: 4 },
                finished(10 + top as u64, Exit::Code(0)),
            ] {
                app.event(event, later);
                assert_eq!(view(&app).rows(), rows);
                assert_eq!(all(&app), seen);
                assert_eq!(view(&app).top(), Some(top));
                assert_eq!(offer(&app, Control::NewActivity), Some(true));
            }
            // It is all there, and counted.
            assert!(view(&app).kept_bytes() > kept + 2 * ENTRY_COST);
            app.action(Action::FollowEnd, later);
            assert!(view(&app).rows() > rows);
            assert_eq!(view(&app).top(), None);
        }
        // Ends too, and output over the bound.
        up(&mut app, 0);
        let seen = all(&app);
        app.event(output(1, false, vec![b'x'; OUTPUT_SHOWN]), now);
        app.event(finished(1, Exit::Code(0)), now);
        app.event(transferred(3, TransferResult::Done), now);
        let reason = EndReason::ConnectionLost;
        app.event(HostEvent::SessionEnded { reason }, now);
        assert_eq!(all(&app), seen);
        app.action(to_end(), now);
        let shown = drawn(&app);
        for row in [
            "# the rest of its output is not shown here",
            "# ended with code 0 · 0.0 s",
            "# written",
            "# stopped",
        ] {
            assert!(shown.contains(&row.to_owned()), "{row}");
        }
    }

    /// The row that says so is not shown, and nothing else has changed.
    #[test]
    fn output_that_is_over_the_bound_is_news_also_without_a_row() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.event(output(1, false, vec![b'x'; OUTPUT_SHOWN]), now);
        up(&mut app, 0);
        let kept = view(&app).kept_bytes();
        app.event(output(1, false, "y"), now);
        assert_eq!(view(&app).kept_bytes(), kept);
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
    }

    #[test]
    fn a_note_that_comes_late_moves_nothing_either() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        up(&mut app, 1);
        let seen = all(&app);
        let directory = "/late".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        assert_eq!((all(&app), view(&app).top()), (seen, Some(1)));
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
        // The next time the person scrolls it is there, above the same row.
        up(&mut app, 1);
        assert_eq!(top(&app), "> a");
        assert_eq!(drawn(&app)[1], "> /late");
        assert_eq!(view(&app).top(), Some(3));
        // A row of a note is found again too.
        up(&mut app, 1);
        assert_eq!(top(&app), "> /late");
    }

    /// What the person saw counts, not what has its place now.
    #[test]
    fn a_row_is_the_one_that_was_drawn_whatever_came_since() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "runs"), now);
        for seq in 2..=4 {
            app.event(started(seq, format!("text {seq}")), now);
            app.event(finished(seq, Exit::Code(0)), now);
        }
        let ids: Vec<_> = all(&app).iter().map(|row| row.id).collect();
        // Three rows for each entry.
        let (first_row, running, second, third) = (ids[0], ids[2], ids[4], ids[7]);
        app.event(output(1, false, "x\ny"), now);
        up_to(&mut app, third);
        assert_eq!((top(&app), view(&app).top()), ("> text 3".into(), Some(9)));
        // Scrolled on while it stands, with more behind what is shown.
        app.event(output(1, false, "\nz"), now);
        up_to(&mut app, second);
        assert_eq!((top(&app), view(&app).top()), ("> text 2".into(), Some(7)));
        // Output goes before this one, and it stays the last.
        up_to(&mut app, running);
        assert_eq!(top(&app), "# running for 0 s …");
        assert_eq!(view(&app).top(), Some(5));
        app.action(Action::FollowEnd, now);
        make_room(&mut app, 1);
        up_to(&mut app, third);
        assert_eq!((top(&app), view(&app).top()), ("> text 3".into(), Some(8)));
        // Its entry went before the person scrolled to it.
        up_to(&mut app, second);
        let next = "# #3 · powershell".to_owned();
        assert_eq!((top(&app), view(&app).top()), (next, Some(7)));
        let gone = "# Earlier entries that are no longer shown here: 1. The log has them.";
        // That row can be scrolled to like any other.
        let said = all(&app)[0].id;
        up_to(&mut app, first_row);
        assert_eq!(view(&app).top(), Some(1));
        up_to(&mut app, said);
        assert_eq!(top(&app), gone);
        app.event(finished(1, Exit::Killed), now);
        up_to(&mut app, running);
        assert_eq!(top(&app), "# stopped");
        // With no row there is nothing to name.
        let mut app = at_live(now);
        let nowhere = Action::Scrolled {
            at_end: false,
            top: None,
        };
        app.action(nowhere, now);
        assert_eq!(view(&app).top(), Some(0));
        app.event(started(1, "a"), now);
        assert_eq!(view(&app).rows(), 0);
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
    }

    #[test]
    fn a_note_that_is_not_there_is_the_first_row_behind_the_notes() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let directory = "/run".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        app.event(active(), now);
        for seq in 1..=2 {
            app.event(started(seq, "a"), now);
            app.event(finished(seq, Exit::Code(0)), now);
        }
        up_to(&mut app, RowId(Place::Note(2)));
        assert_eq!(
            (top(&app), view(&app).top()),
            ("# #1 · powershell".into(), Some(2))
        );
        make_room(&mut app, 1);
        assert_eq!(
            (top(&app), view(&app).top()),
            ("# #2 · powershell".into(), Some(3))
        );
    }

    /// The window can still have a frame of the session before.
    #[test]
    fn a_row_of_another_session_gives_no_place_behind_the_last_one() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        for place in [
            Place::Note(9),
            Place::Dropped,
            Place::Entry(0, 9),
            Place::Entry(9, 0),
            Place::Last(9),
        ] {
            up_to(&mut app, RowId(place));
            assert!(view(&app).top() < Some(3), "{place:?}");
        }
        let mut app = at_approval(now);
        let directory = "/run".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        app.event(active(), now);
        for place in [Place::Entry(9, 0), Place::Dropped] {
            up_to(&mut app, RowId(place));
            assert_eq!(view(&app).top(), Some(1), "{place:?}");
        }
    }

    /// Drops this many of the oldest entries that have ended.
    fn make_room(app: &mut App, entries: usize) {
        let view = app.view_mut().unwrap();
        let ended = view.entries.values().filter(|entry| !entry.runs());
        let cost: usize = ended.take(entries).map(Entry::cost).sum();
        view.most_kept = view.kept - cost;
        view.make_room();
        view.most_kept = VIEW_KEPT_BYTES;
    }

    /// An older one that runs has many rows, and stands between the row about
    /// dropped entries and what the person reads.
    #[test]
    fn what_is_read_stays_in_sight_when_the_entry_above_it_goes() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "runs"), now);
        app.event(output(1, false, "x\n".repeat(5000)), now);
        for seq in 2..=4 {
            app.event(started(seq, format!("text {seq}")), now);
            app.event(finished(seq, Exit::Code(0)), now);
        }
        // The rows of the first: head, text, output, "running". Then the last
        // row of the second, by which the place in it counts.
        up(&mut app, 5003 + 2);
        assert_eq!(top(&app), "# ended with code 0 · 0.0 s");
        let below = all_drawn_from(&app, 5003 + 3);
        make_room(&mut app, 1);
        assert_eq!(top(&app), "# #3 · powershell");
        assert_eq!(view(&app).top(), Some(1 + 5003));
        assert_eq!(all_drawn_from(&app, 1 + 5003), below);
        // Not the first that goes, and from inside.
        up(&mut app, 1 + 5003 + 1);
        make_room(&mut app, 1);
        assert_eq!(top(&app), "# #4 · powershell");
        assert_eq!(view(&app).top(), Some(1 + 5003));
        // None is left below.
        make_room(&mut app, 1);
        assert_eq!(view(&app).top(), Some(0));
        let gone = "# Earlier entries that are no longer shown here: 3. The log has them.";
        assert_eq!(top(&app), gone);
    }

    #[test]
    fn whichever_row_of_an_entry_is_at_the_top_when_it_goes() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "runs"), now);
        app.event(started(2, "goes"), now);
        app.event(started(3, "stays"), now);
        // The row that said how long it was running.
        up(&mut app, 5);
        assert_eq!(top(&app), "# running for 0 s …");
        app.event(finished(2, Exit::Code(0)), now);
        make_room(&mut app, 1);
        assert_eq!(top(&app), "# #3 · powershell");
        assert_eq!(view(&app).top(), Some(4));
        // A row it does not have, of another session.
        app.event(finished(3, Exit::Code(0)), now);
        app.event(started(4, "last"), now);
        up_to(&mut app, RowId(Place::Entry(2, 99)));
        make_room(&mut app, 1);
        assert_eq!(top(&app), "# #4 · powershell");
        assert_eq!(view(&app).top(), Some(4));
    }

    /// The first that goes has none below it, and the one above it goes later.
    #[test]
    fn with_none_left_below_the_row_that_says_so_stays_at_the_top() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "runs"), now);
        app.event(started(2, "goes"), now);
        app.event(finished(2, Exit::Code(0)), now);
        up(&mut app, 4);
        make_room(&mut app, 1);
        assert_eq!(view(&app).top(), Some(0));
        app.event(finished(1, Exit::Code(0)), now);
        make_room(&mut app, 1);
        assert_eq!(view(&app).top(), Some(0));
        let gone = "# Earlier entries that are no longer shown here: 2. The log has them.";
        assert_eq!(drawn(&app), [gone]);
    }

    /// A line that ends adds a row and no text. The window would take its last
    /// row for the end, and go past the new ones without a word.
    #[test]
    fn rows_without_text_are_new_activity_too() {
        let now = Instant::now();
        for more in ["\n", "\r\n", "\n\n\n\n"] {
            let mut app = at_live(now);
            app.event(started(1, "a"), now);
            app.event(output(1, false, "a\n"), now);
            up(&mut app, 0);
            let shown = view(&app).rows();
            app.event(output(1, false, more), now);
            app.event(output(1, false, more), now);
            assert_eq!(offer(&app, Control::NewActivity), Some(true), "{more:?}");
            app.action(Action::FollowEnd, now);
            assert!(view(&app).rows() > shown, "{more:?}");
        }
    }

    /// What the window goes by: its last row is the end if nothing is hidden.
    #[test]
    fn new_activity_is_offered_while_something_is_hidden_and_no_longer() {
        let now = Instant::now();
        let mut app = at_live(now);
        let news = |app: &App| offer(app, Control::NewActivity);
        app.event(started(1, "a"), now);
        up(&mut app, 0);
        app.event(output(1, false, "b"), now);
        assert_eq!(news(&app), Some(true));
        // Down to the last row shown, which is not the end.
        let last = view(&app).rows() - 1;
        up(&mut app, last);
        assert_eq!(news(&app), None);
        assert!(!view(&app).follows_end());
        assert!(drawn(&app).contains(&"  b".to_owned()));
        // Down to the last row again, and it is.
        app.action(to_end(), now);
        assert!(view(&app).follows_end());
    }

    /// The frame was drawn, then came output, and then the scroll to its last
    /// row. The person was told nothing of it, so the view does not go past it.
    #[test]
    fn a_scroll_to_an_end_that_is_none_any_more_is_a_scroll_like_any_other() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.event(output(1, false, "b\nc\n"), now);
        up(&mut app, 0);
        // The frame has the rows from "b" on.
        let seen = all(&app);
        let bottom = Action::Scrolled {
            at_end: true,
            top: Some(seen[2].id),
        };
        assert_eq!(drawn(&app)[2], "  b");
        app.event(output(1, false, "d\ne\n"), now);
        app.event(HostEvent::InfoSent { seq: 2 }, now);
        app.action(bottom.clone(), now);
        assert!(!view(&app).follows_end());
        assert_eq!((top(&app), view(&app).top()), ("  b".into(), Some(2)));
        assert_eq!(all(&app)[..4], seen[..4]);
        assert_eq!(drawn(&app)[4..6], ["  d", "  e"]);
        assert_eq!(view(&app).rows(), seen.len() + 3);
        // It is still from then on, and says so if there is more.
        assert_eq!(offer(&app, Control::NewActivity), None);
        app.event(output(1, false, "f"), now);
        assert_eq!(view(&app).rows(), seen.len() + 3);
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
        app.action(bottom.clone(), now);
        assert!(!view(&app).follows_end());
        // Nothing came in between: the end.
        app.action(bottom.clone(), now);
        assert!(view(&app).follows_end());
        // While it follows, there is nothing to stop at.
        app.event(output(1, false, "g"), now);
        app.action(bottom, now);
        assert!(view(&app).follows_end());
    }

    /// The window drew a view with nothing hidden, or something came since: to the
    /// end is to the end.
    #[test]
    fn to_the_end_follows_it_whether_or_not_something_is_hidden() {
        let now = Instant::now();
        for hidden in [false, true] {
            let mut app = at_live(now);
            app.event(started(1, "a"), now);
            up(&mut app, 0);
            if hidden {
                app.event(output(1, false, "b"), now);
            }
            let offered = offer(&app, Control::NewActivity);
            assert_eq!(offered, hidden.then_some(true));
            app.action(Action::FollowEnd, now);
            assert!(view(&app).follows_end());
            let revision = app.revision();
            app.action(Action::FollowEnd, now);
            assert_eq!(app.revision(), revision);
        }
    }

    /// The last row grows in its place, and no row is added.
    #[test]
    fn text_that_goes_on_in_the_last_row_is_new_activity() {
        let now = Instant::now();
        let mut app = at_live(now);
        app.event(started(1, "a"), now);
        app.event(output(1, false, "a"), now);
        up(&mut app, 0);
        let rows = view(&app).rows();
        app.event(output(1, false, "b"), now);
        assert_eq!(drawn(&app)[2], "  a");
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
        app.action(Action::FollowEnd, now);
        assert_eq!(view(&app).rows(), rows);
        assert_eq!(drawn(&app)[2], "  ab");
    }

    /// An older one can go after it, if it ran longer.
    #[test]
    fn scrolled_to_a_row_that_is_gone_the_row_that_says_so_stays_at_the_top() {
        let now = Instant::now();
        let mut app = at_approval(now);
        let directory = "/run".into();
        app.event(HostEvent::CleanUpUnavailable { directory }, now);
        app.event(active(), now);
        app.event(started(1, "runs"), now);
        app.event(started(2, "goes"), now);
        app.event(finished(2, Exit::Code(0)), now);
        let id = all(&app)[2 + 3 + 1].id;
        make_room(&mut app, 1);
        up_to(&mut app, id);
        assert_eq!(view(&app).top(), Some(2));
        app.event(finished(1, Exit::Code(0)), now);
        make_room(&mut app, 1);
        assert_eq!(view(&app).top(), Some(2));
        let gone = "# Earlier entries that are no longer shown here: 2. The log has them.";
        assert_eq!(top(&app), gone);
    }

    #[test]
    fn what_is_dropped_goes_also_while_the_view_stands_still() {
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
        up(&mut app, 2 + 6 + 1);
        assert_eq!(top(&app), "> text 3");
        let below = all_drawn_from(&app, 9);
        // The first that goes brings the row that says so.
        make_room(&mut app, 1);
        assert_eq!(view(&app).dropped_entries(), 1);
        assert_eq!(view(&app).top(), Some(2 + 1 + 3 + 1));
        assert_eq!(all_drawn_from(&app, 7), below);
        make_room(&mut app, 1);
        let gone = "# Earlier entries that are no longer shown here: 2. The log has them.";
        assert_eq!(top(&app), "# #4 · powershell");
        assert_eq!(all_drawn_from(&app, 6), below[2..]);
        // One that ran when the person scrolled, and one that is not shown.
        up(&mut app, 3);
        app.event(output(1, false, "x\ny"), now);
        app.event(finished(1, Exit::Code(0)), now);
        app.event(HostEvent::InfoSent { seq: 9 }, now);
        assert_eq!(top(&app), "# #1 · powershell");
        make_room(&mut app, 1);
        assert_eq!(top(&app), "# #4 · powershell");
        assert_eq!(drawn(&app)[3..], below[2..]);
        // The one that is not shown cannot take its place.
        make_room(&mut app, 1);
        assert_eq!(top(&app), gone.replace('2', "4"));
        assert_eq!(offer(&app, Control::NewActivity), Some(true));
        make_room(&mut app, 1);
        // Nothing is hidden any more.
        assert_eq!(offer(&app, Control::NewActivity), None);
        assert_eq!(view(&app).dropped_entries(), 5);
        assert_eq!(view(&app).rows(), 3);
        app.action(Action::FollowEnd, now);
        assert_eq!(view(&app).rows(), 3);
        assert_eq!(
            view(&app).kept_bytes(),
            ENTRY_COST + ROW_COST + "/run".len()
        );
    }

    /// Which commands have a newest output, and whether it is new.
    fn told_of(view: &View) -> Vec<(u64, bool)> {
        let told = view.newest_output();
        told.iter().map(|one| (one.command, one.is_new)).collect()
    }

    #[test]
    fn output_is_told_of_while_its_command_runs_and_for_a_moment_after() {
        let now = Instant::now();
        let mut view = View::new(&[], Side::Host, now);
        for seq in [1, 2, 3] {
            view.event(&started(seq, "x"));
        }
        view.event(&output(1, false, "one\n"));
        view.event(&output(2, true, "two\n"));
        assert_eq!(told_of(&view), [(1, true), (2, true)]);
        let count = |view: &View, at: usize| view.newest_output()[at].count;
        assert!(count(&view, 0) < count(&view, 1));
        view.event(&output(1, false, "more"));
        assert!(count(&view, 0) > count(&view, 1));

        view.set_time(now + Duration::from_secs(3600));
        assert_eq!(told_of(&view), [(1, true), (2, true)]);
        view.event(&finished(1, Exit::Code(0)));
        view.event(&finished(3, Exit::Code(0)));
        let ended = now + Duration::from_secs(3600);
        for (after, one) in [
            (Duration::ZERO, Some(true)),
            (OUTPUT_IS_NEW - Duration::from_millis(1), Some(true)),
            (OUTPUT_IS_NEW, Some(false)),
            (OUTPUT_IS_TOLD - Duration::from_millis(1), Some(false)),
            (OUTPUT_IS_TOLD, None),
        ] {
            view.set_time(ended + after);
            let mut told = told_of(&view);
            told.sort_unstable();
            let expected: Vec<_> = one.map(|is_new| (1, is_new)).into_iter().collect();
            assert_eq!(told, [expected, vec![(2, true)]].concat(), "{after:?}");
        }
    }

    /// Of what is not shown nobody can be told where it is.
    #[test]
    fn output_without_a_row_is_none_to_tell_of() {
        let mut view = View::new(&[], Side::Host, Instant::now());
        view.event(&started(1, "x"));
        view.event(&output(1, false, ""));
        // The begin of a character whose rest may come.
        view.event(&output(1, false, "\u{20ac}".as_bytes()[..1].to_vec()));
        assert_eq!(told_of(&view), []);
        view.event(&output(1, false, "x".repeat(OUTPUT_SHOWN + 1)));
        let told = view.newest_output();
        assert_eq!(told.len(), 1);
        view.event(&output(1, false, "over the bound"));
        assert_eq!(view.newest_output(), told);
    }

    #[test]
    fn of_many_commands_that_end_at_once_it_tells_of_the_last_ones() {
        let mut view = View::new(&[], Side::Host, Instant::now());
        view.event(&started(1, "x"));
        view.event(&output(1, false, "it runs"));
        let last = 3000;
        for seq in 2..=last {
            view.event(&started(seq, "x"));
            view.event(&output(seq, false, "x"));
            view.event(&finished(seq, Exit::Code(0)));
        }
        let mut told: Vec<u64> = told_of(&view).iter().map(|(seq, _)| *seq).collect();
        told.sort_unstable();
        let ended = last + 1 - u64::try_from(ENDED_TOLD).unwrap()..=last;
        assert_eq!(told, std::iter::once(1).chain(ended).collect::<Vec<_>>());
    }

    #[test]
    fn output_that_was_dropped_is_not_told_of() {
        let mut view = View::new(&[], Side::Host, Instant::now());
        for seq in [1, 2] {
            view.event(&started(seq, "x"));
            view.event(&output(seq, false, "x"));
            view.event(&finished(seq, Exit::Code(0)));
        }
        assert_eq!(told_of(&view).len(), 2);
        view.most_kept = view.kept;
        view.event(&started(3, "x"));
        assert_eq!(view.dropped_entries(), 1);
        assert_eq!(told_of(&view), [(2, true)]);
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

    fn from(view: &View, row: usize) -> Vec<Row> {
        view.copy_rows(row..usize::MAX)
    }

    /// Every row, by which it is and what it says, but for how long a command
    /// has been running: time that passes is not new.
    fn told(view: &View) -> Vec<(RowId, String)> {
        let say = |row: &Row| match row.text {
            RowText::Program((Text::CommandRunning, _)) => "running".to_owned(),
            _ => draw(row),
        };
        from(view, 0).iter().map(|row| (row.id, say(row))).collect()
    }

    /// What can come between two looks at the view.
    #[derive(Clone, Debug)]
    enum Move {
        Step(Step),
        Note,
        Up(prop::sample::Index),
        ToEnd(prop::sample::Index),
        End,
    }

    /// In few places, with much that adds a row but no text, or nothing at all.
    fn a_move() -> impl Strategy<Value = Move> {
        let place = 0..3usize;
        let chunk = prop_oneof![
            12 => prop::sample::select(vec![
                "\n", "\n", "\n\n", "\r", "\r", "\r\n", "", "x", "\t", "\u{301}",
            ]).prop_map(|text| text.as_bytes().to_vec()),
            // Goes on in the last row.
            12 => prop::sample::select(vec!["x", "yz", "\u{20ac}"])
                .prop_map(|text| text.as_bytes().to_vec()),
            2 => prop::sample::select(b"\xe2\x82\xac".to_vec()).prop_map(|byte| vec![byte]),
            1 => prop::sample::select(vec![OUTPUT_SHOWN, OUTPUT_SHOWN - 1])
                .prop_map(|bytes| vec![b'x'; bytes]),
        ];
        let chunks = prop::collection::vec((prop::bool::weighted(0.2), chunk), 0..3);
        let text = || prop::sample::select(vec!["", "a", "\n", "a\n"]).prop_map(str::to_owned);
        prop_oneof![
            40 => (place.clone(), chunks).prop_map(|(at, chunks)| Move::Step(Step::Output(at, chunks))),
            12 => (place.clone(), text()).prop_map(|(at, text)| Move::Step(Step::Command(at, text))),
            5 => (place.clone(), text()).prop_map(|(at, path)| Move::Step(Step::Transfer(at, path))),
            10 => place.prop_map(|at| Move::Step(Step::End(at))),
            4 => Just(Move::Step(Step::Info)),
            1 => Just(Move::Step(Step::SessionEnd)),
            2 => Just(Move::Note),
            20 => any::<prop::sample::Index>().prop_map(Move::Up),
            8 => any::<prop::sample::Index>().prop_map(Move::ToEnd),
            3 => Just(Move::End),
        ]
    }

    fn is_said(row: &Row) -> bool {
        row.id == RowId(Place::Dropped)
    }

    /// Whether the row can be there still.
    fn is_kept(view: &View, row: &Row) -> bool {
        match row.id.0 {
            Place::Entry(id, _) | Place::Last(id) => view.entries.contains_key(&id),
            Place::Note(_) | Place::Dropped | Place::NotKept | Place::Stop(_) => true,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(192))]

        /// Against a small bound too. Every row from the one at the top on is
        /// compared after every step, by which it is and by what it says.
        #[test]
        fn scrolled_up_every_row_in_sight_stays(
            first in prop::collection::vec(step(), 1..15),
            rounds in prop::collection::vec(
                (any::<prop::sample::Index>(), prop::collection::vec(step(), 0..8)),
                1..6,
            ),
            most_kept in prop_oneof![1 => Just(usize::MAX), 3 => 0usize..40_000],
        ) {
            let now = Instant::now();
            let mut view = View::new(&[], Side::Host, now);
            view.most_kept = most_kept;
            let mut places = Places::default();
            let mut seqs = 1..;
            for step in first {
                play(&mut view, &mut places, seqs.next().unwrap(), step);
            }
            for (at, steps) in rounds {
                // By a frame that was drawn a step ago.
                let drawn = from(&view, 0);
                play(&mut view, &mut places, seqs.next().unwrap(), Step::Info);
                let Some(row) = drawn.get(at.index(drawn.len().max(1))) else {
                    continue;
                };
                view.stand_still(Some(row.id));
                let named = from(&view, view.top().unwrap()).remove(0);
                match row.id.0 {
                    Place::Entry(id, _) | Place::Last(id) if !is_kept(&view, row) => {
                        // The first that is left of those behind it.
                        let next = view.entries.range(id..).next();
                        let next = next.map_or(Place::Dropped, |(id, _)| Place::Entry(*id, 0));
                        prop_assert_eq!(named.id, RowId(next));
                    }
                    // It has ended since, so its last row is another one.
                    Place::Last(id) if !view.running.contains(&id) => {
                        let rows = view.entries[&id].rows(view.side, view.now);
                        prop_assert_eq!(named.id, RowId(Place::Entry(id, rows - 1)));
                    }
                    _ => prop_assert_eq!(named.id, row.id),
                }
                for step in steps {
                    let before = from(&view, view.top().unwrap());
                    view.set_time(view.now + secs(1));
                    play(&mut view, &mut places, seqs.next().unwrap(), step);
                    let mut after = from(&view, view.top().unwrap());
                    if is_kept(&view, &before[0]) {
                        prop_assert_eq!(after[0].id, before[0].id);
                    } else {
                        let next = before.iter().find(|row| !is_said(row) && is_kept(&view, row));
                        match next {
                            Some(next) => prop_assert_eq!(after[0].id, next.id),
                            None => prop_assert!(is_said(&after[0])),
                        }
                        // What stood above the one that went can be behind this.
                        after.retain(|row| before.iter().any(|old| old.id == row.id));
                    }
                    // Its number counts, and it can be new behind a note.
                    let mut before = before;
                    before.retain(|row| !is_said(row) && is_kept(&view, row));
                    after.retain(|row| !is_said(row));
                    prop_assert_eq!(after, before);
                }
            }
        }

        /// New activity is offered if and only if going to the end would show a
        /// row that is not shown now, by which it is or by what it says. What
        /// the end shows is told by a view that never left it.
        #[test]
        fn new_activity_is_just_what_the_end_would_show_and_the_view_does_not(
            moves in prop::collection::vec(a_move(), 1..40),
            most_kept in prop_oneof![1 => Just(usize::MAX), 3 => 0usize..4_000],
        ) {
            let mut now = Instant::now();
            let (mut view, mut twin) = (View::new(&[], Side::Host, now), View::new(&[], Side::Host, now));
            view.most_kept = most_kept;
            twin.most_kept = most_kept;
            let (mut places, mut twins) = (Places::default(), Places::default());
            for (seq, one) in (1..).zip(moves) {
                now += secs(1);
                view.set_time(now);
                twin.set_time(now);
                match one {
                    Move::Step(step) => {
                        play(&mut view, &mut places, seq, step.clone());
                        play(&mut twin, &mut twins, seq, step);
                    }
                    Move::Note => {
                        let row = reach_text::shown_line("/late");
                        let note = Note { sentence: Text::CleanUpUnavailable, rows: vec![row] };
                        view.note(&note);
                        twin.note(&note);
                    }
                    Move::Up(at) => {
                        let rows = from(&view, 0);
                        let row = rows.get(at.index(rows.len().max(1)));
                        view.stand_still(row.map(|row| row.id));
                        prop_assert!(!view.has_news());
                    }
                    Move::ToEnd(at) => {
                        let (rows, before) = (from(&view, 0), told(&view));
                        let row = rows.get(at.index(rows.len().max(1)));
                        let follows = view.follows_end() || !view.has_news();
                        view.scrolled_to_end(row.map(|row| row.id));
                        prop_assert_eq!(view.follows_end(), follows);
                        let after = told(&view);
                        prop_assert_eq!(&after, &told(&twin));
                        // All that was shown is there, in its order. A line can
                        // have gone on, and a command that ran have ended.
                        let mut rest = after.iter();
                        for (id, said) in before {
                            if let Place::Last(_) = id.0 {
                                continue;
                            }
                            prop_assert!(rest.any(|(now, says)| *now == id && says.starts_with(&said)));
                        }
                        if let (Some(row), Some(top)) = (row, view.top()) {
                            let named = from(&view, top).remove(0).id;
                            let same = match row.id.0 {
                                Place::Last(id) => matches!(named.0, Place::Entry(at, _) | Place::Last(at) if at == id),
                                _ => named == row.id,
                            };
                            prop_assert!(same);
                        }
                    }
                    Move::End => {
                        view.follow_end();
                        prop_assert_eq!(told(&view), told(&twin));
                    }
                }
                let shown = told(&view);
                let more = told(&twin).iter().any(|row| !shown.contains(row));
                prop_assert_eq!(view.has_news(), more);
            }
        }

        /// The row it names is there, and is the last one of the output of that
        /// command, whatever was sent.
        #[test]
        fn the_newest_output_is_the_last_row_of_its_command(
            steps in prop::collection::vec(step(), 0..40),
            most_kept in 0usize..40_000,
        ) {
            let mut view = View::new(&[], Side::Host, Instant::now());
            view.most_kept = most_kept;
            let mut places = Places::default();
            for (seq, step) in (1..).zip(steps) {
                play(&mut view, &mut places, seq, step);
                let rows = from(&view, 0);
                let told = view.newest_output();
                let mut newest = std::collections::HashMap::new();
                let mut command = 0;
                for row in &rows {
                    if let RowText::Program((_, values)) = &row.text {
                        // The head of whatever begins here has its number.
                        if let Some((_, Value::Number(number))) = values.first() {
                            command = *number;
                        }
                    } else if matches!(row.of, Margin::Output | Margin::Error) {
                        newest.insert(command, row.id);
                    }
                }
                for one in &told {
                    prop_assert_eq!(newest.get(&one.command), Some(&one.row));
                }
                // None that runs and has output is left out.
                for (seq, ..) in places.iter().flatten() {
                    let is_told = told.iter().any(|one| one.command == *seq);
                    prop_assert_eq!(newest.contains_key(seq), is_told);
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
            let mut view = View::new(&[], Side::Host, now);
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
