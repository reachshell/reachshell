//! The audit log verifier: a log file is whatever someone left on the disk.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_audit::verify_reader;

fuzz_target!(|data: &[u8]| {
    if let Ok(verified) = verify_reader(data) {
        assert!(!verified.records.is_empty());
    }
});
