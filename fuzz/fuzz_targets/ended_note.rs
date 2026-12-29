//! The file of the note of an ended session.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_client::ipc::parse_note;

fuzz_target!(|data: &[u8]| {
    let _ = parse_note(data);
});
