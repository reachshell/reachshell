//! The relay's reading of a request that is no WebSocket upgrade: raw bytes, as
//! a client sends them.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_relay::plain_answer;

fuzz_target!(|taken: &[u8]| {
    let Some(answer) = plain_answer(taken) else {
        return;
    };
    let found = answer.starts_with("HTTP/1.1 200 OK\r\n");
    assert!(found || answer.starts_with("HTTP/1.1 404 Not Found\r\n"));
    // Only the one path is ever found, and nothing sent comes back.
    let mut words = taken.trim_ascii_start().split(u8::is_ascii_whitespace);
    let method = words.next();
    let health = matches!(method, Some(b"GET" | b"HEAD")) && words.next() == Some(b"/health");
    assert!(!found || health);
    assert!(answer.len() < 200);
});
