//! Host core of reachshell: the SSH server role, authentication, approval, the
//! state of the invite, command execution and the audit log. It listens nowhere
//! (it runs over byte streams that come through the relay) and knows no UI:
//! [`Host`] starts one, a front end gets its [`HostEvent`]s and answers through
//! the [`HostHandle`]. The [`Runner`] starts the commands of a session and ends
//! everything they started.
//!
//! # Signals
//!
//! This library handles no signals. The program that embeds it must call
//! [`HostHandle::disconnect`] on `SIGINT`, `SIGTERM`, `SIGHUP` and when the
//! console closes, and then await [`HostHandle::closed`]. On Unix a host that
//! is killed by a signal otherwise leaves its commands running.
#![forbid(unsafe_code)]

mod approval;
mod audit;
mod channels;
mod config;
mod connection;
mod connector;
mod entropy;
mod events;
mod exec;
mod host;
mod info;
mod invite_state;
mod last_words;
mod panics;
mod planted;
mod platform;
mod policy;
mod progress;
mod runner;
mod ssh;
mod transfer;

pub use approval::{Active, Decision, Pending};
pub use config::HostConfig;
pub use connection::{HostError, serve};
pub use connector::{Connector, ConnectorError, RelayConnector};
pub use events::{EndReason, HostEvent, HostEvents, MAX_EVENT_BACKLOG_BYTES};
pub use host::{HookHandle, Host, HostHandle};
pub use invite_state::{InviteState, SpendReason};
pub use last_words::{say_on_standard_error, say_where_it_panicked};
pub use panics::{Ends, Panicked, caught, what_this_panic_ends};
#[doc(hidden)]
pub use planted::PanicAt;
pub use platform::{
    SystemDirectories, config_dir, prepare_chosen_directory, prepare_system_directory, state_dir,
    system_directories,
};
pub use policy::{Admission, AdmissionPolicy, InvitePolicy};
pub use reach_tunnel::Trouble;
pub use runner::{Chunk, CommandSpec, Leftover, RunError, Runner, is_elevated};
pub use ssh::{cleaned_label, server_config};

/// Parsers of what a helper sends, for their fuzz targets.
#[doc(hidden)]
pub mod fuzzing {
    /// The `exec` header of a command as the host reads it: number and timeout.
    pub fn exec_header(payload: &[u8]) -> Option<(u64, u32)> {
        match crate::exec::parse_header(payload) {
            Ok(reach_proto::transfer::Request::Command(header)) => {
                Some((header.seq, header.timeout_secs))
            }
            _ => None,
        }
    }

    /// A user name as the host person gets to see it.
    pub fn helper_label(user: &str) -> String {
        crate::ssh::sanitise_label(user)
    }
}

#[cfg(test)]
mod tests {
    use super::fuzzing;

    /// A fuzz target that does not reach its parser finds nothing.
    #[test]
    fn the_entry_points_of_the_fuzz_targets_reach_the_parsers() {
        let header = br#"{"seq":7,"shell":null,"timeout_secs":60}"#;
        assert_eq!(fuzzing::exec_header(header), Some((7, 60)));
        assert_eq!(fuzzing::exec_header(b"{}"), None);
        assert_eq!(fuzzing::helper_label("anna\n@laptop"), "anna @laptop");
    }
}
