//! Which characters may be shown, and how one that may not is shown.

use std::fmt::Write;

use crate::assigned::assigned;

/// Stands for what is not shown.
pub const REPLACEMENT: char = '\u{fffd}';

/// Most combining marks on one character. More would grow over other lines.
const MAX_MARKS: u8 = 2;

/// Whether a character can be shown as it is.
///
/// Not: controls (C0, DEL, C1, and so ESC in every form), line and paragraph
/// separators, bidi controls and every other format character, characters
/// without a shape of their own, and those without a fixed one, which a font
/// may draw as a box, as nothing or as anything: private use, noncharacters,
/// the object replacement character and what Unicode has not assigned.
///
/// Assigned means in the version of Unicode the table in `assigned.rs` is of. A
/// character that a later version adds is not shown until the table is updated.
#[must_use]
pub fn printable(c: char) -> bool {
    !hidden(c) && assigned(c)
}

/// Whether an assigned character is one that is not shown.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{600}'..='\u{605}'
                | '\u{61c}'
                | '\u{6dd}'
                | '\u{70f}'
                | '\u{890}'..='\u{891}'
                | '\u{8e2}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{e000}'..='\u{f8ff}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffc}'
                | '\u{110bd}'
                | '\u{110cd}'
                | '\u{13430}'..='\u{1345f}'
                | '\u{16fe4}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d159}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
                | '\u{f0000}'..='\u{ffffd}'
                | '\u{100000}'..='\u{10fffd}'
        )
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
/// extend a grapheme. It escapes much that is not printable too, so this is
/// true of an unassigned character: ask [`printable`] first.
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
        let ranges: [Edges; 30] = [
            ('\u{7e}', '\u{7f}', '\u{9f}', '\u{a0}'),
            ('\u{ac}', '\u{ad}', '\u{ad}', '\u{ae}'),
            ('\u{34e}', '\u{34f}', '\u{34f}', '\u{350}'),
            ('\u{5ff}', '\u{600}', '\u{605}', '\u{606}'),
            ('\u{61b}', '\u{61c}', '\u{61c}', '\u{61d}'),
            ('\u{6dc}', '\u{6dd}', '\u{6dd}', '\u{6de}'),
            ('\u{70e}', '\u{70f}', '\u{70f}', '\u{710}'),
            ('\u{88f}', '\u{890}', '\u{891}', '\u{892}'),
            ('\u{8e1}', '\u{8e2}', '\u{8e2}', '\u{8e3}'),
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
            ('\u{ffef}', '\u{fff0}', '\u{fffc}', '\u{fffd}'),
            ('\u{110bc}', '\u{110bd}', '\u{110bd}', '\u{110be}'),
            ('\u{110cc}', '\u{110cd}', '\u{110cd}', '\u{110ce}'),
            ('\u{1342f}', '\u{13430}', '\u{1345f}', '\u{13460}'),
            ('\u{16fe3}', '\u{16fe4}', '\u{16fe4}', '\u{16fe5}'),
            ('\u{1bc9f}', '\u{1bca0}', '\u{1bca3}', '\u{1bca4}'),
            ('\u{1d158}', '\u{1d159}', '\u{1d159}', '\u{1d15a}'),
            ('\u{1d172}', '\u{1d173}', '\u{1d17a}', '\u{1d17b}'),
            ('\u{dffff}', '\u{e0000}', '\u{e0fff}', '\u{e1000}'),
            ('\u{effff}', '\u{f0000}', '\u{ffffd}', '\u{ffffe}'),
            ('\u{fffff}', '\u{100000}', '\u{10fffd}', '\u{10fffe}'),
        ];
        // Those beside a range that are not shown for another reason. Named here
        // and not looked up, so that an error in the table is seen.
        let unassigned = [
            '\u{5ff}',
            '\u{70e}',
            '\u{892}',
            '\u{fefe}',
            '\u{ff00}',
            '\u{ffef}',
            '\u{110cc}',
            '\u{110ce}',
            '\u{16fe5}',
            '\u{1bca4}',
            '\u{dffff}',
            '\u{e1000}',
            '\u{effff}',
            '\u{ffffe}',
            '\u{fffff}',
            '\u{10fffe}',
        ];
        for edges in ranges {
            assert_range(hidden, edges);
            // Whatever the table of assigned characters says of them.
            assert!(!printable(edges.1) && !printable(edges.2), "{edges:?}");
            for beside in [edges.0, edges.3] {
                let shown = !unassigned.contains(&beside);
                assert_eq!(printable(beside), shown, "{beside:?}");
            }
        }
        // Private use, which has the surrogates before it, no characters.
        assert!(hidden('\u{e000}') && hidden('\u{f8ff}'));
        assert!(!hidden('\u{d7ff}') && !hidden('\u{f900}'));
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

    /// What has no fixed appearance: each range by its first and last member,
    /// and whether the characters just outside are shown.
    #[test]
    fn a_character_without_a_fixed_look_is_not_shown() {
        type Range = ((char, bool), char, char, (char, bool));
        let ranges: [Range; 15] = [
            // Format characters. What is before the first is not assigned.
            (('\u{5ff}', false), '\u{600}', '\u{605}', ('\u{606}', true)),
            (('\u{6dc}', true), '\u{6dd}', '\u{6dd}', ('\u{6de}', true)),
            (('\u{70d}', true), '\u{70e}', '\u{70f}', ('\u{710}', true)),
            (('\u{88f}', true), '\u{890}', '\u{891}', ('\u{892}', false)),
            (('\u{8e1}', true), '\u{8e2}', '\u{8e2}', ('\u{8e3}', true)),
            (
                ('\u{110cc}', false),
                '\u{110cd}',
                '\u{110cd}',
                ('\u{110ce}', false),
            ),
            // The object replacement character, after the hidden ones before it.
            (
                ('\u{ffee}', true),
                '\u{ffef}',
                '\u{fffc}',
                ('\u{fffd}', true),
            ),
            // Private use. Before the first are the surrogates, no characters.
            (
                ('\u{d7fb}', true),
                '\u{d7fc}',
                '\u{f8ff}',
                ('\u{f900}', true),
            ),
            // Noncharacters, beside those that end a plane.
            (
                ('\u{fdcf}', true),
                '\u{fdd0}',
                '\u{fdef}',
                ('\u{fdf0}', true),
            ),
            // Unassigned, in the first planes and in the last that has text.
            (('\u{377}', true), '\u{378}', '\u{379}', ('\u{37a}', true)),
            (('\u{52f}', true), '\u{530}', '\u{530}', ('\u{531}', true)),
            (
                ('\u{2fd5}', true),
                '\u{2fd6}',
                '\u{2fef}',
                ('\u{2ff0}', true),
            ),
            (
                ('\u{1fbfa}', true),
                '\u{1fbfb}',
                '\u{1ffff}',
                ('\u{20000}', true),
            ),
            (
                ('\u{2a6df}', true),
                '\u{2a6e0}',
                '\u{2a6ff}',
                ('\u{2a700}', true),
            ),
            (
                ('\u{33479}', true),
                '\u{3347a}',
                '\u{3cfff}',
                ('\u{3d000}', true),
            ),
        ];
        for ((before, before_shown), first, last, (after, after_shown)) in ranges {
            for c in first..=last {
                assert!(!printable(c), "{c:?}");
            }
            assert_eq!(printable(before), before_shown, "{before:?}");
            assert_eq!(printable(after), after_shown, "{after:?}");
        }
        // To the end there are only tags, variation selectors and private use.
        assert!(printable('\u{3fc3f}'));
        assert!(('\u{3fc40}'..=char::MAX).all(|c| !printable(c)));
    }

    #[test]
    fn no_private_character_and_no_noncharacter_is_shown() {
        for (first, last) in [
            ('\u{e000}', '\u{f8ff}'),
            ('\u{f0000}', '\u{ffffd}'),
            ('\u{100000}', '\u{10fffd}'),
            ('\u{fdd0}', '\u{fdef}'),
        ] {
            assert!((first..=last).all(|c| !printable(c)), "{first:?}");
        }
        for plane in 0..=16 {
            for end in [0xfffe, 0xffff] {
                let c = char::from_u32(plane * 0x10000 + end).unwrap();
                assert!(!printable(c), "{c:?}");
            }
        }
    }

    /// An error in the table of assigned characters must not hide real text.
    /// Joiners and variation selectors are left out: they are never shown.
    #[test]
    fn everyday_text_is_shown_as_it_is() {
        for text in [
            "Zażółć gęślą jaźń, Ærøskøbing, Đà Nẵng, œuvre, ß ẞ",
            "e\u{301} o\u{302}\u{301} n\u{303}",
            "Ελληνικά ἀρχή, Русский Ёлка Ґанок, Հայերեն, ქართული",
            "العربية گچپژ ۱۲۳، مُحَمَّد",
            "עברית שָׁלוֹם",
            "हिन्दी नमस्ते १२३, বাংলা, ਪੰਜਾਬੀ, தமிழ், తెలుగు, മലയാളം, සිංහල",
            "ภาษาไทย ที่นี่, ລາວ, မြန်မာ, ខ្មែរ, བོད་ཡིག, አማርኛ, ᏣᎳᎩ, ᠮᠣᠩᠭᠣᠯ",
            "한국어 \u{1112}\u{1161}\u{11ab}, ひらがな カタカナ ｶﾀｶﾅ が, ㄅㄆㄇ",
            "漢字 简体 繁體 王 々 〇 「」、。Ａ１",
            // One of each extension block A to J.
            "\u{3400}\u{20bb7}\u{2a700}\u{2b740}\u{2b820}\u{2ceb0}\u{30000}\u{31350}\u{2ebf0}\u{323b0}",
            "🙂 👍🏽 👋🏿 🇩🇪 🚀 🧑🏻 🫠 🫩 ❤ ☂",
            "€ ₹ ₿ № ™ © ½ ² ≤ ∑ √ → ⇒ ─│┌┘█▒ ✓ ✗ • … – — “” ‘’ «» ⠋⠙⠹ 𝐀 𝔸",
        ] {
            assert_eq!(in_line(text), text);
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
        // Escaped, not replaced: private use, noncharacters, not assigned.
        assert_eq!(
            escape_json("\"\u{e000}\u{ffff}\u{378}\u{600}\u{fffc}\u{10ffff}\""),
            r#""\ue000\uffff\u0378\u0600\ufffc\udbff\udfff""#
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
        // The standard library takes these for marks; they are not shown, and
        // each can carry marks.
        for c in ['\u{e000}', '\u{378}', '\u{fffe}', '\u{600}'] {
            assert_eq!(
                in_line(&format!("a\u{301}\u{302}{c}\u{301}\u{302}\u{303}")),
                "a\u{301}\u{302}\u{fffd}\u{301}\u{302}\u{fffd}",
                "{c:?}"
            );
        }
    }
}
