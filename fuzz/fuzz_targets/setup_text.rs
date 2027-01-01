//! `RelaySetup::decode`, on raw text and behind its checksum.
#![no_main]

use data_encoding::BASE64URL_NOPAD;
use libfuzzer_sys::fuzz_target;
use reach_proto::setup::{RelaySetup, SETUP_PREFIX};
use sha2::{Digest, Sha256};

/// Whatever decodes is written back to something that reads the same.
fn check(text: &str) {
    if let Ok(setup) = RelaySetup::decode(text) {
        let again = RelaySetup::decode(&setup.encode()).expect("its own encoding");
        assert!(again == setup);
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
    check(&format!("{SETUP_PREFIX}{}", BASE64URL_NOPAD.encode(&bytes)));
});
