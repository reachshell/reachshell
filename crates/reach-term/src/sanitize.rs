//! The one way untrusted text reaches the terminal.
//!
//! What a helper or a command wrote is shown to the person who decides about
//! it, so it must not be able to steer the terminal or to look like something
//! the program says. So a character is shown only as [`reach_text`] allows,
//! every line of a block starts with a marker of the block, which also tells a
//! new line from the rest of a long one, and the text behind the marker is
//! isolated so that right-to-left letters stay inside it.

use reach_text::{Marks, REPLACEMENT, in_line, odd_space, printable};

/// Widest line of a block in columns, marker included. A terminal of at least
/// 80 columns then never wraps one by itself.
pub(crate) const BLOCK_WIDTH: usize = 78;

/// Put around untrusted text, so that it cannot reorder what is beside it.
pub(crate) const ISOLATE: char = '\u{2068}';
pub(crate) const END_ISOLATE: char = '\u{2069}';

const TAB: &str = "    ";

/// The most columns a character takes. Which characters beyond ASCII are wide
/// depends on the terminal, so all of them count as two.
pub(crate) fn columns(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

/// A foreign path or name as it can stand in one line of the program's own, as
/// strictly as the live view shows it: every blank that could make it another
/// name leaves a sign (a tab, a newline, a carriage return, an [`odd_space`], a
/// space at the end). One that is not all ASCII is isolated, so that
/// right-to-left letters turn nothing round beside it; an isolate around every
/// other would only be in the way of whoever copies it.
#[must_use]
pub fn name_in_line(name: &str) -> String {
    let body = name.trim_end_matches(' ');
    let blanks = name.len().saturating_sub(body.len());
    let signs = |c| if odd_space(c) { REPLACEMENT } else { c };
    let shown: String = body
        .chars()
        .map(signs)
        .chain(std::iter::repeat_n(REPLACEMENT, blanks))
        .collect();
    let shown = in_line(&shown);
    if name.is_ascii() {
        shown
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
    /// The block is shell input, and what it shows has to be what runs: every
    /// carriage return and every [`odd_space`] leaves a sign.
    pub(crate) exact: bool,
    /// The block is one name, in which every blank can make it another one's:
    /// every tab and newline leaves a sign, and so does every space at its end
    /// (see [`Block::push_name`]).
    pub(crate) name: bool,
}

/// A block of untrusted lines that is being written, piece by piece.
pub(crate) struct Block {
    markers: &'static Markers,
    /// The marker of the next line.
    next: &'static str,
    /// Columns taken of the open line.
    column: usize,
    open: bool,
    /// The open line has text, and so an isolate to end.
    isolated: bool,
    /// The last character was a carriage return.
    returned: bool,
    marks: Marks,
}

impl Block {
    pub(crate) fn new(markers: &'static Markers) -> Self {
        Self {
            markers,
            next: markers.line,
            column: 0,
            open: false,
            isolated: false,
            returned: false,
            marks: Marks::default(),
        }
    }

    /// Appends `text` to `out`. A carriage return that no newline follows
    /// starts a new line, so that nothing is written over what is already
    /// shown; in an [exact](Markers::exact) block it is also shown itself.
    pub(crate) fn push(&mut self, out: &mut String, text: &str) {
        for c in text.chars() {
            if std::mem::take(&mut self.returned) && c != '\n' {
                self.close(out);
                self.next = self.markers.returned;
            }
            match c {
                '\t' if self.markers.name => self.put(out, REPLACEMENT),
                '\n' => {
                    if self.markers.name {
                        self.put(out, REPLACEMENT);
                    }
                    self.open(out);
                    self.close(out);
                    self.next = self.markers.line;
                }
                '\r' => {
                    if self.markers.exact {
                        self.put(out, REPLACEMENT);
                    }
                    self.returned = true;
                }
                '\t' => TAB.chars().for_each(|space| self.put(out, space)),
                c if self.markers.exact && odd_space(c) => self.put(out, REPLACEMENT),
                c => self.put(out, c),
            }
        }
    }

    /// Writes a whole [name](Markers::name) and ends the block. A newline at
    /// its end is followed by an empty line, which tells it from a space
    /// there.
    pub(crate) fn push_name(&mut self, out: &mut String, name: &str) {
        let body = name.trim_end_matches(' ');
        self.push(out, body);
        // A tab leaves the sign that a space at the end has to leave.
        self.push(out, &"\t".repeat(name.len() - body.len()));
        if name.ends_with('\n') {
            self.open(out);
        }
        self.close(out);
    }

    /// Ends the open line, if there is one.
    pub(crate) fn close(&mut self, out: &mut String) {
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

    fn open(&mut self, out: &mut String) {
        if !self.open {
            out.push_str(self.next);
            self.column = self.next.len();
            self.open = true;
        }
    }

    fn put(&mut self, out: &mut String, c: char) {
        let wide = if printable(c) { columns(c) } else { 2 };
        if self.open && self.column + wide > BLOCK_WIDTH {
            self.close(out);
            self.next = self.markers.wrapped;
        }
        self.open(out);
        if !self.isolated {
            out.push(ISOLATE);
            self.isolated = true;
        }
        let shown = self.marks.show(c);
        out.push(shown);
        self.column += columns(shown);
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

    /// The other side of everything that is left out: text with nothing to
    /// hide is shown as it was written, behind its marker.
    #[test]
    fn ordinary_text_is_shown_as_it_is() {
        static MARKERS: Markers = Markers {
            line: "> ",
            wrapped: ">+",
            returned: ">^",
            exact: true,
            name: false,
        };
        let text = Utf8::default().decode("ls -l 'e\u{301}'\n".as_bytes());
        let mut out = String::new();
        Block::new(&MARKERS).push(&mut out, &text);
        assert_eq!(out, "> \u{2068}ls -l 'e\u{301}'\u{2069}\n");
    }
}
