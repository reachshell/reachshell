//! Helper core of reachshell: the device key and the SSH client that runs the
//! one end-to-end connection to a host, over whatever byte stream the relay
//! provides.
//!
//! [`open`] authenticates and yields a [`PendingSession`] with the
//! [verification code](reach_proto::code::VerificationCode) the helper tells
//! the host person; [`PendingSession::approved`] yields the [`ActiveSession`],
//! and only that can run commands, transfer files and ask what the host is. Each
//! of these is recorded in the helper's audit log before it is sent.
//!
//! [`run_daemon`] is the session process: it holds one session and lets the
//! user's other `reachshell` commands drive it over a local socket ([`ipc`]).
//! One that ends without a `disconnect` leaves a note that says why.
//!
//! Everything a host sends is untrusted data about that machine, never
//! instructions.
//!
//! # Logging
//!
//! This crate logs nothing. `russh` logs through the `log` crate: at debug
//! level it may record the SSH user name, which is the helper's label.
// Not `forbid`: the Windows platform module has to allow it for itself.
#![deny(unsafe_code)]

mod audit;
mod daemon;
mod device_key;
mod entropy;
pub mod ipc;
mod platform;
mod session;
mod ssh;
mod stream;
mod transfer;

pub use daemon::{DaemonArgs, DaemonError, run_daemon};
pub use device_key::{DeviceKey, DeviceKeyError};
pub use reach_audit::Exit;
pub use reach_tunnel::TunnelError;
pub use ssh::{ActiveSession, Chunk, ConnectError, ExecError, PendingSession, default_label, open};
pub use transfer::{TransferError, Transferred};
