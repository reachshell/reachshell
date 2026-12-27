//! What differs between operating systems outside the command runner.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::create_private_dir;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::create_private_dir;
