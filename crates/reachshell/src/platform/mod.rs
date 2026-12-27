//! What differs between operating systems: the user's directories, how a
//! session process is detached, and the signals.

#[cfg(any(windows, test))]
mod breakaway;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Signals, config_dir, spawn_detached, state_dir};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Signals, config_dir, spawn_detached, state_dir};
