//! The one way untrusted text reaches the terminal.
//!
//! What a helper or a command wrote is shown to the person who decides about
//! it, so it must not be able to steer the terminal or to look like something
//! the program says. Two things do that: a character is shown only if it is
//! [`printable`], and every line of a block, also each piece of a line that is
//! too long, starts with the marker of the block.

/// Widest line of a block in columns, marker included. A terminal of at least
/// 80 columns then never wraps one by itself.
pub(crate) const BLOCK_WIDTH: usize = 78;

/// Stands for what is not shown.
pub(crate) const REPLACEMENT: char = '\u{fffd}';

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
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        ))
}

/// The most columns a character takes. Which characters beyond ASCII are wide
/// depends on the terminal, so all of them count as two.
pub(crate) fn columns(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

/// One line of the program's own that quotes a foreign text.
pub(crate) fn in_line(text: &str) -> String {
    text.chars()
        .map(|c| if printable(c) { c } else { REPLACEMENT })
        .collect()
}

/// A block of untrusted lines that is being written, piece by piece.
pub(crate) struct Block {
    marker: &'static str,
    /// Columns taken of the open line.
    column: usize,
    open: bool,
    /// The last character was a carriage return.
    returned: bool,
}

impl Block {
    pub(crate) fn new(marker: &'static str) -> Self {
        Self {
            marker,
            column: 0,
            open: false,
            returned: false,
        }
    }

    /// Appends `text` to `out`. A carriage return starts a new line, so that
    /// nothing is written over what is already shown.
    pub(crate) fn push(&mut self, out: &mut String, text: &str) {
        for c in text.chars() {
            if std::mem::take(&mut self.returned) && c != '\n' {
                self.close(out);
            }
            match c {
                '\n' => {
                    self.open(out);
                    self.end_line(out);
                }
                '\r' => self.returned = true,
                '\t' => TAB.chars().for_each(|space| self.put(out, space)),
                c if printable(c) => self.put(out, c),
                _ => self.put(out, REPLACEMENT),
            }
        }
    }

    /// Ends the open line, if there is one.
    pub(crate) fn close(&mut self, out: &mut String) {
        if self.open {
            self.end_line(out);
        }
    }

    fn open(&mut self, out: &mut String) {
        if !self.open {
            out.push_str(self.marker);
            self.column = self.marker.len();
            self.open = true;
        }
    }

    fn end_line(&mut self, out: &mut String) {
        out.push('\n');
        self.open = false;
    }

    fn put(&mut self, out: &mut String, c: char) {
        if self.column + columns(c) > BLOCK_WIDTH {
            self.close(out);
        }
        self.open(out);
        out.push(c);
        self.column += columns(c);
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
