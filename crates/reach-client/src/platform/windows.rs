use std::fs::Metadata;
use std::io;
use std::path::Path;

/// Creates the directory, and any parent that is missing. A new one inherits
/// the access list of its parent, so the caller chooses a place inside the
/// user's profile.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Not checked on Windows: access comes from the list the file inherits from
/// its directory.
pub(crate) fn open_to_others(_file: &Metadata) -> bool {
    false
}

pub(crate) fn user_name() -> Option<String> {
    std::env::var("USERNAME").ok()
}

pub(crate) fn machine_name() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}
