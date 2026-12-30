//! The one way untrusted text reaches the terminal.
//!
//! What a helper or a command wrote is shown to the person who decides about
//! it, so it must not be able to steer the terminal or to look like something
//! the program says. So [`reach_text`] turns it into lines of characters that
//! may be shown, every line of a block starts with a marker of the block, which
//! also tells a new line from the rest of a long one, and the text behind the
//! marker is isolated so that right-to-left letters stay inside it.

use reach_text::{Begin, Kind, LineStep, Marks, Piece, shown_name};

/// Widest line of a block in columns, marker included. A terminal of at least
/// 80 columns then never wraps one by itself.
pub(crate) const BLOCK_WIDTH: usize = 78;

/// Put around untrusted text, so that it cannot reorder what is beside it.
pub(crate) const ISOLATE: char = '\u{2068}';
pub(crate) const END_ISOLATE: char = '\u{2069}';

/// Most bytes of a text that are taken through the line step at once, so that
/// the lines of a long one are not all held beside it. No test sees this one:
/// the text on the screen is the same without it, and only memory would show it.
const STEP: usize = 4096;

/// The most columns a character takes. Which characters beyond ASCII are wide
/// depends on the terminal, so all of them count as two.
pub(crate) fn columns(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

/// A foreign path or name as it can stand in one line of the program's own, by
/// the rule of [`shown_name`]. One that is not all ASCII is isolated, so that
/// right-to-left letters turn nothing round beside it; an isolate around every
/// other would only be in the way of whoever copies it.
#[must_use]
pub fn name_in_line(name: &str) -> String {
    let shown = shown_name(name);
    let shown = shown.as_str();
    if name.is_ascii() {
        shown.to_owned()
    } else {
        format!("{ISOLATE}{shown}{END_ISOLATE}")
    }
}

/// How the lines of a block start: all three are of the same width.
pub(crate) struct Markers {
    /// A line of the text.
    pub(crate) line: &'static str,
    /// The rest of a line that is too long for one.
    pub(crate) wrapped: &'static str,
    /// What follows a carriage return that no newline follows.
    pub(crate) returned: &'static str,
    /// Which characters leave a sign.
    pub(crate) kind: Kind,
}

/// A block of untrusted lines that is being written, piece by piece.
pub(crate) struct Block {
    markers: &'static Markers,
    step: LineStep,
    /// Columns taken of the open line.
    column: usize,
    open: bool,
    /// The open line has text, and so an isolate to end.
    isolated: bool,
    /// Counted again here, because a mark that would start a wrapped line has
    /// nothing to sit on.
    marks: Marks,
}

impl Block {
    pub(crate) fn new(markers: &'static Markers) -> Self {
        Self {
            markers,
            step: LineStep::new(markers.kind),
            column: 0,
            open: false,
            isolated: false,
            marks: Marks::default(),
        }
    }

    /// Appends `text` to `out`.
    pub(crate) fn push(&mut self, out: &mut String, text: &str) {
        let mut pieces = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let (now, later) = rest.split_at(rest.floor_char_boundary(STEP));
            self.step.push(now, &mut pieces);
            self.write(out, &mut pieces);
            rest = later;
        }
        // The next line begins with what is in it, but this one ends at once.
        if self.step.line_is_over() {
            self.close(out);
        }
    }

    /// Ends the text, and the open line with it.
    pub(crate) fn finish(&mut self, out: &mut String) {
        let mut pieces = Vec::new();
        self.step.finish(&mut pieces);
        self.write(out, &mut pieces);
        self.close(out);
    }

    fn write(&mut self, out: &mut String, pieces: &mut Vec<Piece>) {
        for piece in pieces.drain(..) {
            match piece {
                Piece::Begin(Begin::Line) => self.start(out, self.markers.line),
                Piece::Begin(Begin::Return) => self.start(out, self.markers.returned),
                Piece::Run(run) => run.as_str().chars().for_each(|c| self.put(out, c)),
            }
        }
    }

    /// Ends the open line, if there is one, and starts another.
    fn start(&mut self, out: &mut String, marker: &'static str) {
        self.close(out);
        out.push_str(marker);
        self.column = marker.len();
        self.open = true;
    }

    /// Ends the open line, if there is one.
    fn close(&mut self, out: &mut String) {
        if !self.open {
            return;
        }
        if self.isolated {
            out.push(END_ISOLATE);
        }
        out.push('\n');
        self.open = false;
        self.isolated = false;
        self.marks = Marks::default();
    }

    fn put(&mut self, out: &mut String, c: char) {
        // What a mark is replaced by is as wide as the mark.
        if self.column + columns(c) > BLOCK_WIDTH {
            self.start(out, self.markers.wrapped);
        }
        if !self.isolated {
            out.push(ISOLATE);
            self.isolated = true;
        }
        out.push(self.marks.show(c));
        self.column += columns(c);
    }
}

#[cfg(test)]
mod tests {
    use reach_text::Utf8;

    use super::*;

    /// Every blank that the live view gives a sign has one here, too.
    #[test]
    fn a_name_in_a_line_hides_no_blank_and_turns_nothing_round() {
        for (name, shown) in [
            ("/a b", "/a b"),
            ("/a ", "/a\u{fffd}"),
            ("  ", "\u{fffd}\u{fffd}"),
            ("/a\tb\r\n", "/a\u{fffd}b\u{fffd}\u{fffd}"),
            ("\u{3000}", "\u{2068}\u{fffd}\u{2069}"),
            ("/\u{5d0} ", "\u{2068}/\u{5d0}\u{fffd}\u{2069}"),
            ("a\u{2069}b", "\u{2068}a\u{fffd}b\u{2069}"),
        ] {
            assert_eq!(name_in_line(name), shown, "{name:?}");
        }
    }

    static OUTPUT: Markers = Markers {
        line: "    ",
        wrapped: "   +",
        returned: "   ^",
        kind: Kind::Output,
    };

    /// The mark has its character in the text, but not in the line it is in.
    #[test]
    fn a_mark_does_not_start_a_wrapped_line() {
        let mut out = String::new();
        let full = "x".repeat(BLOCK_WIDTH - 4);
        Block::new(&OUTPUT).push(&mut out, &format!("{full}\u{301}\u{301}y"));
        assert_eq!(
            out,
            format!("    \u{2068}{full}\u{2069}\n   +\u{2068}\u{fffd}\u{fffd}y")
        );
    }

    /// Output may stop there for long, and its last line is whole.
    #[test]
    fn a_line_is_ended_with_its_newline_and_not_with_the_next_line() {
        let mut out = String::new();
        let mut block = Block::new(&OUTPUT);
        block.push(&mut out, "a\n\r");
        assert_eq!(out, "    \u{2068}a\u{2069}\n");
        block.finish(&mut out);
        assert_eq!(out, "    \u{2068}a\u{2069}\n");
    }

    /// The other side of everything that is left out: text with nothing to
    /// hide is shown as it was written, behind its marker.
    #[test]
    fn ordinary_text_is_shown_as_it_is() {
        static MARKERS: Markers = Markers {
            line: "> ",
            wrapped: ">+",
            returned: ">^",
            kind: Kind::CommandText,
        };
        let text = Utf8::default().decode("ls -l 'e\u{301}'\n".as_bytes());
        let mut out = String::new();
        Block::new(&MARKERS).push(&mut out, &text);
        assert_eq!(out, "> \u{2068}ls -l 'e\u{301}'\u{2069}\n");
    }
}
