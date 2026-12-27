//! Host core of reachshell: the SSH server role, authentication, approval and
//! the state of the invite. It listens nowhere (it runs over a byte stream that
//! comes through the relay) and knows no UI: a front end gets [`HostEvent`]s and
//! sends a [`Decision`]; [`serve`] is where both meet. The [`Runner`] starts the
//! commands of a session and ends everything they started.
#![forbid(unsafe_code)]

mod approval;
mod config;
mod connection;
mod events;
mod invite_state;
mod policy;
mod runner;
mod ssh;

pub use approval::{Active, Decision, Pending};
pub use connection::{HostError, serve};
pub use events::{EndReason, HostEvent};
pub use invite_state::{InviteState, SpendReason};
pub use policy::{Admission, AdmissionPolicy, InvitePolicy};
pub use runner::{Chunk, CommandSpec, RunError, Runner, is_elevated};
pub use ssh::server_config;
