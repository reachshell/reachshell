//! What differs between operating systems: the user's directories, how a
//! session process is detached, and the signals.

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
    Signals, config_dir, create_private, keep_notes, spawn_detached, state_dir, without_no_name,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    Signals, config_dir, create_private, keep_notes, spawn_detached, state_dir, without_no_name,
};
