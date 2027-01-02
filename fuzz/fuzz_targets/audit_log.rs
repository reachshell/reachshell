//! The audit log, as it is verified whole and as it is followed while it grows: a log
//! file is whatever someone left on the disk. What was followed goes into the work view
//! of the app, which has a bound for what it keeps.
#![no_main]

use data_encoding::HEXLOWER;
use libfuzzer_sys::fuzz_target;
use reach_app::{VIEW_KEPT_BYTES, work_view_keeps};
use reach_audit::{
    AuditError, FollowError, Follower, MAX_LINE_LEN, Record, check_opening, verify_reader,
};
use sha2::{Digest, Sha256};

/// How a line of a log begins, up to the hash of the line before it.
const PREV: &[u8] = b"{\"prev\":\"";

fn check(log: &[u8]) {
    if let Ok(verified) = verify_reader(log) {
        assert!(!verified.records.is_empty());
        // Reads the fingerprints, in either form.
        let _ = check_opening(&verified);
    }
}

/// What the follower has to give for `log`, by what `verify_reader` says of it: the
/// records, and the error if one has to come. The property in
/// `crates/reach-audit/tests/follow.rs` has the same rule.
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
            // waits for it, unless it is too long already.
            let last = lines[line - 1];
            let waits = !last.ends_with(b"\n") && last.len() <= MAX_LINE_LEN;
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

/// Hands `log` to the follower in pieces as long as `cuts` says, over and over.
fn follow(mut log: &[u8], cuts: &[u8]) {
    let (records, error) = expected(log);
    let mut follower = Follower::new();
    let mut out = Vec::new();
    let mut ended = None;
    for cut in cuts.iter().chain(&[0]).cycle() {
        if log.is_empty() {
            break;
        }
        // From one byte to some lines at once.
        let length = 1 + usize::from(*cut) * usize::from(*cut) / 8;
        let (piece, rest) = log.split_at(length.min(log.len()));
        log = rest;
        let before = out.len();
        let told = follower.push(piece, &mut out);
        if ended.is_some() {
            assert!(told.is_err(), "it went on after an error");
            assert_eq!(out.len(), before);
        } else {
            ended = told.err();
        }
    }
    // The kind of the error and its line.
    assert_eq!(format!("{ended:?}"), format!("{error:?}"));
    assert_eq!(follower.lines(), records.len());
    let closed = matches!(records.last(), Some((_, Record::SessionClosed { .. })));
    assert_eq!(follower.closed(), closed);
    assert_eq!(out, records);
    assert!(work_view_keeps(&out) <= VIEW_KEPT_BYTES);
}

/// `data` with its own first line once more at its end: a session that is opened
/// twice, where the first line opens it.
fn opened_twice(data: &[u8]) -> Vec<u8> {
    let mut log = data.to_vec();
    if !log.ends_with(b"\n") {
        log.push(b'\n');
    }
    log.extend_from_slice(data.split_inclusive(|b| *b == b'\n').next().unwrap_or(data));
    log
}

/// `data` with the hashes of the chain put right, so that what follows the first
/// line is reached: a fuzzer does not find a hash by itself.
fn chained(data: &[u8]) -> Vec<u8> {
    let mut log = Vec::with_capacity(data.len());
    let mut last = [0; 32];
    for line in data.split_inclusive(|byte| *byte == b'\n') {
        let start = log.len();
        log.extend_from_slice(line);
        if line.starts_with(PREV)
            && let Some(prev) = log.get_mut(start + PREV.len()..start + PREV.len() + 64)
        {
            prev.copy_from_slice(HEXLOWER.encode(&last).as_bytes());
        }
        let written = &log[start..];
        last = Sha256::digest(written.strip_suffix(b"\n").unwrap_or(written)).into();
    }
    log
}

fuzz_target!(|data: &[u8]| {
    // The first bytes that are free to choose say where the log is cut: the hash in
    // the first line, which `chained` puts right. So the seeds stay logs that verify.
    let after = data.get(PREV.len()..).unwrap_or_default();
    let cuts = after.get(..64).unwrap_or(after);
    for log in [data.to_vec(), chained(data), chained(&opened_twice(data))] {
        check(&log);
        follow(&log, cuts);
    }
});
