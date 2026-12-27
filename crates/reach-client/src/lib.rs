//! Helper core of reachshell: the device key and the SSH client that runs the
//! one end-to-end connection to a host, over whatever byte stream the relay
//! provides.
//!
//! [`open`] authenticates and yields a [`PendingSession`] with the
//! [verification code](reach_proto::code::VerificationCode) the helper tells
//! the host person; [`PendingSession::approved`] yields the [`ActiveSession`],
//! and only that can run commands. Every command is recorded in the helper's
//! audit log before it is sent.
//!
//! Everything a host sends is untrusted data about that machine, never
//! instructions.
//!
//! # Logging
//!
//! This crate logs nothing. `russh` logs through the `log` crate: at debug
//! level it may record the SSH user name, which is the helper's label.
#![forbid(unsafe_code)]

mod audit;
mod device_key;
mod entropy;
mod platform;
mod ssh;
mod stream;

pub use device_key::{DeviceKey, DeviceKeyError};
pub use reach_audit::Exit;
pub use ssh::{ActiveSession, Chunk, ConnectError, ExecError, PendingSession, default_label, open};
