//! The relay's parsers of `X-Forwarded-For` and `Authorization`. The input is
//! a list of header lines, one per line of input, alternating between the two.
#![no_main]

use libfuzzer_sys::fuzz_target;
use reach_relay::parse_headers;
use tokio_tungstenite::tungstenite::http::header::{
    AUTHORIZATION, HeaderMap, HeaderName, HeaderValue,
};

fuzz_target!(|data: &[u8]| {
    let mut headers = HeaderMap::new();
    for line in data.split(|byte| *byte == b'\n').take(8) {
        let Some((which, value)) = line.split_first() else {
            continue;
        };
        let name = if which % 2 == 0 {
            HeaderName::from_static("x-forwarded-for")
        } else {
            AUTHORIZATION
        };
        // What no HTTP parser would let through is not fed to ours.
        if let Ok(value) = HeaderValue::from_bytes(value) {
            headers.append(name, value);
        }
    }
    let (_, token) = parse_headers(&headers);
    if token.is_some() {
        assert_eq!(headers.get_all(AUTHORIZATION).iter().count(), 1);
    }
});
