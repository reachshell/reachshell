//! The header of an `exec` request, as the host reads it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_host::fuzzing::exec_header;
use reach_proto::limits::{MAX_COMMAND_TIMEOUT, MAX_EXEC_HEADER_LEN};

fuzz_target!(|data: &[u8]| {
    if let Some((seq, timeout_secs)) = exec_header(data) {
        assert!(data.len() <= MAX_EXEC_HEADER_LEN);
        assert!(seq >= 1);
        assert!(timeout_secs >= 1);
        assert!(u64::from(timeout_secs) <= MAX_COMMAND_TIMEOUT.as_secs());
    }
});
