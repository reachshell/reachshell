//! What differs between operating systems: how a session process is detached, new
//! private files, and the signals.

#[cfg(any(windows, test))]
mod breakaway;
#[cfg(any(windows, test))]
mod command_line;
#[cfg(windows)]
// `unsafe`: stable Rust cannot name the handles a child inherits.
#[allow(unsafe_code)]
mod handle_list;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    Signals, create_private, keep_notes, search_system_libraries_only, spawn_detached,
    without_no_name,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    Signals, create_private, keep_notes, search_system_libraries_only, spawn_detached,
    without_no_name,
};
