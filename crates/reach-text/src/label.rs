//! The name a helper gives itself, before the host person approves it.

use crate::shown::{Shown, shown_line};

/// Most characters of a label that are shown. The host core cuts at the same
/// length (`reach_proto::limits::MAX_LABEL_CHARS`); this crate depends on no
/// other, so `reach-term`, which sees both, checks that they are equal.
pub const MAX_LABEL_CHARS: usize = 64;

/// A label with more digits than this could spell out a verification code.
const MAX_LABEL_DIGITS: usize = 3;

/// The label as it is shown.
///
/// The helper chose it. It gets no quotation mark that could close the quotes
/// around it, and if it has digits enough for a verification code it gets none:
/// the code has to come from the person, not from the screen.
#[must_use]
pub fn shown_label(label: &str) -> Shown {
    let label = label.chars().take(MAX_LABEL_CHARS);
    let code_like = label.clone().filter(|c| c.is_numeric()).count() > MAX_LABEL_DIGITS;
    let disarmed: String = label
        .map(|c| match c {
            '"' => '\'',
            c if code_like && c.is_numeric() => '#',
            c => c,
        })
        .collect();
    shown_line(&disarmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_is_cut_unquoted_and_loses_its_digits_beyond_three() {
        for (label, shown) in [
            ("anna@laptop 123", "anna@laptop 123"),
            ("1234 x", "#### x"),
            // Digits of other scripts are digits.
            ("12\u{663}\u{b2}", "####"),
            ("a\" (verified)", "a' (verified)"),
            ("a\nb\u{202e}", "a\u{fffd}b\u{fffd}"),
        ] {
            assert_eq!(shown_label(label).as_str(), shown, "{label:?}");
        }
        let long = "é".repeat(MAX_LABEL_CHARS);
        assert_eq!(shown_label(&format!("{long}x")).as_str(), long);
        // Digits that are cut off do not count.
        let long = format!("{}123", "a".repeat(MAX_LABEL_CHARS - 3));
        assert_eq!(shown_label(&format!("{long}4")).as_str(), long);
    }
}
