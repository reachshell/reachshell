//! `Invite::decode`, on raw text and behind its checksum.
#![no_main]

use data_encoding::BASE64URL_NOPAD;
use libfuzzer_sys::fuzz_target;
use reach_proto::invite::Invite;
use sha2::{Digest, Sha256};

/// Whatever decodes is written back to something that reads the same.
fn check(text: &str) {
    if let Ok(invite) = Invite::decode(text) {
        let again = Invite::decode(&invite.encode()).expect("its own encoding");
        assert_eq!(*again.encode(), *invite.encode());
    }
}

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        check(text);
    }
    // The fields are only read once the checksum holds, which a fuzzer does
    // not find by itself: give it one.
    let mut bytes = data.to_vec();
    bytes.extend_from_slice(&Sha256::digest(data)[..4]);
    check(&format!("rs1.{}", BASE64URL_NOPAD.encode(&bytes)));
});
