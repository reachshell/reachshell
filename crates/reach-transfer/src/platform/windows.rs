//! Windows: a transfer goes through two handles, and through the path of the
//! directory only to create and to look.
//!
//! **The directory above the target** is opened first and held to the end, for
//! reading and without letting others delete it. On NTFS neither it nor one above
//! it can be renamed or removed as long as it is held. Its path is then taken
//! from the open handle, without a link or junction. This is the one open with
//! `FILE_FLAG_BACKUP_SEMANTICS`, because no directory opens without it; nothing
//! is read or written through that handle.
//!
//! **The file beside the target** is created by that path, new, with the rights
//! to write and to delete, shared for reading only, and without backup
//! semantics: the access list of the directory decides whether this account may
//! add a file to it. As long as it is open nobody else can rename or remove it,
//! so the directory is not empty and cannot be made a junction. Between the hold
//! and the creation an empty directory can: so the new file is asked where it
//! is, and removed again if that is not the directory that is held.
//!
//! **The rename** goes through the handle of that file (`NtSetInformationFile`
//! with `FILE_RENAME_INFORMATION`), to a bare name without a root directory,
//! which to the kernel means the directory the file is in, whatever a path means
//! by now. (`SetFileInformationByHandle` would take the bare name as a path
//! under the directory this process is in.) Without `ReplaceIfExists` it fails if
//! anything has the name. With it the system replaces a file or a link to one,
//! and refuses a directory, a file marked read-only, a file that somebody holds
//! open without sharing it for delete, and a file this account may not remove.
//!
//! **The removal** of a file that did not take its name goes through the same
//! handle (`FILE_DISPOSITION_INFO`), when it is dropped: the file goes when its
//! last handle is closed.
//!
//! **A file to send** is opened for reading without backup semantics, so that the
//! access list of the file and the way another program holds it decide, also for
//! an account that may back up files. A directory then answers like a file that
//! may not be read, and is told from one by a look at its attributes.
//!
//! `tempfile`, which did this by path before, also cleared the attribute
//! "temporary" that it had given the file. Here the file never has it.
//!
//! Not guaranteed: the same on file systems and network shares that do not refuse
//! to rename a directory that is held, or do not keep others from a file that is
//! open; and that nothing at all appears elsewhere: a directory made a junction
//! between the hold and the creation gets an empty file beside the target where
//! it leads, for the moment until that is noticed.
//!
//! Names that mean a device wherever they are (`NUL`, `CON`, `COM1`, also as
//! `con.txt`), paths in the device namespace (`\\.\…`), verbatim paths of anything
//! but a file on a drive, a named volume or a share (`\\?\NUL`, `\\?\pipe\…`), the
//! pipes of a computer in the network and, for a target, a last name with a
//! colon (a stream of another file, or `C:name`, which is a path of its own) are
//! refused before anything is opened. It is the path as the system reads it that
//! is judged and then opened.
//!
//! A socket file (`AF_UNIX`) cannot be told from a regular file here, so replacing
//! takes it for one. Pipes and devices have no entry in a directory, so
//! [`Entry::Special`] is not expected on Windows.

use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix, absolute};

use reach_proto::transfer::Failure;
use windows_sys::Wdk::Storage::FileSystem::{FileRenameInformation, NtSetInformationFile};
use windows_sys::Win32::Foundation::{GENERIC_WRITE, HANDLE, RtlNtStatusToDosError};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_NAME_NORMALIZED, FILE_RENAME_INFO_0, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    FileDispositionInfo, GetFileType, GetFinalPathNameByHandleW, SECURITY_IDENTIFICATION,
    SetFileInformationByHandle, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

use super::{Entry, beside_name, split};
use crate::failure;

/// Nothing: a file has the rights its directory hands down.
pub(crate) type Rights = ();

/// The directory above a target, held open, and the path of the target in it.
#[derive(Debug)]
pub(crate) struct Target {
    /// As the open directory says, without a link in it.
    directory: PathBuf,
    /// The name in it: one that is no path of its own and no stream.
    name: OsString,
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

/// Whether Windows takes a name for a device, in any directory: the part before
/// the first dot or colon, without spaces at its end, is what counts. Windows 11
/// makes ordinary files of some of these, which other programs then cannot
/// handle; older versions open the device.
fn is_device_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let stem = name.split(['.', ':']).next().unwrap_or_default();
    let stem = stem.trim_end_matches(' ').to_ascii_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    ["COM", "LPT"].iter().any(|port| {
        let mut number = stem.strip_prefix(port).unwrap_or_default().chars();
        let is_number = matches!(
            number.next(),
            Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
        );
        is_number && number.next().is_none()
    })
}

/// Refuses a path that names a device, by the path alone: by a name that means
/// one in any directory, or by where it begins. It takes the path as [`meant`]
/// gives it.
fn refuse_device(path: &Path) -> Result<(), Failure> {
    let mut components = path.components();
    let begins_at_a_device = if let Some(Component::Prefix(prefix)) = components.next() {
        // Without it `\\?\C:` is the drive itself with all that is on it.
        let has_root = matches!(components.next(), Some(Component::RootDir));
        match prefix.kind() {
            Prefix::DeviceNS(_) => true,
            // `NUL`, `pipe`, and `GLOBALROOT`, which leads to every device.
            Prefix::Verbatim(name) => !(has_root && is_volume_name(name)),
            Prefix::VerbatimDisk(_) => !has_root,
            Prefix::VerbatimUNC(_, share) | Prefix::UNC(_, share) => is_no_share_of_files(share),
            Prefix::Disk(_) => false,
        }
    } else {
        false
    };
    if begins_at_a_device || path.file_name().is_some_and(is_device_name) {
        return Err(Failure::NotAFile);
    }
    Ok(())
}

/// `Volume{…}`, by which a volume can be named that has no drive.
fn is_volume_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name.strip_prefix("volume{")
        .is_some_and(|rest| rest.ends_with('}'))
}

/// The names under which a computer in the network, or this one, has pipes and
/// mailslots.
fn is_no_share_of_files(share: &OsStr) -> bool {
    ["pipe", "mailslot", "ipc$"]
        .iter()
        .any(|name| share.eq_ignore_ascii_case(name))
}

/// The path that the system would make of `path`, unless that names a device:
/// absolute, with `\\?\` for `//?/`, and with nothing at the end of a name that it
/// would leave out. A verbatim path stays as it is.
fn meant(path: &Path) -> Result<PathBuf, Failure> {
    refuse_drive_without_root(path)?;
    let path = absolute(path).map_err(|error| failure(&error))?;
    refuse_device(&path)?;
    Ok(path)
}

/// Refuses a last name that the system would not take as one name in the
/// directory: with a colon it is a stream of another file, or (`C:name`) a
/// path of its own, which replaces the directory when the two are joined.
fn refuse_more_than_a_name(name: &OsStr) -> Result<(), Failure> {
    let mut components = Path::new(name).components();
    let is_one_name = matches!(components.next(), Some(Component::Normal(only)) if only == name)
        && components.next().is_none();
    if !is_one_name || name.encode_wide().any(|unit| unit == u16::from(b':')) {
        return Err(Failure::NotAFile);
    }
    Ok(())
}

/// Opens the directory above a target, so that it keeps its name.
fn hold(parent: &Path) -> Result<File, Failure> {
    let held = OpenOptions::new()
        // Only an open that may read, write or delete counts for sharing.
        .read(true)
        // Not `FILE_SHARE_DELETE`, which a rename needs as well.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        // The path may turn out to be a pipe. Whoever serves it may learn who opens
        // it, not act as them. No test shows it: a server can only try once
        // something was written to it, and nothing is.
        .security_qos_flags(SECURITY_IDENTIFICATION)
        // Without this no directory can be opened. It also opens one for an
        // account that may back up files and has no access otherwise: nothing is
        // read through this handle, and the file in it is created without.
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
        // What Windows makes of the name, such as one that ends in a dot. A
        // resolved path would take it as it is written.
        let meant = meant(target)?;
        // The path as it was given: the other has lost a separator and a dot.
        split(target)?;
        let (parent, name) = split(&meant)?;
        refuse_more_than_a_name(name)?;
        Self::within(hold(parent)?, name)
    }

    /// The target `name` in a directory that is held.
    fn within(held: File, name: &OsStr) -> Result<Self, Failure> {
        let directory = final_path(&held).map_err(|error| failure(&error))?;
        Ok(Self {
            path: directory.join(name),
            name: name.to_owned(),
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
        self.create_beside_with(File::try_clone)
    }

    /// [`create_beside`](Self::create_beside) with the step that opens the file
    /// once more, which a test lets fail.
    fn create_beside_with(
        self,
        once_more: impl FnOnce(&File) -> io::Result<File>,
    ) -> io::Result<(Beside, File)> {
        // Only the name is taken from `tempfile`, and a new one if it is in use:
        // it neither creates the file nor removes it.
        let (file, path) = beside_name()
            .disable_cleanup(true)
            .make_in(&self.directory, create_new)?
            .into_parts();
        // Before anything that can fail: from here on dropping `beside` removes
        // the file from where it is.
        let beside = Beside {
            file,
            renamed: false,
            target: self,
        };
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        if final_path(&beside.file)? != beside.target.directory.join(name) {
            return Err(io::Error::other("the directory became a junction"));
        }
        let file = once_more(&beside.file)?;
        Ok((beside, file))
    }
}

/// Creates a file that nobody else can rename or remove while it is open. Fails
/// if anything has the name.
fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        // Which makes `create_new` valid; the access is the one below.
        .write(true)
        .create_new(true)
        // To rename and to remove the file through this handle.
        .access_mode(GENERIC_WRITE | DELETE)
        // Not for writing, and above all not `FILE_SHARE_DELETE`.
        .share_mode(FILE_SHARE_READ)
        // As in `hold`.
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(path)
}

/// The file beside a target.
#[derive(Debug)]
pub(crate) struct Beside {
    /// The open file once more: it is renamed and removed through this.
    file: File,
    renamed: bool,
    // After `file`, so that the file goes while the directory is held.
    target: Target,
}

impl Beside {
    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    /// Renames onto the target, and fails if anything is there.
    pub(crate) fn rename_to_free_name(&mut self) -> io::Result<()> {
        self.rename(false)
    }

    /// Renames onto the target, whatever is there. The system itself refuses a
    /// directory, a file that is read-only and one that is held open.
    pub(crate) fn rename_replacing(&mut self) -> io::Result<()> {
        self.rename(true)
    }

    fn rename(&mut self, replace: bool) -> io::Result<()> {
        rename_in_place(&self.file, &self.target.name, replace)?;
        self.renamed = true;
        Ok(())
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        if !self.renamed {
            // Nobody is left to tell if this fails.
            let _ = remove_when_closed(&self.file);
        }
    }
}

/// The units of the longest name a directory entry can have.
const MAX_NAME_UNITS: usize = 255;

/// `FILE_RENAME_INFORMATION` with room for a name, which that type has for one
/// unit. The fields before the name are its fields, in its order.
#[repr(C)]
struct RenameInfo {
    replace: FILE_RENAME_INFO_0,
    root_directory: HANDLE,
    /// In bytes, without an end.
    name_length: u32,
    name: [u16; MAX_NAME_UNITS + 1],
}

/// Gives an open file another name in the directory it is in.
///
/// By the call of the kernel: `SetFileInformationByHandle` takes a bare name as
/// a path under the directory this process is in.
#[allow(unsafe_code)]
fn rename_in_place(file: &File, name: &OsStr, replace: bool) -> io::Result<()> {
    let mut info = RenameInfo {
        replace: FILE_RENAME_INFO_0 {
            ReplaceIfExists: u8::from(replace),
        },
        // None, and a name without a separator: the directory of the file.
        root_directory: std::ptr::null_mut(),
        name_length: 0,
        name: [0; MAX_NAME_UNITS + 1],
    };
    let mut units = name.encode_wide();
    let mut length = 0_u32;
    // The last unit stays 0.
    for (place, unit) in info.name.iter_mut().take(MAX_NAME_UNITS).zip(&mut units) {
        // With a separator it would be a path, with a colon at its start a
        // stream of this file. `Target::find` lets neither through.
        if b"\\/:".map(u16::from).contains(&unit) {
            return Err(io::ErrorKind::InvalidFilename.into());
        }
        *place = unit;
        length = length.saturating_add(2);
    }
    if units.next().is_some() || length == 0 {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    info.name_length = length;
    let size = u32::try_from(size_of::<RenameInfo>()).map_err(io::Error::other)?;
    let mut done = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open for as long as the file is borrowed, and was
    // opened for calls that wait, as the standard library opens every file, so
    // nothing of this call outlives it. `done` is a writable status block of this
    // frame. The other pointer is to `size` readable bytes of `info`, which
    // lives to the end of the call and which the call only reads: it is
    // `repr(C)` with the fields of `FILE_RENAME_INFORMATION` followed by the
    // name, a length in bytes that is within the array, and no root directory,
    // so that the system reads no handle and no memory other than this.
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &raw mut done,
            (&raw const info).cast::<c_void>(),
            size,
            FileRenameInformation,
        )
    };
    if status < 0 {
        // SAFETY: the call takes a number and touches no memory.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code.cast_signed()));
    }
    Ok(())
}

/// Marks an open file so that it is removed when its last handle is closed.
#[allow(unsafe_code)]
fn remove_when_closed(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    let size = u32::try_from(size_of::<FILE_DISPOSITION_INFO>()).map_err(io::Error::other)?;
    // SAFETY: the handle is open for as long as the file is borrowed. The
    // pointer is to `size` readable bytes, the whole of the structure that this
    // class takes, which lives to the end of the call and which the call only
    // reads.
    let done = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast::<c_void>(),
            size,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Nothing to do: see [`Rights`].
pub(crate) fn take_rights(_file: &File, _rights: &Rights) -> io::Result<()> {
    Ok(())
}

/// Opens a regular file to read.
pub(crate) fn open_regular(path: &Path) -> Result<File, Failure> {
    let path = &meant(path)?;
    // Without `FILE_FLAG_BACKUP_SEMANTICS`: with it an account that may back up
    // files reads what its access list refuses, and what another program holds
    // for itself.
    let file = OpenOptions::new()
        .read(true)
        // As in `hold`.
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(path)
        .map_err(|error| match failure(&error) {
            // What a directory answers too. Its attributes say which it is;
            // nothing of it is read for that.
            Failure::Denied if fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) => {
                Failure::NotAFile
            }
            other => other,
        })?;
    // To the standard library a pipe or a device is a file as well. The path has
    // been judged; what a link leads to has not.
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

    #[test]
    fn a_file_beside_a_target_that_cannot_be_opened_once_more_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let target = Target::find(&dir.path().join("file")).unwrap();
        let mut seen = Vec::new();
        let failed = target.create_beside_with(|_| {
            seen = names(dir.path());
            Err(io::Error::other("no handle left"))
        });
        assert_eq!(seen.len(), 1, "there was no file to remove");
        assert_eq!(failed.unwrap_err().to_string(), "no handle left");
        assert_eq!(names(dir.path()), [""; 0]);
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

    /// The kernel takes more than a name: a path under the directory, and with a
    /// colon at its start a new name for the content of the file itself.
    #[test]
    fn only_a_bare_name_is_given_to_the_rename() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("below")).unwrap();
        let file = create_new(&dir.path().join("file")).unwrap();
        for name in [r"below\file", "below/file", ":stream", "file:stream", ""] {
            for replace in [false, true] {
                let error = rename_in_place(&file, name.as_ref(), replace).unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::InvalidFilename, "{name}");
            }
        }
        let long = "n".repeat(MAX_NAME_UNITS + 1);
        let error = rename_in_place(&file, long.as_ref(), false).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidFilename);
        drop(file);
        assert_eq!(names(dir.path()), ["below", "file"]);
        assert_eq!(names(&dir.path().join("below")), [""; 0]);
        assert_eq!(fs::read(dir.path().join("file")).unwrap(), b"");

        let file = create_new(&dir.path().join("longest")).unwrap();
        rename_in_place(&file, long[1..].as_ref(), false).unwrap();
    }

    /// What somebody who may write in the directory can try once the file beside
    /// the target is there: move that file away, put one of the same name where a
    /// junction will lead, and make the emptied directory that junction. Renaming
    /// and removing by path would then act on the other directory.
    #[test]
    fn a_directory_swapped_once_the_beside_file_is_there_redirects_nothing() {
        for ending in ["free name", "replacing", "dropped"] {
            let dir = tempfile::tempdir().unwrap();
            let [parent, elsewhere] = ["parent", "elsewhere"].map(|name| dir.path().join(name));
            fs::create_dir(&parent).unwrap();
            fs::create_dir(&elsewhere).unwrap();
            let target = Target::find(&parent.join("file")).unwrap();
            let (mut beside, file) = target.create_beside().unwrap();
            let [name] = names(&parent).try_into().unwrap();

            let _ = fs::rename(parent.join(&name), dir.path().join("moved"));
            fs::write(elsewhere.join(&name), "of another").unwrap();
            let script = "& { New-Item -Force -ItemType Junction -Path $args[0] -Target $args[1] }";
            let _ = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", script])
                .args([&parent, &elsewhere])
                .output()
                .unwrap();

            match ending {
                "free name" => beside.rename_to_free_name().unwrap(),
                "replacing" => beside.rename_replacing().unwrap(),
                _ => {}
            }
            drop(file);
            drop(beside);
            assert_eq!(names(&elsewhere), std::slice::from_ref(&name), "{ending}");
            let untouched = fs::read_to_string(elsewhere.join(&name)).unwrap();
            assert_eq!(untouched, "of another", "{ending}");
            assert!(!fs::symlink_metadata(&parent).unwrap().is_symlink());
            let expected: &[&str] = if ending == "dropped" { &[] } else { &["file"] };
            assert_eq!(names(&parent), expected, "{ending}");
            assert_eq!(names(dir.path()), ["elsewhere", "parent"], "{ending}");
        }
    }
}
