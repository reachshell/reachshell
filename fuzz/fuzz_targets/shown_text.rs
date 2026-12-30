//! What a helper or a command wrote, on its way to the host person's screen. The
//! first byte says where the rest is cut in two, as if it arrived in two parts.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_text::{
    COMMAND_BYTE_COST, Kind, LineStep, OUTPUT_BYTE_COST, Piece, TEXT_FIXED_COST, Utf8, cost,
    printable,
};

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
            if let Piece::Run(run) = piece {
                assert!(run.as_str().chars().all(printable), "{kind:?}: {run:?}");
            }
        }
        assert!(cost(&pieces) <= TEXT_FIXED_COST + text.len() * per_byte);
        assert_eq!(show(kind, &[bytes]).1, pieces, "{kind:?}");
    }
});
