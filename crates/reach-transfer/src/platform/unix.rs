//! Unix: everything happens relative to the directory above the target, which is
//! opened once. Swapping a part of its path afterwards redirects nothing. On
//! Linux it is opened as a place only (`O_PATH`), which does not take the right
//! to list it; macOS opens no directory that may not be read.
//!
//! Not guaranteed: anything against somebody who may write in that directory.
//! They can replace the file beside the target as they can the target itself.
//! And a device, pipe or socket that appears at the target in the moment between
//! the last look at it and a rename with `force` is replaced: no rename spares
//! only those.
//!
//! Access lists: on Linux the one a directory hands down is removed from a file
//! that takes over the rights of a replaced one (`take_rights`), and a replaced
//! file that has one itself hands on its owner's bits only: what it shows as the
//! bits of its group is the mask of the list, which its group may never have had.
//! On macOS none is looked at. There a list is kept apart from the bits, which
//! mean what they say; it is not handed on.
//!
//! A known limit: exFAT on macOS has neither a rename that does not replace nor a
//! second name for a file. A transfer onto it without `force` fails with
//! [`Failure::Io`], and only once all content has arrived. With it the replacing
//! rename is used, and whether something was replaced is what a look right
//! before it found.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use reach_proto::transfer::Failure;
use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, RenameFlags, Stat, fchmod, fchown, fstat, linkat, open,
    openat, renameat, renameat_with, unlinkat,
};
use rustix::io::Errno;

use super::{Entry, beside_name, split};
use crate::failure;

/// The lower nine permission bits, and the group that three of them are for.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rights {
    mode: Mode,
    group: Gid,
}

/// The directory above a target, held open, and the name in it.
#[derive(Debug)]
pub(crate) struct Target {
    directory: OwnedFd,
    name: OsString,
}

/// How the directory above a target is opened. Nothing lists it, so on Linux it
/// need not be readable.
#[cfg(target_os = "linux")]
const AS_A_PLACE: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const AS_A_PLACE: OFlags = OFlags::RDONLY;

impl Target {
    pub(crate) fn find(target: &Path) -> Result<Self, Failure> {
        let (parent, name) = split(target)?;
        let flags = AS_A_PLACE | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let directory = open(parent, flags, Mode::empty()).map_err(|error| match error {
            Errno::NOENT | Errno::NOTDIR => Failure::NoParent,
            error => failure(&error.into()),
        })?;
        Ok(Self {
            directory,
            name: name.to_owned(),
        })
    }

    pub(crate) fn entry(&self) -> io::Result<Option<Entry>> {
        let (stat, has_list) = match look_at(&self.directory, &self.name) {
            Ok(looked) => looked,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => Entry::Directory,
            // Never setuid, setgid or sticky: the content is another one.
            FileType::RegularFile => Entry::File(Rights {
                mode: Mode::from_raw_mode(stat.st_mode)
                    & if has_list {
                        Mode::RWXU
                    } else {
                        Mode::RWXU | Mode::RWXG | Mode::RWXO
                    },
                group: Gid::from_raw(stat.st_gid),
            }),
            FileType::Symlink => Entry::Link,
            _ => Entry::Special,
        }))
    }

    pub(crate) fn create_beside(self) -> io::Result<(Beside, File)> {
        // Only the name is taken from `tempfile`, which knows no directory but by
        // its path: it neither creates the file nor removes it. The directory
        // named here is never used.
        let (file, path) = beside_name()
            .disable_cleanup(true)
            .make_in("/", |path| {
                let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                create_new(&self.directory, name.as_ref())
            })?
            .into_parts();
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let beside = Beside {
            name: name.to_owned(),
            target: self,
            renamed: false,
        };
        Ok((beside, file))
    }
}

/// What is under a name, without following a link, and whether it is a regular
/// file with an access list. Both are asked of the one entry that is opened, as
/// a place only: that takes no right to it and does nothing to a device.
#[cfg(target_os = "linux")]
fn look_at(directory: &OwnedFd, name: &OsStr) -> Result<(Stat, bool), Errno> {
    use std::os::fd::AsRawFd;

    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let entry = openat(directory, name, flags, Mode::empty())?;
    let stat = fstat(&entry)?;
    let has_list = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && {
        // Attributes cannot be asked of such a descriptor itself.
        let open = format!("/proc/self/fd/{}", entry.as_raw_fd());
        may_have_list(rustix::fs::getxattr(open, ACCESS_LIST, &mut [0_u8; 0]))
    };
    Ok((stat, has_list))
}

/// The same without the question about a list: see the top of this file.
#[cfg(not(target_os = "linux"))]
fn look_at(directory: &OwnedFd, name: &OsStr) -> Result<(Stat, bool), Errno> {
    let stat = rustix::fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok((stat, false))
}

#[cfg(target_os = "linux")]
const ACCESS_LIST: &str = "system.posix_acl_access";

/// Whether a file has to be taken for one with an access list, by the answer to
/// the question how long that is. Where it cannot be asked (no `/proc`) it may
/// have one.
#[cfg(target_os = "linux")]
fn may_have_list(length: Result<usize, Errno>) -> bool {
    // `NODATA`: it has none. `NOTSUP`: the file system knows none.
    !matches!(length, Err(Errno::NODATA | Errno::NOTSUP))
}

/// Creates a file for its owner only. Fails if anything has the name, also a link
/// that leads nowhere.
fn create_new(directory: &OwnedFd, name: &Path) -> io::Result<File> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let file = openat(directory, name, flags, Mode::RUSR | Mode::WUSR)?;
    Ok(file.into())
}

/// The file beside a target.
#[derive(Debug)]
pub(crate) struct Beside {
    target: Target,
    name: OsString,
    renamed: bool,
}

impl Beside {
    pub(crate) fn target(&self) -> &Target {
        &self.target
    }

    /// Renames onto the target, and fails if anything is there. Where there is
    /// no way to do that, [`is_unsupported`] knows the error.
    pub(crate) fn rename_to_free_name(&mut self) -> io::Result<()> {
        let Target { directory, name } = &self.target;
        let flags = RenameFlags::NOREPLACE;
        let renamed = renameat_with(directory, &self.name, directory, name, flags);
        self.renamed = take_free_name(renamed, || self.link_to_free_name())?;
        Ok(())
    }

    /// The same in two steps: a second name for the file, which fails if anything
    /// has it, and then the first name goes, when this is dropped.
    fn link_to_free_name(&self) -> Result<(), Errno> {
        let Target { directory, name } = &self.target;
        linkat(directory, &self.name, directory, name, AtFlags::empty())
    }

    /// Renames onto the target, whatever is there. The system itself refuses a
    /// directory.
    pub(crate) fn rename_replacing(&mut self) -> io::Result<()> {
        let Target { directory, name } = &self.target;
        renameat(directory, &self.name, directory, name)?;
        self.renamed = true;
        Ok(())
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        if !self.renamed {
            // Nobody is left to tell if this fails.
            let _ = unlinkat(&self.target.directory, &self.name, AtFlags::empty());
        }
    }
}

/// Stands in an error of [`Beside::rename_to_free_name`] for: there is no way
/// here to take a name only if it is free.
#[derive(Debug)]
struct Unsupported(Errno);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no rename that does not replace: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

/// The error for that. Its kind is the one of `link`, so that without `force`
/// the transfer fails as the link did.
pub(crate) fn unsupported(link: Errno) -> io::Error {
    io::Error::new(io::Error::from(link).kind(), Unsupported(link))
}

/// Whether [`Beside::rename_to_free_name`] failed only because this system or
/// file system has no way to do it.
pub(crate) fn is_unsupported(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<Unsupported>())
}

/// Goes on from the answer to a rename that does not replace. Where that does not
/// exist (an old kernel, or a file system without it) a second name is given
/// with `link`. Returns whether the first name is gone.
///
/// The file systems of the test machines all have the rename, so this is a
/// function of the two answers, and tested as one.
fn take_free_name(
    renamed: Result<(), Errno>,
    link: impl FnOnce() -> Result<(), Errno>,
) -> io::Result<bool> {
    let Err(rename) = renamed else {
        return Ok(true);
    };
    if !NO_SUCH_RENAME.contains(&rename) {
        return Err(rename.into());
    }
    match link() {
        Ok(()) => Ok(false),
        // The one thing a link says about the name. Whatever else keeps it from
        // being made, the rename that replaces is then what is left, and asks
        // for itself what is allowed.
        Err(Errno::EXIST) => Err(Errno::EXIST.into()),
        Err(error) => Err(unsupported(error)),
    }
}

// `INVAL` is how renameat2(2) refuses a flag the file system does not know. Its
// other reasons are a wrong set of flags and a directory moved into itself,
// neither possible here; a name the file system cannot store (FAT) may answer it
// too, and the replacing rename then fails for it as well.
#[cfg(target_os = "linux")]
const NO_SUCH_RENAME: [Errno; 3] = [Errno::NOSYS, Errno::INVAL, Errno::OPNOTSUPP];

// macOS answers `NOTSUP`, and rustix `NOSYS` where the system lacks the call.
// `INVAL` (rename(2): wrong flags, `.` or `..`) does not mean it there.
#[cfg(not(target_os = "linux"))]
const NO_SUCH_RENAME: [Errno; 3] = [Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP];

/// Gives an open file these rights. The owner stays who this process is.
///
/// A process may give a file only to a group it is in, unless it is root. If it
/// may not, only the owner's bits stay, so that nobody gains access: the group's
/// were not meant for the group the file has, and members of the old group, whom
/// the old bits may have shut out, are now among the others.
///
/// Linux: an access list that the directory handed down to the new file is
/// removed first. The mode for its owner only masked it; with the group's bits
/// of another file the users and groups it names would get in. If it cannot be
/// removed, only the owner's bits stay as well.
pub(crate) fn take_rights(file: &File, rights: &Rights) -> io::Result<()> {
    let group_given = fchown(file, None, Some(rights.group)).is_ok();
    let mode = if group_given && without_access_list(file) {
        rights.mode
    } else {
        rights.mode & Mode::RWXU
    };
    Ok(fchmod(file, mode)?)
}

/// Removes the access list of an open file, so that its permission bits are all
/// that counts. Whether the file is now without one.
#[cfg(target_os = "linux")]
fn without_access_list(file: &File) -> bool {
    match rustix::fs::fremovexattr(file, ACCESS_LIST) {
        // `NODATA`: it has none. `NOTSUP`: the file system knows none.
        Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => true,
        // No test comes here: the owner of a file may always remove its list.
        Err(_) => false,
    }
}

/// Elsewhere nothing is looked at: an access list of macOS grants what it
/// grants whatever the permission bits are, before the rights are taken as
/// after.
#[cfg(not(target_os = "linux"))]
fn without_access_list(_file: &File) -> bool {
    true
}

/// Opens a regular file to read.
pub(crate) fn open_regular(path: &Path) -> Result<File, Failure> {
    // `NONBLOCK`: opening a pipe would otherwise wait for somebody to write. It
    // means nothing for a regular file.
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = open(path, flags, Mode::empty()).map_err(|error| {
        // What a socket answers, on Linux and on macOS.
        if [Errno::NXIO, Errno::OPNOTSUPP].contains(&error) {
            Failure::NotAFile
        } else {
            failure(&error.into())
        }
    })?;
    let stat = fstat(&file).map_err(|error| failure(&error.into()))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Failure::NotAFile);
    }
    Ok(file.into())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    /// Written past the capture of the test runner, so that it shows.
    fn skipped(why: &[u8]) {
        let _ = io::Write::write_all(&mut io::stderr(), why);
    }

    #[test]
    fn a_group_that_cannot_be_given_leaves_the_file_to_its_owner() {
        use std::os::unix::fs::MetadataExt;

        if rustix::process::geteuid().is_root() {
            skipped(b"SKIPPED: root may give a file any group\n");
            return;
        }
        let file = tempfile::tempfile().unwrap();
        fchmod(&file, Mode::RUSR | Mode::WUSR).unwrap();
        if file.metadata().unwrap().mode() & 0o7777 != 0o600 {
            skipped(b"SKIPPED: the file system keeps no permission bits\n");
            return;
        }
        let before = file.metadata().unwrap().gid();
        // The second shuts its group out, whose members are others to a file of
        // another group.
        for (mode, expected) in [(0o664, 0o600), (0o604, 0o600), (0o755, 0o700)] {
            let rights = Rights {
                mode: Mode::from_raw_mode(mode),
                // A number no account is given.
                group: Gid::from_raw(3_999_999),
            };
            take_rights(&file, &rights).unwrap();
            let after = file.metadata().unwrap();
            assert_eq!(after.gid(), before);
            assert_eq!(after.mode() & 0o7777, expected, "{mode:o}");
        }
    }

    #[test]
    fn a_planted_name_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "before").unwrap();
        symlink(dir.path().join("file"), dir.path().join("link")).unwrap();
        symlink(dir.path().join("nothing"), dir.path().join("dangling")).unwrap();
        let target = Target::find(&dir.path().join("target")).unwrap();
        for name in ["file", "link", "dangling"] {
            let error = create_new(&target.directory, name.as_ref()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{name}");
        }
        assert_eq!(
            fs::read_to_string(dir.path().join("file")).unwrap(),
            "before"
        );
        assert!(!dir.path().join("nothing").exists());
    }

    /// The file systems of the tests all have the rename that does not replace,
    /// so what stands in for it is called directly.
    #[test]
    fn a_second_name_stands_in_for_the_rename_and_does_not_replace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("target");
        let beside = || Target::find(&path).unwrap().create_beside().unwrap().0;

        let first = beside();
        match first.link_to_free_name() {
            // exFAT on macOS.
            Err(Errno::NOTSUP) => {
                skipped(b"SKIPPED: the file system has no second names\n");
                return;
            }
            linked => linked.unwrap(),
        }
        drop(first);
        assert!(path.is_file());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::write(&path, "before").unwrap();
        let second = beside();
        assert_eq!(second.link_to_free_name(), Err(Errno::EXIST));
        drop(second);
        assert_eq!(fs::read_to_string(&path).unwrap(), "before");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Each answer of the rename with each of the link: what is said about the
    /// name, and when the replacing rename is what is left.
    #[test]
    fn a_missing_rename_leads_to_the_link_and_a_failed_link_to_unsupported() {
        const OTHER: [Errno; 5] = [
            Errno::ACCESS,
            Errno::EXIST,
            Errno::IO,
            Errno::NOSPC,
            Errno::PERM,
        ];
        // The answer by which the file systems of this system say it.
        let missing = if cfg!(target_os = "linux") {
            Errno::INVAL
        } else {
            Errno::NOTSUP
        };
        let not_asked = || -> Result<(), Errno> { panic!("a link was made") };
        assert!(take_free_name(Ok(()), not_asked).unwrap());
        for rename in OTHER {
            let error = take_free_name(Err(rename), not_asked).unwrap_err();
            assert!(!is_unsupported(&error), "{rename}");
            assert_eq!(error.raw_os_error(), Some(rename.raw_os_error()));
        }
        if cfg!(not(target_os = "linux")) {
            let error = take_free_name(Err(Errno::INVAL), not_asked).unwrap_err();
            assert!(!is_unsupported(&error));
        }
        for rename in [missing, Errno::NOSYS, Errno::OPNOTSUPP] {
            assert!(!take_free_name(Err(rename), || Ok(())).unwrap(), "{rename}");
            let there = take_free_name(Err(rename), || Err(Errno::EXIST)).unwrap_err();
            assert!(!is_unsupported(&there), "{rename}");
            assert_eq!(failure(&there), Failure::Exists);
            // Also a code that no system documents for it.
            for link in [Errno::PERM, Errno::NOTSUP, Errno::NOSYS, Errno::IO] {
                let error = take_free_name(Err(rename), || Err(link)).unwrap_err();
                assert!(is_unsupported(&error), "{rename}, {link}");
                assert_eq!(failure(&error), failure(&link.into()), "{link}");
            }
        }
    }

    /// Where it cannot be asked for the list, the file counts as one with a list.
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_clear_no_means_that_there_is_no_access_list() {
        assert!(!may_have_list(Err(Errno::NODATA)));
        assert!(!may_have_list(Err(Errno::NOTSUP)));
        assert!(may_have_list(Ok(44)));
        for unclear in [Errno::NOENT, Errno::ACCESS, Errno::RANGE, Errno::IO] {
            assert!(may_have_list(Err(unclear)), "{unclear}");
        }
    }

    #[test]
    fn an_unsupported_rename_is_known_and_fails_as_the_link_did() {
        for link in [Errno::PERM, Errno::NOTSUP, Errno::NOSYS] {
            let plain = io::Error::from(link);
            let error = unsupported(link);
            assert!(is_unsupported(&error));
            assert!(!is_unsupported(&plain));
            assert_eq!(failure(&error), failure(&plain), "{link}");
            let said = error.to_string();
            assert!(said.contains("no rename that does not replace"), "{said}");
        }
    }

    /// The host starts shells while it reads a file for the helper.
    #[test]
    fn a_file_that_is_read_is_not_inherited() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, "").unwrap();
        let file = open_regular(&path).unwrap();
        let flags = rustix::io::fcntl_getfd(&file).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
    }
}
