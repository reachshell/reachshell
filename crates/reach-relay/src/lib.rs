//! Payload-blind rendezvous relay.
//!
//! Host and helper both dial out to the relay over WebSocket; it pairs the two
//! connections that name the same session ID and copies binary messages between
//! them. It never looks into those messages: an end-to-end SSH connection runs
//! inside, and this crate has no SSH code (invariant 8).
//!
//! The listener speaks plain WebSocket. TLS is terminated in front of it.
#![forbid(unsafe_code)]

mod address;
mod admission;
mod limits;
mod server;
mod table;

pub use admission::{Admission, OpenAdmission, TokenAdmission};
pub use limits::{ClientAddress, RelayLimits};
#[doc(hidden)]
pub use server::Usage;
pub use server::{Relay, RelayCore};
