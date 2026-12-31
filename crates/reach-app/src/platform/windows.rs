//! Windows, which has no mode bits. What a file says of its rights is its access
//! list, and that is not looked at: a file in the profile has the one the profile
//! hands down (threat 27).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use crate::Unusable;

/// A regular file that is open to read.
pub(crate) struct Opened {
    pub(crate) file: File,
}

/// Opens a regular file to read, and no link to one.
pub(crate) fn open(path: &Path) -> Result<Opened, Unusable> {
    // A link is opened itself, and is no file. The other flag is what a directory
    // takes to be opened, so that it is told from a file nobody may read.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(Opened { file })
    } else {
        Err(Unusable::NotAFile)
    }
}

impl Opened {
    /// Nothing is checked here.
    pub(crate) fn not_mine_alone(&self) -> Option<Unusable> {
        None
    }

    /// Nothing is known here, and so nothing is said.
    pub(crate) fn open_to_others(&self) -> (bool, bool) {
        (false, false)
    }
}

/// Creates the directory, and any parent that is missing. The access list it
/// inherits is what protects it.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// The folder in which a person sees the app.
#[must_use]
pub fn folder_of(program: &Path) -> Option<&Path> {
    program.parent()
}
