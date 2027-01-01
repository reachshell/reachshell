//! Output as it arrives, in pieces of bytes.

use crate::chars::REPLACEMENT;

/// Bytes that arrive in pieces, read as UTF-8. What is not UTF-8 is replaced,
/// so that a raw C1 byte never reaches a screen. The result is still untrusted;
/// it has to pass [`LineStep`](crate::LineStep), [`in_line`](crate::in_line) or
/// [`Marks`](crate::Marks) before it is shown.
#[derive(Default)]
pub struct Utf8 {
    /// The start of a character whose rest has not arrived.
    partial: Vec<u8>,
}

impl Utf8 {
    #[must_use]
    pub fn decode(&mut self, bytes: &[u8]) -> String {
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
    pub fn finish(&mut self) -> &'static str {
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
    fn a_character_cut_in_two_arrives_whole_and_one_that_never_ends_is_replaced() {
        let mut decoder = Utf8::default();
        assert_eq!(decoder.decode(b"a\xe2\x82"), "a");
        assert_eq!(decoder.decode(b"\xac\x9bb\xe2"), "\u{20ac}\u{fffd}b");
        assert_eq!(decoder.finish(), "\u{fffd}");
        assert_eq!(decoder.finish(), "");
        // Not cut off: the last byte can never start a character.
        assert_eq!(Utf8::default().decode(b"\x9b"), "\u{fffd}");
        // Not cut off: something follows.
        assert_eq!(Utf8::default().decode(b"\xe2a"), "\u{fffd}a");
    }
}
