//! `AuthPassword::parse`: what a helper sends to authenticate.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_proto::exec::AuthPassword;

fuzz_target!(|text: &str| {
    if let Ok(password) = AuthPassword::parse(text) {
        assert_eq!(*password.encode(), text);
    }
});
