use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use reach_transfer::windows::profile_directory;

use super::SystemDirectories;

/// An elevated process on Windows runs in the profile of the same user: it has
/// no other places.
pub fn system_directories() -> Option<SystemDirectories> {
    None
}

/// Never needed, there being no directories of the system.
///
/// # Errors
///
/// Always.
pub fn prepare_system_directory(_base: &Path, _name: &str) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

/// The access list a directory inherits is what protects it.
///
/// # Errors
///
/// Never.
pub fn prepare_chosen_directory(_directory: &Path) -> io::Result<()> {
    Ok(())
}

/// The folder in which programs keep what is this user's and for this computer:
/// what `LOCALAPPDATA` names. For an elevated process not: any program of the user can
/// set the variables of the next one. There it is the folder that Windows makes in the
/// profile, and the system is asked for that. Not for the known folder of this name,
/// which the user's registry can send elsewhere.
pub(crate) fn local_application_data(
    variable: impl Fn(&str) -> Option<OsString>,
    elevated: bool,
) -> io::Result<PathBuf> {
    if elevated {
        return Ok(profile_directory()?.join("AppData").join("Local"));
    }
    variable("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("LOCALAPPDATA does not name a directory"))
}

fn of_this_process() -> Option<PathBuf> {
    local_application_data(|name| std::env::var_os(name), crate::is_elevated()).ok()
}

/// The directory in which this user's programs keep their settings:
/// `%LOCALAPPDATA%`, or for an elevated process `AppData\Local` in the profile that the
/// system names. Not the roaming profile: a device key identifies one installation. None
/// if the variable names no directory, or the system no profile.
pub fn config_dir() -> Option<PathBuf> {
    of_this_process()
}

/// The directory in which this user's programs keep what they have recorded: the same.
pub fn state_dir() -> Option<PathBuf> {
    of_this_process()
}
