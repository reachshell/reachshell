//! What differs between operating systems outside the command runner.

/// Where root keeps what another user keeps in a home. Unix only.
#[derive(Clone, Copy, Debug)]
pub struct SystemDirectories {
    /// For what stays: audit logs and the device key.
    pub state: &'static str,
    /// For what is needed only while the program runs.
    pub run: &'static str,
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{create_private_dir, private_directory};
#[cfg(unix)]
pub use unix::{prepare_chosen_directory, prepare_system_directory, system_directories};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::create_private_dir;
#[cfg(windows)]
pub use windows::{prepare_chosen_directory, prepare_system_directory, system_directories};
