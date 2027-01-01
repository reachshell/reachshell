//! The audit log verifier: a log file is whatever someone left on the disk.
#![no_main]

use data_encoding::HEXLOWER;
use libfuzzer_sys::fuzz_target;
use reach_audit::{check_opening, verify_reader};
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
    check(data);
    check(&chained(data));
});
