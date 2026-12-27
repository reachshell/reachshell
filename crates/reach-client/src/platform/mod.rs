//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    Listener, Place, create_private_dir, machine_name, open_to_others, user_name,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    Listener, Place, create_private_dir, machine_name, open_to_others, user_name,
};
