//! Windows, which has no mode bits. What a file says of its rights is its access
//! list, and that is not looked at: a file in the profile has the one the profile
//! hands down (threat 27).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use crate::Unusable;

/// What the shells here act on in a quoted text, besides the quotes, the backtick and
/// `$`. `cmd` puts a variable in for a name between two `%`, and PowerShell takes the
/// typographic quotes for the plain ones. A backslash is no more than itself.
pub(crate) const ALSO_ACTED_ON_BY_A_SHELL: &[char] = &[
    '%', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}', '\u{201c}', '\u{201d}', '\u{201e}',
];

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

/// Removes a file that a write left beside the name it was for, or a link and not
/// what it leads to. Only under this name: Windows removes the file that is open, so
/// another writer that could rename it meanwhile would lose what it has just stored.
/// That writer is refused instead, and if it was first this is.
pub(crate) fn remove_leftover(path: &Path) -> io::Result<()> {
    opened_to_remove(path).map(drop)
}

/// The file at `path`, which is gone once this is closed. Until then nobody can
/// rename it or remove it: that takes `FILE_SHARE_DELETE`, which is left out.
fn opened_to_remove(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{Language, Store};

    /// What Windows says if somebody has the file open and does not share what is
    /// asked for: `ERROR_SHARING_VIOLATION`.
    const IN_USE: Option<i32> = Some(32);

    fn names(directory: &Path) -> Vec<String> {
        let entries = fs::read_dir(directory).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        names.collect()
    }

    /// Two that store at once: the second takes the new file of the first for a
    /// leftover. If that file could still take its name, what was stored would go
    /// with it, and the first would say that it was kept.
    #[test]
    fn what_is_being_removed_cannot_become_the_stored_file() {
        for name in ["relay_setup", "language"] {
            let place = tempfile::tempdir().unwrap();
            let store = Store::new(Some(place.path().to_owned()), None);
            store.set_language(Language::De).unwrap();
            let directory = place.path().join("reachshell");
            let stored = directory.join(name);
            fs::write(&stored, "the one before").unwrap();
            let new = store.written_beside(name, "the new one").unwrap();
            let removal = opened_to_remove(new.path()).unwrap();
            let told = store.put_in_place(new, name);
            drop(removal);
            assert_eq!(fs::read_to_string(&stored).unwrap(), "the one before");
            assert_eq!(told.unwrap_err().raw_os_error(), IN_USE);
            assert!(!names(&directory).iter().any(|name| name.ends_with(".new")));
        }
    }

    /// The other order: what is being renamed is not removed.
    #[test]
    fn what_is_being_renamed_is_left_alone() {
        let place = tempfile::tempdir().unwrap();
        let file = place.path().join("relay_setup.aB3dE9.new");
        fs::write(&file, "the new one").unwrap();
        // As the system opens a file to rename it.
        let renaming = OpenOptions::new().access_mode(DELETE).open(&file).unwrap();
        let told = remove_leftover(&file);
        drop(renaming);
        assert_eq!(fs::read_to_string(&file).unwrap(), "the new one");
        assert_eq!(told.unwrap_err().raw_os_error(), IN_USE);
        // And nobody is in its way afterwards.
        remove_leftover(&file).unwrap();
        assert!(names(place.path()).is_empty());
    }
}
