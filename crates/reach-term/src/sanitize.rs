//! The one way untrusted text reaches the terminal.
//!
//! What a helper or a command wrote is shown to the person who decides about
//! it, so it must not be able to steer the terminal or to look like something
//! the program says. So a character is shown only if it is [`printable`], every
//! line of a block starts with a marker of the block, which also tells a new line
//! from the rest of a long one, the text behind the marker is isolated so that
//! right-to-left letters stay inside it, and a character carries at most
//! [`MAX_MARKS`] combining marks.

use std::fmt::Write;

/// Widest line of a block in columns, marker included. A terminal of at least
/// 80 columns then never wraps one by itself.
pub(crate) const BLOCK_WIDTH: usize = 78;

/// Stands for what is not shown.
pub(crate) const REPLACEMENT: char = '\u{fffd}';

/// Most combining marks on one character. More would grow over other lines.
pub(crate) const MAX_MARKS: u8 = 2;

/// Put around untrusted text, so that it cannot reorder what is beside it.
pub(crate) const ISOLATE: char = '\u{2068}';
pub(crate) const END_ISOLATE: char = '\u{2069}';

const TAB: &str = "    ";

/// Whether a character can be shown as it is.
///
/// Not: controls (C0, DEL, C1, and so ESC in every form), line and paragraph
/// separators, bidi controls, and characters without a shape of their own.
pub(crate) fn printable(c: char) -> bool {
    !(c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{110bd}'
                | '\u{13430}'..='\u{1345f}'
                | '\u{16fe4}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d159}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        ))
}

/// Whether a printable character is drawn as a blank while a shell takes it as
/// part of a word: the space separators other than U+0020, and the blank
/// braille pattern.
fn odd_space(c: char) -> bool {
    matches!(
        c,
        '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{2800}' | '\u{3000}'
    )
}

/// The most columns a character takes. Which characters beyond ASCII are wide
/// depends on the terminal, so all of them count as two.
pub(crate) fn columns(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

/// Whether a printable character sits on the one before it. The standard library
/// has no name for that, but its `Debug` escaping knows the characters that
/// extend a grapheme.
fn combining(c: char) -> bool {
    // Spaces and quotes are escaped for other reasons.
    !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\') && c.escape_debug().next() == Some('\\')
}

/// What has been put on the character that marks would sit on.
#[derive(Default)]
pub(crate) struct Marks {
    /// There is a character of the text for a mark to sit on.
    base: bool,
    carried: u8,
}

impl Marks {
    /// What is shown for `c`, which follows what was passed before.
    pub(crate) fn show(&mut self, c: char) -> char {
        if !printable(c) {
            *self = Self {
                base: true,
                carried: 0,
            };
            REPLACEMENT
        } else if !combining(c) {
            *self = Self {
                base: true,
                carried: 0,
            };
            c
        } else if self.base && self.carried < MAX_MARKS {
            self.carried += 1;
            c
        } else {
            REPLACEMENT
        }
    }
}

/// A foreign text as it can stand in one line of the program's own.
#[must_use]
pub fn in_line(text: &str) -> String {
    let mut marks = Marks::default();
    text.chars().map(|c| marks.show(c)).collect()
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

/// A JSON document on one line, as a serializer writes it, with every character
/// that is not [`printable`] written as an escape. It says the same: such a
/// character can only be inside a string.
#[must_use]
pub fn escape_json(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if printable(c) {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                // Writing to a `String` cannot fail.
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out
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

/// Bytes that arrive in pieces, read as UTF-8. What is not UTF-8 is replaced,
/// so that a raw C1 byte never reaches the terminal.
#[derive(Default)]
pub(crate) struct Utf8 {
    /// The start of a character whose rest has not arrived.
    partial: Vec<u8>,
}

impl Utf8 {
    pub(crate) fn decode(&mut self, bytes: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.partial);
        input.extend_from_slice(bytes);
        let mut text = String::with_capacity(input.len());
        let mut chunks = input.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            text.push_str(chunk.valid());
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            let cut_off = chunks.peek().is_none()
                && std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none());
            if cut_off {
                self.partial = invalid.to_vec();
            } else {
                text.push(REPLACEMENT);
            }
        }
        text
    }

    /// What is left when no more bytes come.
    pub(crate) fn finish(&mut self) -> &'static str {
        if std::mem::take(&mut self.partial).is_empty() {
            ""
        } else {
            "\u{fffd}"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_json_says_the_same_with_nothing_that_is_not_printable() {
        let text = "a\u{7f}\u{9b}\u{202e}\u{2028}\u{e0041} é \\ \" 王";
        let json = json_string(text);
        let escaped = escape_json(&json);
        assert_eq!(
            escaped,
            "\"a\\u007f\\u009b\\u202e\\u2028\\udb40\\udc41 é \\\\ \\\" 王\""
        );
    }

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

    /// The JSON string of `text`, which has no C0 control here.
    fn json_string(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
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
