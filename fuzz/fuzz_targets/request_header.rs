//! The header of an `exec` request, for every operation it can ask for.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_proto::limits::{
    MAX_COMMAND_TIMEOUT, MAX_EXEC_HEADER_LEN, MAX_TRANSFER_HEADER_LEN, MAX_TRANSFER_PATH_LEN,
    MAX_TRANSFER_SIZE,
};
use reach_proto::transfer::{Request, encode_request, parse_request};

fn check_path(path: &str) {
    assert!(!path.is_empty());
    assert!(path.len() <= MAX_TRANSFER_PATH_LEN);
    assert!(!path.contains('\0'));
}

fuzz_target!(|data: &[u8]| {
    let Ok(request) = parse_request(data) else {
        return;
    };
    let (seq, limit) = match &request {
        Request::Command(header) => {
            assert!(header.timeout_secs >= 1);
            assert!(u64::from(header.timeout_secs) <= MAX_COMMAND_TIMEOUT.as_secs());
            (header.seq, MAX_EXEC_HEADER_LEN)
        }
        Request::Push(header) => {
            check_path(&header.path);
            assert!(header.size <= MAX_TRANSFER_SIZE);
            (header.seq, MAX_TRANSFER_HEADER_LEN)
        }
        Request::Pull(header) => {
            check_path(&header.path);
            (header.seq, MAX_TRANSFER_HEADER_LEN)
        }
        Request::Info(header) => (header.seq, MAX_EXEC_HEADER_LEN),
    };
    assert!(seq >= 1);
    assert!(data.len() <= limit);
    // What is accepted can be written and read again.
    assert_eq!(parse_request(&encode_request(&request)), Ok(request));
});
