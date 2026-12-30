//! Payload-blind rendezvous relay.
//!
//! Host and helper both dial out to the relay over WebSocket; it pairs the two
//! connections that name the same session ID and copies binary messages between
//! them. It never looks into those messages: an end-to-end SSH connection runs
//! inside, and this crate has no SSH code (invariant 8).
//!
//! The listener speaks plain WebSocket. TLS is terminated in front of it. A
//! request that is no WebSocket upgrade gets a fixed answer: `/health` says that
//! the relay is there, anything else is not found.
#![forbid(unsafe_code)]

mod address;
mod admission;
mod limits;
mod plain;
mod platform;
mod server;
mod table;

pub use admission::{Admission, OpenAdmission, TokenAdmission};
pub use limits::{ClientAddress, RelayLimits};
#[doc(hidden)]
pub use server::Usage;
pub use server::{Relay, RelayCore};

/// The two header parsers of the relay, for their fuzz target.
#[doc(hidden)]
pub fn parse_headers(
    headers: &tokio_tungstenite::tungstenite::http::HeaderMap,
) -> (Option<std::net::IpAddr>, Option<&str>) {
    (
        address::forwarded_address(headers),
        server::bearer_token(headers),
    )
}

/// What the relay answers to these bytes if the WebSocket handshake turned them
/// down, for its fuzz target.
#[doc(hidden)]
pub fn plain_answer(taken: &[u8]) -> Option<String> {
    plain::plain_request(taken).map(|request| request.answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::tungstenite::http::HeaderMap;
    use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;

    /// A fuzz target that reaches neither parser would find nothing.
    #[test]
    fn the_fuzzed_entry_point_runs_both_header_parsers() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.9".parse().unwrap());
        headers.insert(AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert_eq!(
            parse_headers(&headers),
            ("203.0.113.9".parse().ok(), Some("secret"))
        );
    }
}
