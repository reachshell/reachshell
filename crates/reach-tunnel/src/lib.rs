//! Relay client: turns a relay WebSocket into an async byte stream.
//!
//! [`connect`] dials the relay, waits until it has paired this side with the
//! other one and hands back a [`TunnelStream`], on which the end-to-end SSH
//! connection runs. [`register`] is its first half, for a host that has to know
//! when it can be found. [`ReadAhead`] keeps two sides that both have much to
//! send from waiting for each other. The relay is not trusted with that
//! connection; TLS only protects the way to the relay, including the access
//! token.
//!
//! # Logging
//!
//! This crate logs nothing. The WebSocket library underneath does: at trace
//! level, `tungstenite` records the upgrade request with its `Authorization`
//! header, that is, the relay access token, and every message with its content.
//! A binary that embeds this crate **must not enable trace-level logging for the
//! `tungstenite` and `tokio_tungstenite` targets**, neither through `log` nor
//! through a bridge from `log` to `tracing`.
#![forbid(unsafe_code)]

mod connect;
mod platform;
mod read_ahead;
mod stream;

pub use connect::{Registered, Trouble, TunnelError, connect, register};
#[doc(hidden)]
pub use connect::{connect_with, register_with};
pub use read_ahead::ReadAhead;
pub use stream::TunnelStream;
