//! Text that went through the rules, as a type.

use std::ops::Range;

use crate::chars::{Marks, REPLACEMENT, combining, in_line, odd_space};

/// Text that may be drawn: every character of it is
/// [`printable`](crate::printable), and none carries more than two marks.
///
/// There is no way in for text that did not go through the rules: no public
/// constructor takes one, and there is no conversion from a string. So what
/// takes a `Shown` cannot be handed what a helper or a command wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown(String);

impl Shown {
    /// Nothing.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Joins shown text to the end of this one, which gives shown text.
    ///
    /// Marks that begin `more`, cut from their character by
    /// [`part`](Self::part) or by taking the pieces of a
    /// [`LineStep`](crate::LineStep) one by one, are counted with those at the
    /// end of this text, and one too many is a sign. So is each of them if this
    /// text is empty: they have nothing to sit on, as in terminal mode, where a
    /// mark never starts a line.
    ///
    /// Consecutive parts of one text, joined in order, give that stretch of the
    /// text again, unless the first of them begins with a mark and goes onto an
    /// empty text. Otherwise a sign can be a byte longer than its mark, and
    /// `more` begins with at most two: the length grows by at most
    /// `more.len() + 2`.
    pub fn push(&mut self, more: &Self) {
        let rest = more.0.trim_start_matches(combining);
        let mut marks = Marks::at_end_of(&self.0);
        for mark in more.0.chars().take_while(|c| combining(*c)) {
            self.show(&mut marks, mark);
        }
        self.0.push_str(rest);
    }

    /// A copy of these bytes, each end moved back to the start of the character
    /// it is in and into the text; empty if the end is not behind the start. It
    /// may begin with up to two marks whose character is before the cut; joined
    /// to an empty text they become signs (see [`push`](Self::push)).
    #[must_use]
    pub fn part(&self, bytes: Range<usize>) -> Self {
        let from = self.0.floor_char_boundary(bytes.start);
        let to = self.0.floor_char_boundary(bytes.end);
        Self(self.0.get(from..to).unwrap_or_default().to_owned())
    }

    /// Adds what the rules show for `c`; the one way for a raw character.
    pub(crate) fn show(&mut self, marks: &mut Marks, c: char) {
        self.0.push(marks.show(c));
    }
}

/// A foreign text as it can stand in one line, as [`in_line`] gives it.
#[must_use]
pub fn shown_line(text: &str) -> Shown {
    Shown(in_line(text))
}

/// A foreign path or name in one line, as strictly as
/// [`Kind::Name`](crate::Kind::Name) shows it: every blank that could make it
/// another name leaves a sign (a tab, a newline, a carriage return, an
/// [`odd_space`], a space at the end). A newline begins no line here.
#[must_use]
pub fn shown_name(name: &str) -> Shown {
    let body = name.trim_end_matches(' ');
    let blanks = name.len().saturating_sub(body.len());
    let signs = |c| if odd_space(c) { REPLACEMENT } else { c };
    let marked: String = body
        .chars()
        .map(signs)
        .chain(std::iter::repeat_n(REPLACEMENT, blanks))
        .collect();
    shown_line(&marked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_name_is_one_line() {
        for (name, shown) in [
            ("/a\nb", "/a\u{fffd}b"),
            ("/a b  ", "/a b\u{fffd}\u{fffd}"),
            ("/a\tb\r\n", "/a\u{fffd}b\u{fffd}\u{fffd}"),
            ("/a\u{a0}b", "/a\u{fffd}b"),
        ] {
            assert_eq!(shown_name(name).as_str(), shown, "{name:?}");
        }
    }

    #[test]
    fn joined_parts_stack_no_marks() {
        let marks = shown_line("a\u{301}\u{302}").part(1..5);
        assert_eq!(marks.as_str(), "\u{301}\u{302}");
        let mut text = shown_line("a");
        for _ in 0..5 {
            text.push(&marks);
        }
        let signs = "\u{fffd}\u{fffd}";
        assert_eq!(
            text.as_str(),
            format!("a\u{301}\u{302}{signs}\u{301}\u{302}{signs}\u{301}\u{302}")
        );
        // One mark leaves room for one more.
        let mut text = shown_line("a\u{301}");
        text.push(&marks);
        assert_eq!(text.as_str(), "a\u{301}\u{301}\u{fffd}");
    }

    /// Terminal mode shows a sign for a mark that would start a line.
    #[test]
    fn a_mark_that_starts_a_text_is_a_sign() {
        let mut text = Shown::new();
        text.push(&shown_line("a\u{301}\u{302}b\u{301}").part(1..99));
        assert_eq!(text.as_str(), "\u{fffd}\u{fffd}b\u{301}");
    }

    #[test]
    fn shown_text_is_joined_and_cut_between_characters() {
        let mut text = Shown::new();
        assert!(text.is_empty());
        assert_eq!(text, Shown::default());
        text.push(&shown_line("aé"));
        text.push(&shown_line("\u{1b}b"));
        assert!(!text.is_empty());
        assert_eq!(text.as_str(), "aé\u{fffd}b");
        assert_eq!(text.len(), 7);
        // Both ends move back to the start of the character they are in.
        assert_eq!(text.part(1..4).as_str(), "é");
        assert_eq!(text.part(2..6).as_str(), "é\u{fffd}");
        // No end lies outside, and none before its start.
        assert_eq!(text.part(3..99).as_str(), "\u{fffd}b");
        assert_eq!(text.part(50..99), Shown::new());
        let (from, to) = (3, 1);
        assert_eq!(text.part(from..to), Shown::new());
    }
}
