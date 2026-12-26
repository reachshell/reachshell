//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::owner_only;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::owner_only;
