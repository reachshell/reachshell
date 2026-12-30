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
    /// As they are at the end of text that was shown.
    pub(crate) fn at_end_of(shown: &str) -> Self {
        let mut carried = 0;
        for c in shown.chars().rev() {
            if carried == MAX_MARKS || !combining(c) {
                break;
            }
            carried += 1;
        }
        Self {
            base: !shown.is_empty(),
            carried,
        }
    }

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

    /// Each range of a rule by its first and last member, with the characters
    /// just outside: before, first, last, after.
    type Edges = (char, char, char, char);

    fn assert_range(rule: fn(char) -> bool, (before, first, last, after): Edges) {
        // The literals are neighbours.
        assert_eq!(u32::from(before) + 1, u32::from(first), "{first:?}");
        assert_eq!(u32::from(last) + 1, u32::from(after), "{last:?}");
        assert!(rule(first), "first of {first:?}..{last:?}");
        assert!(rule(last), "last of {first:?}..{last:?}");
        assert!(!rule(before), "before {first:?}");
        assert!(!rule(after), "after {last:?}");
    }

    #[test]
    fn each_hidden_range_starts_and_ends_where_it_did() {
        // The C0 controls have nothing before them.
        assert!(!printable('\u{0}') && !printable('\u{1f}') && printable('\u{20}'));
        let ranges: [Edges; 22] = [
            ('\u{7e}', '\u{7f}', '\u{9f}', '\u{a0}'),
            ('\u{ac}', '\u{ad}', '\u{ad}', '\u{ae}'),
            ('\u{34e}', '\u{34f}', '\u{34f}', '\u{350}'),
            ('\u{61b}', '\u{61c}', '\u{61c}', '\u{61d}'),
            ('\u{115e}', '\u{115f}', '\u{1160}', '\u{1161}'),
            ('\u{17b3}', '\u{17b4}', '\u{17b5}', '\u{17b6}'),
            ('\u{180a}', '\u{180b}', '\u{180f}', '\u{1810}'),
            ('\u{200a}', '\u{200b}', '\u{200f}', '\u{2010}'),
            ('\u{2027}', '\u{2028}', '\u{202e}', '\u{202f}'),
            ('\u{205f}', '\u{2060}', '\u{206f}', '\u{2070}'),
            ('\u{3163}', '\u{3164}', '\u{3164}', '\u{3165}'),
            ('\u{fdff}', '\u{fe00}', '\u{fe0f}', '\u{fe10}'),
            ('\u{fefe}', '\u{feff}', '\u{feff}', '\u{ff00}'),
            ('\u{ff9f}', '\u{ffa0}', '\u{ffa0}', '\u{ffa1}'),
            ('\u{ffef}', '\u{fff0}', '\u{fffb}', '\u{fffc}'),
            ('\u{110bc}', '\u{110bd}', '\u{110bd}', '\u{110be}'),
            ('\u{1342f}', '\u{13430}', '\u{1345f}', '\u{13460}'),
            ('\u{16fe3}', '\u{16fe4}', '\u{16fe4}', '\u{16fe5}'),
            ('\u{1bc9f}', '\u{1bca0}', '\u{1bca3}', '\u{1bca4}'),
            ('\u{1d158}', '\u{1d159}', '\u{1d159}', '\u{1d15a}'),
            ('\u{1d172}', '\u{1d173}', '\u{1d17a}', '\u{1d17b}'),
            ('\u{dffff}', '\u{e0000}', '\u{e0fff}', '\u{e1000}'),
        ];
        for edges in ranges {
            assert_range(|c| !printable(c), edges);
        }
    }

    #[test]
    fn each_odd_space_range_starts_and_ends_where_it_did() {
        let ranges: [Edges; 7] = [
            ('\u{9f}', '\u{a0}', '\u{a0}', '\u{a1}'),
            ('\u{167f}', '\u{1680}', '\u{1680}', '\u{1681}'),
            ('\u{1fff}', '\u{2000}', '\u{200a}', '\u{200b}'),
            ('\u{202e}', '\u{202f}', '\u{202f}', '\u{2030}'),
            ('\u{205e}', '\u{205f}', '\u{205f}', '\u{2060}'),
            ('\u{27ff}', '\u{2800}', '\u{2800}', '\u{2801}'),
            ('\u{2fff}', '\u{3000}', '\u{3000}', '\u{3001}'),
        ];
        for edges in ranges {
            assert_range(odd_space, edges);
        }
    }

    /// The ranges are the standard library's; these two are enough to see that
    /// marks are still told from letters.
    #[test]
    fn a_block_of_combining_marks_starts_and_ends_where_it_did() {
        let ranges: [Edges; 2] = [
            ('\u{2ff}', '\u{300}', '\u{36f}', '\u{370}'),
            ('\u{482}', '\u{483}', '\u{489}', '\u{48a}'),
        ];
        for edges in ranges {
            assert_range(combining, edges);
        }
    }

    /// Accepted today although nothing, or something without a sure shape, is
    /// drawn for them: format characters that stand before digits, a
    /// noncharacter, private use and unassigned code points. The last three
    /// kinds also count as combining marks.
    #[test]
    fn what_no_range_names_is_shown_as_it_is() {
        for (c, combines) in [
            ('\u{600}', true),
            ('\u{6dd}', true),
            ('\u{70f}', true),
            ('\u{890}', true),
            ('\u{8e2}', true),
            ('\u{110cd}', true),
            ('\u{fffc}', false),
            ('\u{fffe}', true),
            ('\u{e000}', true),
            ('\u{378}', true),
            ('\u{e1000}', true),
            ('\u{10ffff}', true),
        ] {
            assert!(printable(c), "{c:?}");
            assert_eq!(combining(c), combines, "{c:?}");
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
