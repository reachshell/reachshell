//! What differs between operating systems: how a settings file is opened, whose it
//! is, how a leftover is removed, where a person sees the program, and what its shells
//! act on in a quoted text.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::folder_of;
#[cfg(unix)]
pub(crate) use unix::{
    ALSO_ACTED_ON_BY_A_SHELL, Opened, create_private_dir, open, remove_leftover,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::folder_of;
#[cfg(windows)]
pub(crate) use windows::{
    ALSO_ACTED_ON_BY_A_SHELL, Opened, create_private_dir, open, remove_leftover,
};
