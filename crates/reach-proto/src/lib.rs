//! Pure foundation types of reachshell: no I/O, no async, no clock.
#![forbid(unsafe_code)]

pub mod code;
pub mod exec;
pub mod ids;
pub mod invite;
pub mod limits;
mod pasted;
pub mod relay;
pub mod setup;
pub mod transfer;
