//! Windows: files are renamed by their paths, so the path of the directory above
//! the target has to keep meaning that directory.
//!
//! The directory is opened first and held without letting others delete it, and
//! its path is then taken from the open handle, without a link or junction. On
//! NTFS neither the directory nor one above it can be renamed or removed as long
//! as it is held. While it is empty it can still be made a junction, so the file
//! beside the target is asked where it is once it exists.
//!
//! Not guaranteed: the same on file systems and network shares that do not refuse
//! such a rename; and, as on Unix, anything against somebody who may write in the
//! directory. That person can move the file beside the target away, make the
//! directory, empty again, a junction and so send the rename elsewhere.
//!
//! A socket file (`AF_UNIX`) cannot be told from a regular file here, so replacing
//! takes it for one. Pipes and devices have no entry in a directory, so
//! [`Entry::Special`] is not expected on Windows.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, absolute};

use reach_proto::transfer::Failure;
use tempfile::TempPath;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_TYPE_DISK, GetFileType, GetFinalPathNameByHandleW,
    SECURITY_IDENTIFICATION, VOLUME_NAME_DOS,
};

use super::{Entry, beside_name, split};
use crate::failure;

/// Nothing: a file has the rights its directory hands down.
pub(crate) type Rights = ();

/// The directory above a target, held open, and the path of the target in it.
#[derive(Debug)]
pub(crate) struct Target {
    /// As the open directory says, without a link in it.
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

/// Opens the directory above a target, so that it keeps its name.
fn hold(parent: &Path) -> Result<File, Failure> {
    let held = OpenOptions::new()
        .read(true)
        // Not `FILE_SHARE_DELETE`, which a rename needs as well.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        // The path may turn out to be a pipe. Whoever serves it may learn who opens
        // it, not act as them. No test shows it: a server can only try once
        // something was written to it, and nothing is.
        .security_qos_flags(SECURITY_IDENTIFICATION)
        // Without this no directory can be opened.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(parent)
        .map_err(|error| match failure(&error) {
            Failure::NotFound => Failure::NoParent,
            other => other,
        })?;
    if !held.metadata().map_err(|error| failure(&error))?.is_dir() {
        return Err(Failure::NoParent);
    }
    Ok(held)
}

impl Target {
    pub(crate) fn find(target: &Path) -> Result<Self, Failure> {
        refuse_drive_without_root(target)?;
        split(target)?;
        // What Windows makes of the name, such as one that ends in a dot. A
        // resolved path would take it as it is written.
        let target = absolute(target).map_err(|error| failure(&error))?;
        let (parent, name) = split(&target)?;
        Self::within(hold(parent)?, name)
    }

    /// The target `name` in a directory that is held.
    fn within(held: File, name: &OsStr) -> Result<Self, Failure> {
        let directory = final_path(&held).map_err(|error| failure(&error))?;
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
            } else if metadata.is_symlink() {
                Entry::Link
            } else {
                Entry::Special
            },
        ))
    }

    pub(crate) fn create_beside(self) -> io::Result<(Beside, File)> {
        let (file, path) = beside_name().tempfile_in(&self.directory)?.into_parts();
        // Dropping `path` removes the file from where it is.
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        if final_path(&file)? != self.directory.join(name) {
            return Err(io::Error::other("the directory became a junction"));
        }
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
        // As in `hold`.
        .security_qos_flags(SECURITY_IDENTIFICATION)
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

/// Where an open file or directory is, without a link or junction in the path.
#[allow(unsafe_code)]
fn final_path(file: &File) -> io::Result<PathBuf> {
    // Longer than most paths; the call says if it is not enough.
    let mut buffer = vec![0_u16; 512];
    loop {
        let room = u32::try_from(buffer.len()).map_err(io::Error::other)?;
        // SAFETY: the handle is open for as long as the file is borrowed. The
        // pointer is to `room` writable values of the buffer, which nothing else
        // uses during the call, and the call writes no more than that.
        let length = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                room,
                FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
            )
        };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        // The length of the path, or the room it needs with its end if that is
        // more than there was.
        let length = usize::try_from(length).map_err(io::Error::other)?;
        match buffer.get(..length) {
            Some(path) if length < buffer.len() => return Ok(OsString::from_wide(path).into()),
            _ => buffer.resize(length.saturating_add(1), 0),
        }
    }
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

    /// Runs a program of the system that makes a junction at `at`.
    fn junction(program: &str, args: &[&str], at: &Path, to: &Path) {
        let output = std::process::Command::new(program)
            .args(args)
            .args([at, to])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn a_path_longer_than_the_first_buffer_is_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        // Resolved, because only such a path may be this long.
        let mut deep = fs::canonicalize(dir.path()).unwrap();
        for _ in 0..6 {
            deep.push("d".repeat(200));
        }
        fs::create_dir_all(&deep).unwrap();
        let target = Target::find(&deep.join("file")).unwrap();
        assert_eq!(target.directory, deep);
        target.create_beside().unwrap();
    }

    fn names(directory: &Path) -> Vec<OsString> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect()
    }

    #[test]
    fn a_junction_changed_once_the_directory_is_held_redirects_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let [first, second, parent] =
            ["first", "second", "parent"].map(|name| dir.path().join(name));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        junction("cmd", &["/C", "mklink", "/J"], &parent, &first);
        let held = hold(&parent).unwrap();
        fs::remove_dir(&parent).unwrap();
        junction("cmd", &["/C", "mklink", "/J"], &parent, &second);
        let target = Target::within(held, "file".as_ref()).unwrap();
        let (mut beside, _file) = target.create_beside().unwrap();
        beside.rename_to_free_name().unwrap();
        assert_eq!(names(&second), [""; 0]);
        assert_eq!(names(&first), ["file"]);
    }

    /// Holding a directory does not keep it from becoming a junction while it is
    /// empty. Who may write in it can do that.
    #[test]
    fn a_held_directory_that_became_a_junction_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let [parent, elsewhere] = ["parent", "elsewhere"].map(|name| dir.path().join(name));
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        let target = Target::find(&parent.join("file")).unwrap();
        let script = "& { New-Item -Force -ItemType Junction -Path $args[0] -Target $args[1] }";
        junction(
            "powershell",
            &["-NoProfile", "-Command", script],
            &parent,
            &elsewhere,
        );
        assert!(fs::symlink_metadata(&parent).unwrap().is_symlink());
        assert!(target.create_beside().is_err());
        assert_eq!(names(&elsewhere), [""; 0]);
    }
}
