//! What differs between operating systems: new private files, where libraries
//! come from, and the signals.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Signals, create_private, search_system_libraries_only, without_no_name};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Signals, create_private, search_system_libraries_only, without_no_name};
