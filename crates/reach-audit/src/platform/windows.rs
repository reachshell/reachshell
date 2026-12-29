use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// `FILE_SHARE_READ` of the Windows API: others may open the file to read it,
/// and for nothing else.
const SHARE_READ: u32 = 0x0000_0001;

/// Creates the directory, and any parent that is missing. A new one inherits
/// the access list of its parent, and what one that exists has is not looked
/// at: the caller chooses a place inside the user's profile.
pub(crate) fn prepare_directory(directory: &Path) -> io::Result<()> {
    std::fs::create_dir_all(directory)
}

/// A new file inherits the access list of its directory, which is not set here.
/// While it is open nobody can remove it, rename it or open it to write; the
/// standard library would allow all three.
pub(crate) fn create_log(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(SHARE_READ)
        .open(path)
}

/// The name cannot be taken from an open log: see [`create_log`].
pub(crate) fn still_named(_file: &File, _path: &Path) -> io::Result<()> {
    Ok(())
}
