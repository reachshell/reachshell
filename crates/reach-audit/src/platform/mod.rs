//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{restrict, still_named};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{restrict, still_named};
