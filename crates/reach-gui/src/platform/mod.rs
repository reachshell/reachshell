//! What differs between operating systems, and the only place with `unsafe`.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    at_exit, create_private_dir, end_signals, folder_of, has_display, is_root, native_options,
    on_exit, open_lock, open_no_link, renderer_setup_printed, say_no_window,
    search_system_libraries_only, show_folder, shows_folder,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    at_exit, create_private_dir, end_signals, folder_of, has_display, is_root, native_options,
    on_exit, open_lock, open_no_link, renderer_setup_printed, say_no_window,
    search_system_libraries_only, show_folder, shows_folder,
};

#[cfg(test)]
pub(crate) mod testing {
    /// Makes a link to a file, where this user may.
    pub(crate) fn link(to: &std::path::Path, at: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(to, at);
    }

    /// The toolkit's last call to an app, which has another form with each renderer.
    pub(crate) fn on_exit(app: &mut impl eframe::App) {
        #[cfg(unix)]
        app.on_exit(None);
        #[cfg(windows)]
        app.on_exit();
    }
}
