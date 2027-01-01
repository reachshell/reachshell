//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{create_log, open_log, prepare_directory, still_named};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{create_log, open_log, prepare_directory, still_named};
