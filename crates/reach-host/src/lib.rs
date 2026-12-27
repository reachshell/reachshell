//! Host core of reachshell: the SSH server role, authentication and the state of
//! the invite. It listens nowhere (it runs over a byte stream that comes through
//! the relay) and knows no UI.
#![forbid(unsafe_code)]

mod config;
mod invite_state;
mod policy;
mod ssh;

pub use invite_state::{InviteState, SpendReason};
pub use policy::{Admission, AdmissionPolicy, InvitePolicy};
pub use ssh::{Authenticated, HostError, serve_auth, server_config};
