//! From a stream of untrusted text to lines of [`Shown`].

use crate::chars::{Marks, REPLACEMENT, odd_space};
use crate::shown::Shown;

const TAB: &str = "    ";

/// What a [`Piece::Begin`] counts for in [`cost`].
const BEGIN_COST: usize = 4;

/// Most that a byte of a [`Kind::CommandText`] or a [`Kind::Name`] costs: a
/// sign of three bytes and the line that begins after it. The [`cost`] of such
/// a text is at most [`TEXT_FIXED_COST`] and this for each of its bytes.
pub const COMMAND_BYTE_COST: usize = 7;

/// The same for a [`Kind::Output`]: a tab, or the begin of a line.
pub const OUTPUT_BYTE_COST: usize = 4;

/// What a text costs beside its bytes: its first line, and four bytes to spare.
pub const TEXT_FIXED_COST: usize = 8;

/// What a text is, which decides what of it leaves a sign.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// What a program wrote for a terminal.
    Output,
    /// Shell input: what is shown has to be what runs, so every carriage return
    /// and every [`odd_space`] leaves a sign.
    CommandText,
    /// One name, in which every blank can make it another one's: beside what
    /// leaves a sign in a command, every tab and newline does, and every space
    /// at its end.
    Name,
}

/// How a line began.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Begin {
    /// A line of the text.
    Line,
    /// What follows a carriage return that no newline follows. It gets a line
    /// of its own, so that nothing is written over what is already shown.
    Return,
}

/// A step in showing a text.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
    /// A line begins; the one before it is over.
    Begin(Begin),
    /// More of the line that began last. Never empty.
    Run(Shown),
}

/// Turns one untrusted text, which may arrive in parts, into lines.
///
/// A line begins once there is something to show of it: a character, or the
/// newline that ends it. So a newline or carriage return at the end of a text
/// begins nothing, except that a [name](Kind::Name) which ends in a newline
/// ends with an empty line: that tells the newline from a space there.
pub struct LineStep {
    kind: Kind,
    /// How the next line begins; `None` while one is open.
    next: Option<Begin>,
    /// The character before this one.
    last: Option<char>,
    /// Spaces of a name that are its end unless something follows.
    spaces: usize,
    marks: Marks,
}

impl LineStep {
    #[must_use]
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            next: Some(Begin::Line),
            last: None,
            spaces: 0,
            marks: Marks::default(),
        }
    }

    /// Appends to `out` what `text` adds. However a text is split, the pieces
    /// are the same: a [`Piece::Run`] is joined to one that ends `out`, which
    /// therefore takes the pieces of one text at a time. The pieces of a long
    /// text take many times its size, so it is better pushed in parts, with the
    /// pieces taken out of `out` after each.
    pub fn push(&mut self, text: &str, out: &mut Vec<Piece>) {
        for c in text.chars() {
            if self.kind == Kind::Name && c == ' ' {
                self.spaces += 1;
                continue;
            }
            for _ in 0..std::mem::take(&mut self.spaces) {
                self.step(' ', out);
            }
            self.step(c, out);
        }
    }

    /// Whether nothing more can come into the line that began last: the text
    /// went on to a line that has not begun yet. Also `true` before the first.
    #[must_use]
    pub fn line_is_over(&self) -> bool {
        self.next.is_some()
    }

    /// Appends what is still to be shown once the text is over. What is pushed
    /// after that is another text.
    pub fn finish(&mut self, out: &mut Vec<Piece>) {
        if self.kind == Kind::Name {
            self.finish_name(out);
        }
        *self = Self::new(self.kind);
    }

    fn finish_name(&mut self, out: &mut Vec<Piece>) {
        for _ in 0..std::mem::take(&mut self.spaces) {
            // A tab leaves the sign that a space at the end has to leave.
            self.step('\t', out);
        }
        if self.last == Some('\n') {
            self.open(out);
        }
    }

    fn step(&mut self, c: char, out: &mut Vec<Piece>) {
        if self.last.replace(c) == Some('\r') && c != '\n' {
            self.end_line(Begin::Return);
        }
        let exact = self.kind != Kind::Output;
        match c {
            '\n' => {
                if self.kind == Kind::Name {
                    self.put(REPLACEMENT, out);
                }
                self.open(out);
                self.end_line(Begin::Line);
            }
            '\r' => {
                if exact {
                    self.put(REPLACEMENT, out);
                }
            }
            '\t' if self.kind == Kind::Name => self.put(REPLACEMENT, out),
            '\t' => TAB.chars().for_each(|space| self.put(space, out)),
            c if exact && odd_space(c) => self.put(REPLACEMENT, out),
            c => self.put(c, out),
        }
    }

    fn end_line(&mut self, next: Begin) {
        self.next = Some(next);
        self.marks = Marks::default();
    }

    /// Begins the next line, unless one is open.
    fn open(&mut self, out: &mut Vec<Piece>) {
        if let Some(begin) = self.next.take() {
            out.push(Piece::Begin(begin));
        }
    }

    fn put(&mut self, c: char, out: &mut Vec<Piece>) {
        self.open(out);
        if let Some(Piece::Run(run)) = out.last_mut() {
            run.show(&mut self.marks, c);
        } else {
            let mut run = Shown::new();
            run.show(&mut self.marks, c);
            out.push(Piece::Run(run));
        }
    }
}

/// What these pieces cost once they are kept as one text with the place where
/// each line begins: the bytes of every run, and four for every begin. The
/// pieces themselves take far more, as each run is an allocation of its own.
#[must_use]
pub fn cost(pieces: &[Piece]) -> usize {
    pieces
        .iter()
        .map(|piece| match piece {
            Piece::Begin(_) => BEGIN_COST,
            Piece::Run(run) => run.len(),
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shown_line;

    fn run(text: &str) -> Piece {
        Piece::Run(shown_line(text))
    }

    const LINE: Piece = Piece::Begin(Begin::Line);
    const RETURN: Piece = Piece::Begin(Begin::Return);

    /// The pieces of a text that arrives in these parts.
    fn pieces(kind: Kind, parts: &[&str]) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut step = LineStep::new(kind);
        for part in parts {
            step.push(part, &mut out);
        }
        step.finish(&mut out);
        out
    }

    #[test]
    fn a_lone_carriage_return_in_a_command_is_a_sign_and_a_new_line() {
        let expected = [LINE, run("a\u{fffd}"), RETURN, run("b")];
        assert_eq!(pieces(Kind::CommandText, &["a\rb"]), expected);
        assert_eq!(pieces(Kind::CommandText, &["a\r", "b"]), expected);
        assert_eq!(
            pieces(Kind::Output, &["a\rb"]),
            [LINE, run("a"), RETURN, run("b")]
        );
    }

    #[test]
    fn a_carriage_return_before_a_newline_ends_one_line_and_leaves_its_sign_in_a_command() {
        for parts in [&["a\r\nb"][..], &["a\r", "\nb"]] {
            assert_eq!(
                pieces(Kind::CommandText, parts),
                [LINE, run("a\u{fffd}"), LINE, run("b")]
            );
            assert_eq!(
                pieces(Kind::Output, parts),
                [LINE, run("a"), LINE, run("b")]
            );
        }
    }

    /// A line begins with what is in it, so nothing is begun behind the last
    /// newline or carriage return of an output or a command.
    #[test]
    fn a_line_break_at_the_end_begins_nothing() {
        assert_eq!(pieces(Kind::Output, &["a\n"]), [LINE, run("a")]);
        assert_eq!(pieces(Kind::Output, &["a\r"]), [LINE, run("a")]);
        assert_eq!(pieces(Kind::CommandText, &["a\n"]), [LINE, run("a")]);
        assert_eq!(
            pieces(Kind::CommandText, &["a\r"]),
            [LINE, run("a\u{fffd}")]
        );
        for kind in [Kind::Output, Kind::CommandText, Kind::Name] {
            assert_eq!(pieces(kind, &[""]), []);
        }
    }

    /// A newline ends a line also where nothing is in it; a carriage return
    /// that shows nothing goes back over an empty line without a trace.
    #[test]
    fn an_empty_line_is_begun_by_the_newline_that_ends_it() {
        assert_eq!(
            pieces(Kind::Output, &["\n\na"]),
            [LINE, LINE, LINE, run("a")]
        );
        assert_eq!(pieces(Kind::Output, &["\ra"]), [RETURN, run("a")]);
        assert_eq!(pieces(Kind::Output, &["\n\ra"]), [LINE, RETURN, run("a")]);
        assert_eq!(
            pieces(Kind::Output, &["a\r\rb"]),
            [LINE, run("a"), RETURN, run("b")]
        );
        assert_eq!(
            pieces(Kind::Output, &["a\r\r\nb"]),
            [LINE, run("a"), RETURN, LINE, run("b")]
        );
    }

    #[test]
    fn a_line_is_over_before_the_next_one_begins() {
        for (text, over) in [
            ("", true),
            ("a", false),
            ("a\n", true),
            // A newline may still follow, and end this line.
            ("a\r", false),
            ("a\r\r", true),
            ("a\nb", false),
        ] {
            let mut step = LineStep::new(Kind::Output);
            step.push(text, &mut Vec::new());
            assert_eq!(step.line_is_over(), over, "{text:?}");
        }
    }

    #[test]
    fn a_name_shows_its_newline_as_a_sign_and_goes_on_in_a_new_line() {
        assert_eq!(
            pieces(Kind::Name, &["/a\nb\t\n"]),
            [
                LINE,
                run("/a\u{fffd}"),
                LINE,
                run("b\u{fffd}\u{fffd}"),
                LINE
            ]
        );
    }

    #[test]
    fn a_names_final_spaces_are_signs() {
        for parts in [&["/a b  "][..], &["/a ", "b ", " "]] {
            assert_eq!(
                pieces(Kind::Name, parts),
                [LINE, run("/a b\u{fffd}\u{fffd}")]
            );
        }
        assert_eq!(
            pieces(Kind::Name, &["/a\n "]),
            [LINE, run("/a\u{fffd}"), LINE, run("\u{fffd}")]
        );
        assert_eq!(
            pieces(Kind::Name, &["/a\r ", "b"]),
            [LINE, run("/a\u{fffd}"), RETURN, run(" b")]
        );
        // They mean nothing at the end of a command.
        assert_eq!(pieces(Kind::CommandText, &["a "]), [LINE, run("a ")]);
    }

    #[test]
    fn an_odd_space_is_a_sign_where_a_shell_or_a_file_system_reads_it() {
        assert_eq!(pieces(Kind::Output, &["a\u{a0}"]), [LINE, run("a\u{a0}")]);
        for kind in [Kind::CommandText, Kind::Name] {
            assert_eq!(pieces(kind, &["a\u{a0}"]), [LINE, run("a\u{fffd}")]);
        }
    }

    #[test]
    fn output_keeps_tabs_as_four_spaces() {
        for kind in [Kind::Output, Kind::CommandText] {
            assert_eq!(pieces(kind, &["a\tb\t"]), [LINE, run("a    b    ")]);
        }
    }

    #[test]
    fn marks_are_counted_over_the_parts_and_never_over_a_line() {
        assert_eq!(
            pieces(Kind::Output, &["a\u{301}", "\u{301}\u{301}\n\u{301}"]),
            [LINE, run("a\u{301}\u{301}\u{fffd}"), LINE, run("\u{fffd}")]
        );
        // The character before the line's begin has room for a mark.
        assert_eq!(
            pieces(Kind::Output, &["a\n\u{301}"]),
            [LINE, run("a"), LINE, run("\u{fffd}")]
        );
    }

    /// The worst texts there are for each kind, and their neighbours: a sign or
    /// four spaces for each byte, and a line that begins for each byte. Costs
    /// and bounds are literals, so that no constant can move unseen.
    #[test]
    fn the_worst_texts_cost_exactly_this_much() {
        const N: usize = 1000;
        for (kind, unit, one, many) in [
            // Four spaces each, all in one line.
            (Kind::Output, "\t", 8, 4004),
            // Each tab in a line of its own.
            (Kind::Output, "\n\t", 12, 8004),
            (Kind::Output, "\n", 4, 4000),
            // Goes back over nothing.
            (Kind::Output, "\r", 0, 0),
            (Kind::Output, "\u{1b}", 7, 3004),
            // A sign each, and a line that begins after it.
            (Kind::CommandText, "\r", 7, 7000),
            (Kind::CommandText, "\n\r", 11, 7004),
            (Kind::CommandText, "\r\t", 15, 11_004),
            (Kind::CommandText, "\n", 4, 4000),
            (Kind::CommandText, "\t", 8, 4004),
            (Kind::CommandText, "\u{a0}", 7, 3004),
            // The same, and the empty line at the end.
            (Kind::Name, "\n", 11, 7004),
            (Kind::Name, "\r", 7, 7000),
            (Kind::Name, "\r\n", 14, 10_004),
            (Kind::Name, "\t", 7, 3004),
            (Kind::Name, " ", 7, 3004),
        ] {
            assert_eq!(cost(&pieces(kind, &[unit])), one, "{kind:?} {unit:?}");
            let text = unit.repeat(N);
            assert_eq!(cost(&pieces(kind, &[&text])), many, "{kind:?} {unit:?}");
        }
        // What is allowed for the worst of each: the 4004 and 7004 above, and
        // four bytes that no text needs.
        assert_eq!(TEXT_FIXED_COST + N * OUTPUT_BYTE_COST, 4008);
        assert_eq!(TEXT_FIXED_COST + N * COMMAND_BYTE_COST, 7008);
    }

    #[test]
    fn a_step_starts_afresh_once_it_is_finished() {
        for kind in [Kind::Output, Kind::CommandText, Kind::Name] {
            let mut step = LineStep::new(kind);
            step.push("a\u{301}\r", &mut Vec::new());
            step.finish(&mut Vec::new());
            let mut out = Vec::new();
            step.push("\u{301}b", &mut out);
            assert_eq!(out, [LINE, run("\u{fffd}b")], "{kind:?}");
        }
    }

    #[test]
    fn a_cost_is_the_bytes_and_four_for_every_begin() {
        assert_eq!(cost(&[]), 0);
        assert_eq!(cost(&[LINE, run("a\u{fffd}"), RETURN, run("bc"), LINE]), 18);
    }
}
