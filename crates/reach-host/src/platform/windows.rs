use std::io;
use std::path::{Path, PathBuf};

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

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

/// The directory in which this user's programs keep their settings:
/// `%LOCALAPPDATA%`. Not the roaming profile: a device key identifies one
/// installation. None if the variable names no directory.
pub fn config_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}

/// The directory in which this user's programs keep what they have recorded:
/// `%LOCALAPPDATA%`. None as with [`config_dir`].
pub fn state_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}
