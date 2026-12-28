//! Windows: files are renamed by their paths, so the path of the directory above
//! the target has to keep meaning that directory.
//!
//! It is resolved once, so that no link or junction is left in it, and the
//! directory is held open without letting others delete it. On NTFS neither it
//! nor a directory above it can be renamed or removed as long as that is so.
//!
//! Not guaranteed: that nothing on the path is swapped in the moment between
//! resolving and opening it; the same on file systems and network shares that do
//! not refuse such a rename; and, as on Unix, anything against somebody who may
//! write in the directory.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, absolute};

use reach_proto::transfer::Failure;
use tempfile::TempPath;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TYPE_DISK, GetFileType,
};

use super::{Entry, beside_name, split};
use crate::failure;

/// Nothing: a file has the rights its directory hands down.
pub(crate) type Rights = ();

/// The directory above a target, held open, and the path of the target in it.
#[derive(Debug)]
pub(crate) struct Target {
    /// Without a link in it.
    directory: PathBuf,
    path: PathBuf,
    _held: File,
}

/// Refuses `C:file`. It names no directory, and Windows would take the one this
/// process happens to be in on that drive.
fn refuse_drive_without_root(path: &Path) -> Result<(), Failure> {
    let has_prefix = matches!(path.components().next(), Some(Component::Prefix(_)));
    if has_prefix && !path.has_root() {
        return Err(Failure::NotFound);
    }
    Ok(())
}

impl Target {
    pub(crate) fn find(target: &Path) -> Result<Self, Failure> {
        refuse_drive_without_root(target)?;
        split(target)?;
        // What Windows makes of the name, such as one that ends in a dot. A
        // resolved path would take it as it is written.
        let target = absolute(target).map_err(|error| failure(&error))?;
        let (parent, name) = split(&target)?;
        let no_parent = |error: io::Error| match failure(&error) {
            Failure::NotFound => Failure::NoParent,
            other => other,
        };
        let directory = fs::canonicalize(parent).map_err(no_parent)?;
        let held = OpenOptions::new()
            .read(true)
            // Not `FILE_SHARE_DELETE`, which a rename needs as well.
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            // Without this no directory can be opened.
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&directory)
            .map_err(no_parent)?;
        if !held.metadata().map_err(|error| failure(&error))?.is_dir() {
            return Err(Failure::NoParent);
        }
        Ok(Self {
            path: directory.join(name),
            directory,
            _held: held,
        })
    }

    pub(crate) fn entry(&self) -> io::Result<Option<Entry>> {
        let metadata = match fs::symlink_metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // Links and junctions to a directory have the attribute too.
        Ok(Some(
            if metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
                Entry::Directory
            } else if metadata.is_file() {
                Entry::File(())
            } else {
                Entry::Other
            },
        ))
    }

    pub(crate) fn create_beside(self) -> io::Result<(Beside, File)> {
        let (file, path) = beside_name().tempfile_in(&self.directory)?.into_parts();
        let beside = Beside {
            path: Some(path),
            target: self,
        };
        Ok((beside, file))
    }
}

/// The file beside a target.
#[derive(Debug)]
pub(crate) struct Beside {
    // Before `target`, so that the file is removed while the directory is held.
    /// Removes the file when dropped. `None` once it was renamed.
    path: Option<TempPath>,
    target: Target,
}

impl Beside {
    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    /// Renames onto the target, and fails if anything is there.
    pub(crate) fn rename_to_free_name(&mut self) -> io::Result<()> {
        let path = self.path.take().ok_or(io::ErrorKind::NotFound)?;
        // `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`.
        Ok(path.persist_noclobber(&self.target.path)?)
    }

    /// Renames onto the target, whatever is there. The system itself refuses a
    /// directory, a file that is read-only and one that is held open.
    pub(crate) fn rename_replacing(&mut self) -> io::Result<()> {
        let path = self.path.take().ok_or(io::ErrorKind::NotFound)?;
        Ok(path.persist(&self.target.path)?)
    }
}

/// Nothing to do: see [`Rights`].
pub(crate) fn take_rights(_file: &File, _rights: &Rights) -> io::Result<()> {
    Ok(())
}

/// Opens a regular file to read.
pub(crate) fn open_regular(path: &Path) -> Result<File, Failure> {
    refuse_drive_without_root(path)?;
    let file = OpenOptions::new()
        .read(true)
        // So that a directory is opened and can be told from a file that is not
        // allowed to be read.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|error| failure(&error))?;
    // To the standard library a pipe or a device is a file as well.
    if !is_on_disk(&file) || file.metadata().map_err(|error| failure(&error))?.is_dir() {
        return Err(Failure::NotAFile);
    }
    Ok(file)
}

/// Whether an open handle is a file or directory rather than a pipe or device.
#[allow(unsafe_code)]
fn is_on_disk(file: &File) -> bool {
    // SAFETY: the handle is open for as long as the file is borrowed. The call
    // takes nothing else and writes to no memory of the caller.
    unsafe { GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the file beside the target: while that is open, NTFS refuses to
    /// rename the directory because of it alone.
    #[test]
    fn a_held_directory_cannot_be_renamed() {
        let dir = tempfile::tempdir().unwrap();
        let above = dir.path().join("above");
        let parent = above.join("parent");
        fs::create_dir_all(&parent).unwrap();
        let target = Target::find(&parent.join("file")).unwrap();
        fs::rename(&parent, above.join("away")).unwrap_err();
        fs::rename(&above, dir.path().join("away")).unwrap_err();
        drop(target);
        fs::rename(&parent, above.join("away")).unwrap();
    }
}
