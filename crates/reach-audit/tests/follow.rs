//! The following reader against `verify_reader`, over logs cut into any pieces.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use data_encoding::HEXLOWER;
use proptest::prelude::*;
use reach_audit::{AuditError, FollowError, Follower, Record, Side, verify_reader};
use sha2::{Digest, Sha256};

fn opened() -> Record {
    Record::SessionOpened {
        side: Side::Helper,
        session_id: "00112233445566778899aabbccddeeff".into(),
        host_key: "host".into(),
        device_key: "device".into(),
        helper_label: "Dana \"d\" \u{e9}\n".into(),
        verification_code: "123456".into(),
        relay: "wss://relay.example".into(),
        elevated: None,
        version: "0.1.0".into(),
    }
}

fn any_record() -> impl Strategy<Value = Record> {
    prop_oneof![
        1 => Just(opened()),
        4 => (any::<u64>(), ".{0,20}").prop_map(|(seq, text)| Record::CommandStarted {
            seq,
            shell: "sh".into(),
            text,
            text_sha256: "0".repeat(64),
        }),
        4 => any::<u64>().prop_map(|seq| Record::InfoSent { seq }),
        1 => Just(Record::SessionClosed { reason: "r".into() }),
    ]
}

/// What was done to a good log.
#[derive(Debug, Clone)]
enum Damage {
    None,
    /// One bit is another one.
    Flip(prop::sample::Index, u8),
    /// Everything from here on is gone.
    Cut(prop::sample::Index),
    /// This line is gone.
    Dropped(prop::sample::Index),
}

fn any_damage() -> impl Strategy<Value = Damage> {
    prop_oneof![
        2 => Just(Damage::None),
        2 => (any::<prop::sample::Index>(), 0..8_u8).prop_map(|(at, bit)| Damage::Flip(at, bit)),
        1 => any::<prop::sample::Index>().prop_map(Damage::Cut),
        1 => any::<prop::sample::Index>().prop_map(Damage::Dropped),
    ]
}

/// Logs as the writer makes them, and damaged ones.
fn logs() -> impl Strategy<Value = Vec<u8>> {
    let records = prop::collection::vec((any::<u64>(), any_record()), 0..8);
    (any::<bool>(), records, any_damage()).prop_map(|(begins, mut records, damage)| {
        if begins {
            records.insert(0, (0, opened()));
        }
        let mut last = [0; 32];
        let mut lines = Vec::new();
        for (time, record) in records {
            let prev = HEXLOWER.encode(&last);
            let record = serde_json::to_string(&record).unwrap();
            let line = format!(r#"{{"prev":"{prev}","time":{time},"record":{record}}}"#);
            last = Sha256::digest(&line).into();
            lines.push(line + "\n");
        }
        if let Damage::Dropped(at) = &damage
            && !lines.is_empty()
        {
            lines.remove(at.index(lines.len()));
        }
        let mut log = lines.concat().into_bytes();
        match damage {
            Damage::Flip(at, bit) if !log.is_empty() => {
                let at = at.index(log.len());
                log[at] ^= 1 << bit;
            }
            Damage::Cut(at) => log.truncate(at.index(log.len() + 1)),
            _ => {}
        }
        log
    })
}

/// How long the pieces are, over and over.
fn cuts() -> impl Strategy<Value = Vec<usize>> {
    prop::collection::vec(prop_oneof![0..4_usize, 0..1_000_usize], 1..20)
        .prop_filter("never gets on", |cuts| cuts.iter().any(|cut| *cut > 0))
}

/// What the follower has to give for `log`, by what `verify_reader` says of it: the
/// records, and the error if one has to come. The fuzz target `audit_log` has the
/// same rule.
fn expected(log: &[u8]) -> (Vec<(u64, Record)>, Option<FollowError>) {
    let lines: Vec<&[u8]> = log.split_inclusive(|byte| *byte == b'\n').collect();
    let (mut records, mut error) = match verify_reader(log) {
        Ok(verified) => (verified.records, None),
        // Exception: the follower waits for the first line.
        Err(AuditError::Empty) => (Vec::new(), None),
        Err(error) => {
            let (AuditError::Malformed { line } | AuditError::BrokenChain { line }) = error else {
                panic!("{error}");
            };
            let before = lines[..line - 1].concat();
            let records = match verify_reader(&before[..]) {
                Ok(verified) => verified.records,
                Err(AuditError::Empty) => Vec::new(),
                Err(error) => panic!("the lines before the first error: {error}"),
            };
            // Exception: the end of the last line is missing, and the follower
            // waits for it. (No line here is too long, for which it would not.)
            let waits = !lines[line - 1].ends_with(b"\n");
            (records, (!waits).then(|| error.into()))
        }
    };
    // Exception: `verify_reader` takes a second opening, the follower does not.
    let openings = records.iter().enumerate();
    let mut openings = openings.filter(|(_, (_, r))| matches!(r, Record::SessionOpened { .. }));
    if let Some((before, _)) = openings.nth(1) {
        records.truncate(before);
        error = Some(FollowError::OpenedTwice { line: before + 1 });
    }
    (records, error)
}

fn pieces<'a>(mut log: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
    let mut pieces = Vec::new();
    for cut in cuts.iter().cycle() {
        if log.is_empty() {
            break;
        }
        let (piece, rest) = log.split_at((*cut).min(log.len()));
        pieces.push(piece);
        log = rest;
    }
    pieces
}

proptest! {
    #[test]
    fn any_pieces_of_a_log_give_what_verify_reader_gives(log in logs(), cuts in cuts()) {
        let (records, error) = expected(&log);
        let mut follower = Follower::new();
        let mut out = Vec::new();
        let mut ended = None;
        for piece in pieces(&log, &cuts) {
            let before = out.len();
            let told = follower.push(piece, &mut out);
            if ended.is_some() {
                prop_assert!(told.is_err(), "it went on after an error");
                prop_assert_eq!(out.len(), before);
            } else {
                ended = told.err();
            }
        }
        // The kind of the error and its line.
        prop_assert_eq!(format!("{ended:?}"), format!("{error:?}"));
        prop_assert_eq!(follower.lines(), records.len());
        let closed = matches!(records.last(), Some((_, Record::SessionClosed { .. })));
        prop_assert_eq!(follower.closed(), closed);
        prop_assert_eq!(out, records);
    }
}
