use std::io;
use std::path::Path;

/// Creates the directory, and any parent that is missing. A new one inherits
/// the access list of its parent, so the caller chooses a place inside the
/// user's profile.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}
