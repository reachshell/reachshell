//! Directories by their handles: one that is held keeps its name and place, says
//! where it is, and takes a new directory whatever its path means by then. And the
//! directories that the system names.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut, slice_from_raw_parts};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
    NtCreateFile,
};
use windows_sys::Win32::Foundation::{OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_NAME_NORMALIZED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, GetFinalPathNameByHandleW, SECURITY_IDENTIFICATION, VOLUME_NAME_DOS,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86, KF_FLAG_DEFAULT,
    SHGetKnownFolderPath,
};
use windows_sys::core::GUID;

use super::is_one_name;

/// `text` as the system takes it, with a NUL at its end. One within it would cut
/// it short, and is refused.
pub(super) fn units(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<u16> = text.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    units.push(0);
    Ok(units)
}

/// Opens the directory `path` without sharing its deletion: while the handle
/// lives the directory cannot be renamed or removed, and on NTFS none above the
/// place where it really is. A link or junction in its place is refused; one
/// further up is followed, so whoever uses the directory by a path takes that
/// from [`resolved_path`].
pub fn hold_dir(path: &Path) -> io::Result<File> {
    let held = OpenOptions::new()
        // Only an open that may read, write or delete counts for sharing. It is
        // also the right to ask for the label.
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let found = held.metadata()?;
    if found.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("it is a link to another place"));
    }
    if !found.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(held)
}

/// Where an open file or directory is, without a link or junction in the path:
/// `\\?\C:\…`.
#[allow(unsafe_code)]
pub fn resolved_path(file: &File) -> io::Result<PathBuf> {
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

/// The system directory, usually `C:\Windows\System32`, as the system itself names
/// it. `SystemRoot` and `windir` say the same until a program of the user changes
/// them.
#[allow(unsafe_code)]
pub fn system_directory() -> io::Result<PathBuf> {
    // The call says if it is not enough.
    let mut buffer = vec![0_u16; 260];
    loop {
        let room = u32::try_from(buffer.len()).map_err(io::Error::other)?;
        // SAFETY: the pointer is to `room` writable values of the buffer, which
        // nothing else uses during the call, and the call writes no more than that.
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), room) };
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        // As with `GetFinalPathNameByHandleW`: the length, or the room it needs.
        let length = usize::try_from(length).map_err(io::Error::other)?;
        match buffer.get(..length) {
            Some(path) if length < buffer.len() => return Ok(OsString::from_wide(path).into()),
            _ => buffer.resize(length.saturating_add(1), 0),
        }
    }
}

/// The folders for programs that are installed for every user, as the system itself
/// names them and without a link or junction: `\\?\C:\Program Files` and, for
/// programs of 32 bits, `\\?\C:\Program Files (x86)`. Never from the environment.
///
/// As Windows sets them up, only administrators can write there; but not all that is
/// below them comes from one: in `WindowsApps` are the packages that a user without
/// administrator rights installed, and in `ModifiableWindowsApps` what some of them
/// let their user change.
///
/// One that this system does not have, or that cannot be resolved, is left out.
///
/// # Errors
///
/// None of them is there; says why of the last one.
pub fn program_folders() -> io::Result<Vec<PathBuf>> {
    each_once(
        [
            FOLDERID_ProgramFiles,
            FOLDERID_ProgramFilesX64,
            FOLDERID_ProgramFilesX86,
        ]
        .iter()
        .map(|id| known_folder(id).and_then(std::fs::canonicalize)),
    )
}

/// The folders that were found, or the last error if none was.
fn each_once(asked: impl Iterator<Item = io::Result<PathBuf>>) -> io::Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for folder in asked {
        match folder {
            Ok(folder) if !folders.contains(&folder) => folders.push(folder),
            Ok(_) => {}
            Err(error) => last = error,
        }
    }
    if folders.is_empty() {
        return Err(last);
    }
    Ok(folders)
}

/// The text of `SHGetKnownFolderPath`, freed on drop.
struct KnownPath(*mut u16);

impl Drop for KnownPath {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the pointer is the one the call gave, which is to be freed by
        // this function whether or not it succeeded and may be null; it is freed
        // only here.
        unsafe { CoTaskMemFree(self.0.cast()) }
    }
}

#[allow(unsafe_code)]
fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let flags = u32::try_from(KF_FLAG_DEFAULT).map_err(io::Error::other)?;
    let mut path = KnownPath(null_mut());
    // SAFETY: `id` is borrowed for the call, a null token means this user, and the
    // out pointer is to a local.
    let result = unsafe { SHGetKnownFolderPath(id, flags, null_mut(), &mut path.0) };
    if result < 0 || path.0.is_null() {
        return Err(io::Error::other(format!(
            "a folder of the system is not known: {result:#x}"
        )));
    }
    let mut length = 0_usize;
    // SAFETY: on success the text ends in a NUL, and every value read here is the
    // NUL or before it.
    while unsafe { path.0.add(length).read() } != 0 {
        length = length.saturating_add(1);
    }
    // SAFETY: these `length` values were just read. Nobody writes them, and they
    // are not freed before `path` is dropped, after the last use of the slice.
    let text = unsafe { &*slice_from_raw_parts(path.0.cast_const(), length) };
    Ok(OsString::from_wide(text).into())
}

/// Creates the directory `name` in the directory `parent`, which is named by its
/// handle and not by a path. The new directory is open to be read and, while the
/// handle lives, cannot be renamed or removed.
///
/// # Errors
///
/// [`io::ErrorKind::AlreadyExists`] if anything has the name, and
/// [`io::ErrorKind::InvalidFilename`] for more than a name.
#[allow(unsafe_code)]
pub fn create_dir_in(parent: &File, name: &OsStr) -> io::Result<File> {
    // To the kernel a separator would lead further down, and a colon name a
    // stream.
    if !is_one_name(name) {
        return Err(io::ErrorKind::InvalidFilename.into());
    }
    let mut name = units(name)?;
    // In bytes, without the NUL, which this structure does not need.
    let length = name.len().saturating_sub(1).saturating_mul(2);
    let length = u16::try_from(length).map_err(|_| io::ErrorKind::InvalidFilename)?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: u32::try_from(size_of::<OBJECT_ATTRIBUTES>()).map_err(io::Error::other)?,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &raw const name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: null(),
        SecurityQualityOfService: null(),
    };
    let mut done = IO_STATUS_BLOCK::default();
    let mut made = null_mut();
    // SAFETY: the parent's handle is open for as long as it is borrowed.
    // `attributes` has its own size and points to `name`, whose buffer has
    // `length` bytes; all three are locals that live to the end of the call and
    // are only read. The out pointers are to locals. The parts not given may be
    // null, with a length of 0 for the last. The handle is one for calls that
    // wait (`FILE_SYNCHRONOUS_IO_NONALERT`), so that nothing outlives this call.
    let status = unsafe {
        NtCreateFile(
            &mut made,
            FILE_GENERIC_READ,
            &raw const attributes,
            &mut done,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            null(),
            0,
        )
    };
    if status < 0 {
        // SAFETY: the call takes a number and touches no memory.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code.cast_signed()));
    }
    // SAFETY: the call succeeded and set this handle; nothing else owns it.
    Ok(File::from(unsafe { OwnedHandle::from_raw_handle(made) }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn junction(at: &Path, to: &Path) {
        let output = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([at, to])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    #[test]
    fn why_there_is_no_folder_is_the_error_of_the_last() {
        let fails = |text: &str| Err(io::Error::other(text.to_owned()));
        let none = each_once([fails("first"), fails("last")].into_iter());
        assert_eq!(none.unwrap_err().to_string(), "last");
        let [one, two] = ["one", "two"].map(PathBuf::from);
        let asked = [
            Ok(one.clone()),
            fails("a"),
            Ok(one.clone()),
            Ok(two.clone()),
        ];
        assert_eq!(each_once(asked.into_iter()).unwrap(), [one, two]);
    }

    /// Runs itself again with every variable that names one of them changed.
    #[test]
    fn the_directories_of_the_system_are_not_taken_from_the_environment() {
        const EXPECTED: &str = "REACH_TRANSFER_TEST_PLACES";
        let said = || {
            let mut said = system_directory().unwrap().display().to_string();
            for folder in program_folders().unwrap() {
                said = format!("{said}|{}", folder.display());
            }
            said
        };
        if let Some(expected) = std::env::var_os(EXPECTED) {
            assert_eq!(said(), expected.to_str().unwrap());
            return;
        }
        let all = said();
        let real = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let canonical = |path: &Path| fs::canonicalize(path).unwrap();
        assert_eq!(canonical(&system_directory().unwrap()), canonical(&real));
        let programs = PathBuf::from(std::env::var_os("ProgramFiles").unwrap());
        assert!(program_folders().unwrap().contains(&canonical(&programs)));

        let planted = tempfile::tempdir().unwrap();
        fs::create_dir(planted.path().join("System32")).unwrap();
        let mut again = std::process::Command::new(std::env::current_exe().unwrap());
        again.args([
            "--exact",
            "platform::windows::places::tests::the_directories_of_the_system_are_not_taken_from_the_environment",
        ]);
        for name in [
            "SystemRoot",
            "windir",
            "ProgramFiles",
            "ProgramW6432",
            "ProgramFiles(x86)",
        ] {
            again.env(name, planted.path());
        }
        let output = again.env(EXPECTED, all).output().unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{output:?}"
        );
    }

    #[test]
    fn a_held_folder_cannot_be_renamed_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let above = dir.path().join("above");
        let folder = above.join("folder");
        fs::create_dir_all(&folder).unwrap();
        let held = hold_dir(&folder).unwrap();
        fs::rename(&folder, above.join("away")).unwrap_err();
        fs::rename(&above, dir.path().join("away")).unwrap_err();
        fs::remove_dir(&folder).unwrap_err();
        assert!(folder.is_dir());
        // Whoever holds it can do so more than once: two hosts share a folder.
        hold_dir(&folder).unwrap();
        drop(held);
        fs::rename(&folder, above.join("away")).unwrap();
    }

    #[test]
    fn only_a_directory_itself_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let [folder, link, file] = ["folder", "link", "file"].map(|name| dir.path().join(name));
        fs::create_dir(&folder).unwrap();
        fs::write(&file, "").unwrap();
        junction(&link, &folder);
        assert!(hold_dir(&link).unwrap_err().to_string().contains("a link"));
        assert_eq!(
            hold_dir(&file).unwrap_err().kind(),
            io::ErrorKind::NotADirectory
        );
        // Through one further up, and then named by where it is.
        fs::create_dir(folder.join("below")).unwrap();
        let held = hold_dir(&link.join("below")).unwrap();
        let real = fs::canonicalize(&folder).unwrap().join("below");
        assert_eq!(resolved_path(&held).unwrap(), real);
    }

    #[test]
    fn a_directory_is_made_in_the_held_one_whatever_its_path_means_by_then() {
        let dir = tempfile::tempdir().unwrap();
        let [first, second, link] = ["first", "second", "link"].map(|name| dir.path().join(name));
        for parent in [&first, &second] {
            fs::create_dir_all(parent.join("folder")).unwrap();
        }
        junction(&link, &first);
        let held = hold_dir(&link.join("folder")).unwrap();
        fs::remove_dir(&link).unwrap();
        junction(&link, &second);
        let made = create_dir_in(&held, "new".as_ref()).unwrap();
        assert!(first.join("folder").join("new").is_dir());
        assert!(!second.join("folder").join("new").exists());
        fs::remove_dir(first.join("folder").join("new")).unwrap_err();
        drop(made);

        let there = create_dir_in(&held, "new".as_ref()).unwrap_err();
        assert_eq!(there.kind(), io::ErrorKind::AlreadyExists);
        for more in [
            "",
            ".",
            "..",
            r"new\below",
            "new/below",
            r"\new",
            "new:stream",
            "C:new",
        ] {
            let refused = create_dir_in(&held, more.as_ref()).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::InvalidFilename, "{more}");
        }
    }
}
