//! What differs between operating systems: how a settings file is opened, whose it
//! is, how a leftover is removed, where a person sees the program, and whether the local
//! sockets are in a directory.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::folder_of;
#[cfg(unix)]
pub(crate) use unix::{Opened, create_private_dir, open, remove_leftover, runtime_dir_of};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::folder_of;
#[cfg(windows)]
pub(crate) use windows::{Opened, create_private_dir, open, remove_leftover, runtime_dir_of};
