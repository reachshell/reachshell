//! `parse_relay_path`: the request target a client sends the relay.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_proto::relay::{parse_relay_path, relay_path};

fuzz_target!(|text: &str| {
    if let Ok((session, role)) = parse_relay_path(text) {
        // There is one spelling for each.
        assert_eq!(relay_path(&session, role), text);
    }
});
