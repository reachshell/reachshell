//! What holds for every untrusted text, however hostile and however it arrives.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use proptest::prelude::*;
use reach_text::{
    COMMAND_BYTE_COST, Kind, LineStep, OUTPUT_BYTE_COST, Piece, TEXT_FIXED_COST, cost, printable,
    shown_label, shown_line, shown_name,
};

const KINDS: [Kind; 3] = [Kind::Output, Kind::CommandText, Kind::Name];

/// Mostly what the rules treat in a way of its own.
fn hostile_char() -> impl Strategy<Value = char> {
    prop_oneof![
        3 => Just('\r'),
        3 => Just('\n'),
        2 => Just('\t'),
        2 => Just(' '),
        1 => (0u8..0x20).prop_map(char::from),
        2 => prop::sample::select(vec![
            '\u{7f}', '\u{9b}', '\u{a0}', '\u{3000}', '\u{301}', '\u{302}', '\u{200b}',
            '\u{202e}', '\u{2066}', '\u{2069}', '\u{5d0}', '"', '1', '\u{663}',
        ]),
        2 => prop::char::range('a', 'z'),
        1 => any::<char>(),
    ]
}

fn hostile_text() -> impl Strategy<Value = String> {
    prop::collection::vec(hostile_char(), 0..120).prop_map(|chars| chars.into_iter().collect())
}

fn pieces<'a>(kind: Kind, parts: impl IntoIterator<Item = &'a str>) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut step = LineStep::new(kind);
    for part in parts {
        step.push(part, &mut out);
    }
    step.finish(&mut out);
    out
}

proptest! {
    #[test]
    fn any_split_of_the_text_gives_the_same_pieces(
        parts in prop::collection::vec(
            prop::collection::vec(hostile_char(), 0..6)
                .prop_map(|chars| chars.into_iter().collect::<String>()),
            0..20,
        ),
    ) {
        let whole = parts.concat();
        for kind in KINDS {
            prop_assert_eq!(
                pieces(kind, [whole.as_str()]),
                pieces(kind, parts.iter().map(String::as_str)),
                "{:?}", kind
            );
        }
    }

    #[test]
    fn nothing_shown_is_outside_printable(
        text in hostile_text(),
        (from, to) in (0usize..400, 0usize..400),
    ) {
        let mut shown = vec![shown_line(&text), shown_name(&text), shown_label(&text)];
        for kind in KINDS {
            for piece in pieces(kind, [text.as_str()]) {
                if let Piece::Run(run) = piece {
                    prop_assert!(!run.is_empty());
                    shown.push(run);
                }
            }
        }
        let mut joined = shown[0].clone();
        for text in &shown {
            joined.push(text);
        }
        shown.push(joined.part(from..to));
        shown.push(joined);
        for text in shown {
            prop_assert!(text.as_str().chars().all(printable), "{:?}", text);
        }
    }

    #[test]
    fn the_cost_of_a_text_stays_under_the_bound(text in hostile_text()) {
        for (kind, per_byte) in [
            (Kind::Output, OUTPUT_BYTE_COST),
            (Kind::CommandText, COMMAND_BYTE_COST),
            (Kind::Name, COMMAND_BYTE_COST),
        ] {
            let cost = cost(&pieces(kind, [text.as_str()]));
            prop_assert!(cost <= TEXT_FIXED_COST + text.len() * per_byte, "{:?}: {}", kind, cost);
        }
    }
}
