//! Unix: everything happens relative to the directory above the target, which is
//! opened once. Swapping a part of its path afterwards redirects nothing.
//!
//! Not guaranteed: anything against somebody who may write in that directory.
//! They can replace the file beside the target as they can the target itself.
//! And a device, pipe or socket that appears at the target in the moment between
//! the last look at it and a rename with `force` is replaced: no rename spares
//! only those.
//!
//! Access lists: on Linux the one a directory hands down is removed from a file
//! that takes over the rights of a replaced one (`take_rights`). That of the
//! replaced file is not read: its group bits are then the mask of its list. On
//! macOS none is looked at.
//!
//! A known limit: exFAT on macOS has neither a rename that does not replace nor a
//! second name for a file. A transfer onto it without `force` fails with
//! [`Failure::Io`], and only once all content has arrived.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use reach_proto::transfer::Failure;
use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, RenameFlags, fchmod, fchown, fstat, linkat, open, openat,
    renameat, renameat_with, statat, unlinkat,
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

impl Target {
    pub(crate) fn find(target: &Path) -> Result<Self, Failure> {
        let (parent, name) = split(target)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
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
        let stat = match statat(&self.directory, &self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Ok(Some(match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => Entry::Directory,
            // Never setuid, setgid or sticky: the content is another one.
            FileType::RegularFile => Entry::File(Rights {
                mode: Mode::from_raw_mode(stat.st_mode) & (Mode::RWXU | Mode::RWXG | Mode::RWXO),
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

    /// Renames onto the target, and fails if anything is there.
    pub(crate) fn rename_to_free_name(&mut self) -> io::Result<()> {
        let Target { directory, name } = &self.target;
        let flags = RenameFlags::NOREPLACE;
        match renameat_with(directory, &self.name, directory, name, flags) {
            Ok(()) => {
                self.renamed = true;
                Ok(())
            }
            // An old kernel, or a file system that has no such rename. No test
            // comes here: those of the test machines all have it.
            Err(error)
                if [Errno::NOSYS, Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP]
                    .contains(&error) =>
            {
                self.link_to_free_name()
            }
            Err(error) => Err(error.into()),
        }
    }

    /// The same in two steps: a second name for the file, which fails if anything
    /// has it, and then the first name goes, when this is dropped.
    fn link_to_free_name(&self) -> io::Result<()> {
        let Target { directory, name } = &self.target;
        linkat(directory, &self.name, directory, name, AtFlags::empty())?;
        Ok(())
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
    match rustix::fs::fremovexattr(file, "system.posix_acl_access") {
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

    #[test]
    fn a_group_that_cannot_be_given_leaves_the_file_to_its_owner() {
        use std::os::unix::fs::MetadataExt;

        if rustix::process::geteuid().is_root() {
            // Written past the capture of the test runner, so that it shows.
            let _ = io::Write::write_all(
                &mut io::stderr(),
                b"SKIPPED: root may give a file any group\n",
            );
            return;
        }
        let file = tempfile::tempfile().unwrap();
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
        first.link_to_free_name().unwrap();
        drop(first);
        assert!(path.is_file());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::write(&path, "before").unwrap();
        let second = beside();
        let error = second.link_to_free_name().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        drop(second);
        assert_eq!(fs::read_to_string(&path).unwrap(), "before");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
