//! What differs between operating systems, and the only place with `unsafe`.

use std::path::{Path, PathBuf};

/// What is handed to `ShellExecuteExW`, as plain data, so that a test can read it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Launch {
    /// What to do with the file. `runas` starts it as administrator, for which
    /// Windows asks the person.
    pub(crate) verb: &'static str,
    /// The program, by its whole path.
    pub(crate) file: PathBuf,
    /// Its command line, without the program.
    pub(crate) parameters: Option<String>,
    /// The directory it starts in.
    pub(crate) directory: Option<PathBuf>,
}

/// Has this program started as administrator, and hands it nothing of the app's own. It
/// is the same for every user and every relay: what came from here, a program without
/// the rights could have chosen, and on a command line the relay's token would be there
/// to read. With no directory given, Windows documents that the caller's current one is
/// used; whether an elevated start replaces it was not tried.
pub(crate) fn elevated_launch(program: &Path) -> Launch {
    Launch {
        verb: "runas",
        file: program.to_owned(),
        parameters: None,
        directory: None,
    }
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    UserKey, add_to_search_path, at_exit, can_add_to_search_path, can_elevate,
    can_take_from_search_path, command_line_target, create_private_dir, end_signals, has_display,
    is_in_search_path, is_root, launch, make_program, native_options, on_exit, open_lock,
    renderer_setup_printed, say_no_window, search_path, search_system_libraries_only,
    shipped_program, show_folder, shows_folder, take_from_search_path,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    UserKey, add_to_search_path, at_exit, can_add_to_search_path, can_elevate,
    can_take_from_search_path, command_line_target, create_private_dir, end_signals, has_display,
    is_in_search_path, is_root, launch, make_program, native_options, on_exit, open_lock,
    renderer_setup_printed, say_no_window, search_path, search_system_libraries_only,
    shipped_program, show_folder, shows_folder, take_from_search_path,
};

#[cfg(test)]
pub(crate) mod testing {
    #[cfg(unix)]
    pub(crate) use super::unix::OwnKey;
    #[cfg(windows)]
    pub(crate) use super::windows::OwnKey;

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
