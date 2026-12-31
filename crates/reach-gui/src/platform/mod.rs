//! What differs between operating systems, and the only place with `unsafe`.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    has_display, native_options, renderer_setup_printed, search_system_libraries_only, show_folder,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    has_display, native_options, renderer_setup_printed, search_system_libraries_only, show_folder,
};
