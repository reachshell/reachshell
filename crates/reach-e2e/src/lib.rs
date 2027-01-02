//! Test harness of the end-to-end, invariant and adversarial suites: the three
//! roles of reachshell in one process over loopback, the parts of an attacker,
//! and the means to see what survived. Nothing here ships.
//!
//! - [`Rig`]: a relay, a host core with a scripted host person, and helpers
//!   that come through the real tunnel.
//! - [`Mitm`]: a relay that is hostile.
//! - [`RawSsh`]: an SSH client that sends what it is told to, and [`RawSession`],
//!   one with an approved session.
//! - [`with_hostile_host`]: a host that is hostile.
//! - [`content`], [`whole`] and the headers: a transfer made by hand.
//! - [`find_private_key`]: the host's key, which no test is told, in a text.
//! - [`Terminal`]: the host person at the real terminal front end.
//! - [`AppWindow`]: the host person or the helper at the app, whose window draws nothing
//!   real.
//! - [`HelperComputer`]: the places of a helper, and real session processes there.
//! - [`Secret`]: something a test knows, in every way it could be written.
//! - [`logs`], [`process`]: what was logged, and what still runs.
#![forbid(unsafe_code)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod helper;
mod hostile;
mod keys;
pub mod logs;
mod mitm;
pub mod process;
mod raw_ssh;
mod rig;
mod secrets;
mod terminal;
mod transfer;
mod window;

pub use helper::{HelperComputer, SessionNumber, reachshell};
pub use hostile::{Asked, with_hostile_host};
pub use keys::find_private_key;
pub use mitm::{Direction, Leg, Mitm, Wire};
pub use raw_ssh::{AuthReply, RawSession, RawSsh, Said, SshMessage};
pub use rig::{
    Family, Found, LABEL, Output, PATIENCE, Rig, SessionProcess, beside_files, everything_in, exec,
    native, only_log, skipped_in_part, start_relay, start_relay_at, start_relay_to_kill,
    start_relay_with, tunnel, within,
};
pub use secrets::{Secret, read_all, spellings};
pub use terminal::Terminal;
pub use transfer::{content, pull_header, push_header, whole};
pub use window::{AppWindow, words};
