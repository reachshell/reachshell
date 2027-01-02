use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

/// `FILE_SHARE_READ` of the Windows API: others may open the file to read it,
/// and for nothing else.
const SHARE_READ: u32 = 0x0000_0001;

/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as itself.
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// `FILE_FLAG_BACKUP_SEMANTICS`, without which a directory cannot be opened: with
/// it, one is refused for what it is.
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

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

/// Opens a log to read: a regular file, and no link to one. Whose it is is not
/// looked at. The standard library lets others read, write and remove the file
/// meanwhile, and that has to stay so: without it this fails while the writer has
/// the log open.
pub(crate) fn open_log(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("it is not a regular file"))
    }
}

/// The name cannot be taken from an open log: see [`create_log`].
pub(crate) fn still_named(_file: &File, _path: &Path) -> io::Result<()> {
    Ok(())
}
