//! The frames of the local IPC, in both directions.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_client::ipc::frame::{decode, decode_reply, encode};

fn check(frame: &[u8]) {
    if let Ok(request) = decode(frame) {
        let again = encode(&request).expect("what was read can be written");
        assert_eq!(decode(&again).expect("its own encoding"), request);
    }
    if let Ok(reply) = decode_reply(frame) {
        let again = encode(&reply).expect("what was read can be written");
        assert_eq!(decode_reply(&again).expect("its own encoding"), reply);
    }
}

fuzz_target!(|data: &[u8]| {
    check(data);
    // With a length that fits, so that the body is reached.
    let mut frame = (data.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(data);
    check(&frame);
});
