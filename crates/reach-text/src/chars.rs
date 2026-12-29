//! Which characters may be shown, and how one that may not is shown.

use std::fmt::Write;

/// Stands for what is not shown.
pub const REPLACEMENT: char = '\u{fffd}';

/// Most combining marks on one character. More would grow over other lines.
const MAX_MARKS: u8 = 2;

/// Whether a character can be shown as it is.
///
/// Not: controls (C0, DEL, C1, and so ESC in every form), line and paragraph
/// separators, bidi controls, and characters without a shape of their own.
#[must_use]
pub fn printable(c: char) -> bool {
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
#[must_use]
pub fn odd_space(c: char) -> bool {
    matches!(
        c,
        '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{2800}' | '\u{3000}'
    )
}

/// Whether a printable character sits on the one before it. The standard library
/// has no name for that, but its `Debug` escaping knows the characters that
/// extend a grapheme.
#[must_use]
pub fn combining(c: char) -> bool {
    // Spaces and quotes are escaped for other reasons.
    !c.is_whitespace() && !matches!(c, '\'' | '"' | '\\') && c.escape_debug().next() == Some('\\')
}

/// What has been put on the character that marks would sit on.
#[derive(Default)]
pub struct Marks {
    /// There is a character of the text for a mark to sit on.
    base: bool,
    carried: u8,
}

impl Marks {
    /// What is shown for `c`, which follows what was passed before.
    pub fn show(&mut self, c: char) -> char {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The values are those terminal mode had before the rules moved here:
    /// `printable`, `odd_space`, `combining`. The last is asked only of a
    /// printable character, so what it says of the others shows nowhere.
    #[test]
    fn the_rules_are_those_of_terminal_mode() {
        // C0, DEL and C1 controls, ASCII, letters, an emoji, quotes, spaces
        // that are not U+0020, combining marks, bidi controls and characters
        // without a shape.
        let table: [(char, bool, bool, bool); 40] = [
            ('\u{0}', false, false, true),
            ('\u{7}', false, false, true),
            ('\u{9}', false, false, false),
            ('\u{a}', false, false, false),
            ('\u{d}', false, false, false),
            ('\u{1b}', false, false, true),
            ('\u{7f}', false, false, true),
            ('\u{80}', false, false, true),
            ('\u{85}', false, false, false),
            ('\u{9b}', false, false, true),
            ('\u{20}', true, false, false),
            ('\u{61}', true, false, false),
            ('\u{e9}', true, false, false),
            ('\u{738b}', true, false, false),
            ('\u{1f600}', true, false, false),
            ('\u{22}', true, false, false),
            ('\u{27}', true, false, false),
            ('\u{5c}', true, false, false),
            ('\u{a0}', true, true, false),
            ('\u{ad}', false, false, true),
            ('\u{301}', true, false, true),
            ('\u{20dd}', true, false, true),
            ('\u{1680}', true, true, false),
            ('\u{2000}', true, true, false),
            ('\u{200a}', true, true, false),
            ('\u{200b}', false, false, true),
            ('\u{200d}', false, false, true),
            ('\u{200f}', false, false, true),
            ('\u{2028}', false, false, false),
            ('\u{202e}', false, false, true),
            ('\u{202f}', true, true, false),
            ('\u{205f}', true, true, false),
            ('\u{2066}', false, false, true),
            ('\u{2800}', true, true, false),
            ('\u{3000}', true, true, false),
            ('\u{3164}', false, false, true),
            ('\u{fe0f}', false, false, true),
            ('\u{feff}', false, false, true),
            ('\u{e0041}', false, false, true),
            ('\u{fffd}', true, false, false),
        ];
        for (c, printed, odd, combines) in table {
            assert_eq!(
                (printable(c), odd_space(c), combining(c)),
                (printed, odd, combines),
                "U+{:04X}",
                u32::from(c)
            );
        }
    }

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

    /// The JSON string of `text`, which has no C0 control here.
    fn json_string(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    #[test]
    fn a_character_carries_two_marks_and_a_mark_needs_a_character() {
        assert_eq!(in_line("\u{301}a"), "\u{fffd}a");
        assert_eq!(
            in_line("a\u{301}\u{302}\u{303}b\u{301}"),
            "a\u{301}\u{302}\u{fffd}b\u{301}"
        );
        // What stands for a hidden character can carry marks like any other.
        assert_eq!(in_line("\u{1b}\u{301}"), "\u{fffd}\u{301}");
    }
}
