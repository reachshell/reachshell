//! What holds for every untrusted text, however hostile and however it arrives.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use proptest::prelude::*;
use reach_text::{
    COMMAND_BYTE_COST, Kind, LineStep, OUTPUT_BYTE_COST, Piece, Shown, TEXT_FIXED_COST, combining,
    cost, printable, shown_label, shown_line, shown_name,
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
            '\u{7f}', '\u{9b}', '\u{a0}', '\u{3000}', '\u{200b}',
            '\u{202e}', '\u{2066}', '\u{2069}', '\u{5d0}', '"', '1', '\u{663}',
        ]),
        5 => prop::sample::select(vec!['\u{301}', '\u{302}', '\u{20dd}']),
        // Without a fixed look. The standard library takes most for marks.
        2 => prop::sample::select(vec![
            '\u{e000}', '\u{10fffd}', '\u{fdd0}', '\u{ffff}', '\u{378}', '\u{600}', '\u{fffc}',
        ]),
        2 => prop::char::range('a', 'z'),
        1 => any::<char>(),
    ]
}

fn hostile_text() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => prop::collection::vec(hostile_char(), 0..120)
            .prop_map(|chars| chars.into_iter().collect()),
        // Only one that repeats costs as much for every byte as any can.
        1 => (hostile_char(), 0usize..120).prop_map(|(c, n)| c.to_string().repeat(n)),
    ]
}

/// Whether `c` is for private use or a noncharacter, told by its number and not
/// by the rules under test.
fn private_or_noncharacter(c: char) -> bool {
    let c = u32::from(c);
    (0xe000..=0xf8ff).contains(&c)
        || c >= 0xf0000
        || (0xfdd0..=0xfdef).contains(&c)
        || c & 0xfffe == 0xfffe
}

/// Most marks in a row, each on the one before it.
fn stacked(text: &Shown) -> usize {
    let (mut most, mut now) = (0, 0);
    for c in text.as_str().chars() {
        now = if combining(c) { now + 1 } else { 0 };
        most = most.max(now);
    }
    most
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
            let mut begun = false;
            for piece in pieces(kind, [text.as_str()]) {
                if let Piece::Run(run) = piece {
                    prop_assert!(!run.is_empty());
                    prop_assert!(!begun || !run.as_str().starts_with(combining), "{:?}", run);
                    shown.push(run);
                    begun = false;
                } else {
                    begun = true;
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
            prop_assert!(!text.as_str().contains(private_or_noncharacter), "{:?}", text);
            prop_assert!(stacked(&text) <= 2, "{:?}", text);
        }
    }

    #[test]
    fn parts_joined_in_any_order_stay_shown_text(
        texts in prop::collection::vec(hostile_text(), 1..4),
        cuts in prop::collection::vec((any::<prop::sample::Index>(), 0usize..60, 0usize..12), 0..20),
    ) {
        let texts: Vec<Shown> = texts.iter().map(|text| shown_line(text)).collect();
        let mut joined = Shown::new();
        for (which, from, length) in cuts {
            let part = which.get(&texts).part(from..from + length);
            prop_assert!(stacked(&part) <= 2);
            let sum = joined.len() + part.len();
            joined.push(&part);
            // Two marks of two bytes that became signs of three.
            prop_assert!(joined.len() <= sum + 2);
        }
        prop_assert!(joined.as_str().chars().all(printable), "{:?}", joined);
        prop_assert!(stacked(&joined) <= 2, "{:?}", joined);
    }

    #[test]
    fn a_text_joined_from_its_parts_in_order_is_the_same(
        text in hostile_text(),
        mut cuts in prop::collection::vec(0usize..400, 0..8),
    ) {
        let text = shown_line(&text);
        cuts.extend([0, text.len()]);
        cuts.sort_unstable();
        let mut joined = Shown::new();
        for ends in cuts.windows(2) {
            joined.push(&text.part(ends[0]..ends[1]));
        }
        prop_assert_eq!(joined, text);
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
