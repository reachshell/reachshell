//! What a helper or a command wrote, on its way to the host person's screen. The
//! first byte says where the rest is cut in two, as if it arrived in two parts.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_text::{
    COMMAND_BYTE_COST, Kind, LineStep, OUTPUT_BYTE_COST, Piece, Shown, TEXT_FIXED_COST, Utf8,
    combining, cost, printable, shown_label, shown_line, shown_name,
};

/// Whether `c` is for private use, a noncharacter or in the planes where nothing
/// with a shape is assigned. Told by its number, so that it does not rest on the
/// table behind `printable`, which refuses these and all else unassigned.
fn without_a_fixed_look(c: char) -> bool {
    let c = u32::from(c);
    (0xe000..=0xf8ff).contains(&c)
        || (0xfdd0..=0xfdef).contains(&c)
        || c & 0xfffe == 0xfffe
        || c >= 0x40000
}

/// Every character may be shown and has a fixed look, and none carries more
/// than two marks.
fn check(shown: &Shown) {
    let mut marks = 0;
    for c in shown.as_str().chars() {
        assert!(printable(c), "{shown:?}");
        assert!(!without_a_fixed_look(c), "{shown:?}");
        marks = if combining(c) { marks + 1 } else { 0 };
        assert!(marks <= 2, "{shown:?}");
    }
}

/// The text of all parts, and what is shown of it.
fn show(kind: Kind, parts: &[&[u8]]) -> (String, Vec<Piece>) {
    let mut decoder = Utf8::default();
    let mut step = LineStep::new(kind);
    let mut text = String::new();
    let mut pieces = Vec::new();
    for part in parts {
        let part = decoder.decode(part);
        step.push(&part, &mut pieces);
        text.push_str(&part);
    }
    let rest = decoder.finish();
    step.push(rest, &mut pieces);
    text.push_str(rest);
    step.finish(&mut pieces);
    (text, pieces)
}

fuzz_target!(|data: &[u8]| {
    let Some((&at, bytes)) = data.split_first() else {
        return;
    };
    let (head, tail) = bytes.split_at(usize::from(at).min(bytes.len()));
    for (kind, per_byte) in [
        (Kind::Output, OUTPUT_BYTE_COST),
        (Kind::CommandText, COMMAND_BYTE_COST),
        (Kind::Name, COMMAND_BYTE_COST),
    ] {
        let (text, pieces) = show(kind, &[head, tail]);
        for piece in &pieces {
            // A run follows its begin, so nothing here is before its marks.
            if let Piece::Run(run) = piece {
                check(run);
                assert!(!run.as_str().starts_with(combining), "{kind:?}: {run:?}");
            }
        }
        for shown in [shown_line(&text), shown_name(&text), shown_label(&text)] {
            check(&shown);
        }
        assert!(cost(&pieces) <= TEXT_FIXED_COST + text.len() * per_byte);
        assert_eq!(show(kind, &[bytes]).1, pieces, "{kind:?}");
    }
});
