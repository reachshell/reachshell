//! The receiving side: a file beside the target that takes its name when whole.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use reach_proto::limits::MAX_TRANSFER_SIZE;
use reach_proto::transfer::Failure;
use sha2::{Digest, Sha256};

use crate::failure;
use crate::platform::{self, Beside, Entry, Target};

/// A file that is arriving. Its content goes into a file beside the target, which
/// [`commit`](Self::commit) renames once size and hash are right. Dropping it
/// before that removes the file beside the target and leaves the target alone.
#[derive(Debug)]
pub struct Incoming {
    // Before `beside`, so that it is closed when the file is removed.
    file: File,
    beside: Beside,
    force: bool,
    written: u64,
    hash: Sha256,
    /// The first failure to write or to sync. What is in the file is unknown
    /// after one.
    failed: Option<Failure>,
}

impl Incoming {
    /// Creates the file beside `target`. Only with `force` is something at the
    /// target replaced, and only a regular file or a link: never a directory, a
    /// device, a pipe or a socket.
    ///
    /// The directory above the target is found once, here. Whatever happens to
    /// the path afterwards, the file arrives in that directory.
    ///
    /// # Errors
    ///
    /// What can be refused now, before any content is sent:
    /// [`Failure::NoParent`], [`Failure::IsADirectory`], [`Failure::Exists`]
    /// without `force`, [`Failure::NotAFile`] with it, and what the operating system refuses.
    pub fn create(target: &Path, force: bool) -> Result<Self, Failure> {
        let target = Target::find(target)?;
        // A courtesy to the sender: `commit` is what holds against anything that
        // changes from here on.
        match target.entry().map_err(|error| failure(&error))? {
            Some(Entry::Directory) => return Err(Failure::IsADirectory),
            Some(_) if !force => return Err(Failure::Exists),
            Some(Entry::Special) => return Err(Failure::NotAFile),
            _ => {}
        }
        let (beside, file) = target.create_beside().map_err(|error| failure(&error))?;
        Ok(Self {
            file,
            beside,
            force,
            written: 0,
            hash: Sha256::new(),
            failed: None,
        })
    }

    /// Writes the next bytes of the content, however many.
    ///
    /// # Errors
    ///
    /// [`Failure::Mismatch`] if the content would be larger than
    /// [`MAX_TRANSFER_SIZE`], otherwise what the operating system refuses. After
    /// an error every further call fails, and so does [`commit`](Self::commit).
    pub fn write(&mut self, block: &[u8]) -> Result<(), Failure> {
        if let Some(failed) = self.failed {
            return Err(failed);
        }
        let result = self.append(block);
        self.failed = result.err();
        result
    }

    fn append(&mut self, block: &[u8]) -> Result<(), Failure> {
        let written = self.written.saturating_add(block.len() as u64);
        if written > MAX_TRANSFER_SIZE {
            return Err(Failure::Mismatch);
        }
        self.file
            .write_all(block)
            .map_err(|error| write_failure(&error))?;
        self.hash.update(block);
        self.written = written;
        Ok(())
    }

    /// Gives the file its name, if its content has the stated size and hash.
    /// Returns whether something was replaced. With `force`, on a file system
    /// that has no way to take a name only if it is free, that is what a look
    /// right before the rename found.
    ///
    /// # Errors
    ///
    /// [`Failure::Mismatch`] for another size or hash, [`Failure::Exists`] if
    /// something is at the target and `force` was not given,
    /// [`Failure::NotAFile`] if it was and that cannot be replaced,
    /// [`Failure::IsADirectory`], and what the operating system refuses. The
    /// target is as it was then, and the file beside it is removed.
    pub fn commit(mut self, size: u64, sha256: &[u8; 32]) -> Result<bool, Failure> {
        if let Some(failed) = self.failed {
            return Err(failed);
        }
        if self.written() != (size, *sha256) {
            return Err(Failure::Mismatch);
        }
        if self.force {
            self.replace()
        } else {
            self.appear()
        }
    }

    /// Renames onto a name that must be free. The rename itself checks that, so
    /// nothing can appear in between.
    fn appear(&mut self) -> Result<bool, Failure> {
        self.sync()?;
        let Err(error) = self.beside.rename_to_free_name() else {
            return Ok(false);
        };
        let failure = failure(&error);
        if failure == Failure::Exists
            && matches!(self.beside.target().entry(), Ok(Some(Entry::Directory)))
        {
            return Err(Failure::IsADirectory);
        }
        Err(failure)
    }

    /// Renames onto a regular file, a link or nothing.
    ///
    /// The content is written out first, as long as that takes, and only then
    /// is the file given the rights of the one it replaces, right before the
    /// rename: until then it is its owner's alone.
    ///
    /// Where nothing is at the target the name is taken as a free one, so that
    /// `false` means that nothing was replaced. Where the rename finds something
    /// after all, it is looked at again and replaced. The same is done where the
    /// system has no way to take only a free name: there `false` means only that
    /// nothing was there at that look. What changes between the last look and the
    /// replacing rename is replaced too; the answer and the rights are then those
    /// of a moment before. Only a directory is refused by the rename itself as
    /// well; the look before it says so by its name on Windows, which only
    /// answers that it is not allowed.
    fn replace(&mut self) -> Result<bool, Failure> {
        self.replace_with(Beside::rename_to_free_name)
    }

    /// [`replace`](Self::replace) with the step that takes a free name, which a
    /// test gives itself: its file systems all have that rename.
    fn replace_with(
        &mut self,
        rename_to_free_name: impl FnOnce(&mut Beside) -> io::Result<()>,
    ) -> Result<bool, Failure> {
        self.sync()?;
        let mut entry = self.entry()?;
        if entry.is_none() {
            match rename_to_free_name(&mut self.beside) {
                Ok(()) => return Ok(false),
                Err(error)
                    if failure(&error) == Failure::Exists || platform::is_unsupported(&error) =>
                {
                    entry = self.entry()?;
                }
                Err(error) => return Err(failure(&error)),
            }
        }
        match &entry {
            Some(Entry::Directory) => return Err(Failure::IsADirectory),
            Some(Entry::File(rights)) => {
                platform::take_rights(&self.file, rights).map_err(|error| failure(&error))?;
            }
            Some(Entry::Special) => return Err(Failure::NotAFile),
            // `None`: it went again, or only the replacing rename exists here.
            Some(Entry::Link) | None => {}
        }
        self.beside
            .rename_replacing()
            .map_err(|error| failure(&error))?;
        Ok(entry.is_some())
    }

    fn entry(&self) -> Result<Option<Entry>, Failure> {
        self.beside
            .target()
            .entry()
            .map_err(|error| failure(&error))
    }

    /// Waits until what was written is on the disk. [`commit`](Self::commit) does
    /// so too; a caller that wants to give up on a slow disk calls this first,
    /// because a commit that was given up may still give the file its name.
    ///
    /// # Errors
    ///
    /// What the operating system refuses. After an error every further call
    /// fails, and so does [`commit`](Self::commit): a second try may succeed
    /// without the content being on the disk.
    // The content reaches the disk before the name does. Otherwise a crash could
    // leave the name on a file that is not whole, which no test can show. The
    // rights of a replaced file are given after this and are not written out
    // again: a crash can leave the file with its owner's rights only, never
    // open to more.
    pub fn sync(&mut self) -> Result<(), Failure> {
        if let Some(failed) = self.failed {
            return Err(failed);
        }
        let result = self.file.sync_all().map_err(|error| failure(&error));
        self.failed = result.err();
        result
    }

    /// How many bytes were written so far, and their SHA-256.
    pub fn written(&self) -> (u64, [u8; 32]) {
        (self.written, self.hash.clone().finalize().into())
    }
}

/// Why content could not be written into the open file. No name is looked at for
/// it, whatever a system says (when a network drive goes away, for example).
fn write_failure(error: &io::Error) -> Failure {
    match failure(error) {
        reason @ (Failure::Denied | Failure::NoSpace) => reason,
        _ => Failure::Io,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;

    use super::*;

    #[test]
    fn writing_does_not_fail_for_a_name() {
        for (kind, expected) in [
            (ErrorKind::PermissionDenied, Failure::Denied),
            (ErrorKind::StorageFull, Failure::NoSpace),
            (ErrorKind::QuotaExceeded, Failure::NoSpace),
            (ErrorKind::NotFound, Failure::Io),
            (ErrorKind::AlreadyExists, Failure::Io),
            (ErrorKind::IsADirectory, Failure::Io),
            (ErrorKind::TimedOut, Failure::Io),
        ] {
            assert_eq!(write_failure(&kind.into()), expected, "{kind}");
        }
    }

    #[test]
    fn more_than_the_limit_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut incoming = Incoming::create(&dir.path().join("file"), false).unwrap();
        // As if that much had been written, which would take a while.
        incoming.written = MAX_TRANSFER_SIZE - 3;
        incoming.write(b"abc").unwrap();
        assert_eq!(incoming.write(b"d"), Err(Failure::Mismatch));
        assert_eq!(incoming.file.metadata().unwrap().len(), 3);
    }

    #[test]
    fn a_failed_write_cannot_be_made_good() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let mut incoming = Incoming::create(&target, false).unwrap();
        // A file that is open for reading only cannot be written.
        let readable = dir.path().join("readable");
        fs::write(&readable, b"").unwrap();
        let writable = std::mem::replace(&mut incoming.file, File::open(&readable).unwrap());
        let failed = incoming.write(b"abc").unwrap_err();
        incoming.file = writable;
        assert_eq!(incoming.write(b"abc"), Err(failed));
        let (size, sha256) = incoming.written();
        assert_eq!(size, 0);
        assert_eq!(incoming.commit(size, &sha256), Err(failed));
        assert!(!target.exists());
    }

    /// The rights of the file that is replaced are for the file once it is
    /// whole and on the disk. What stands in for the file here cannot be written
    /// out, and can be given rights. Linux only: macOS writes a pipe out.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_rights_of_a_replaced_file_are_not_given_before_the_content_is_on_disk() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        fs::write(&target, b"before").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        let mut incoming = Incoming::create(&target, true).unwrap();
        incoming.write(b"abc").unwrap();
        let (size, sha256) = incoming.written();

        let pipe = dir.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .args(["-m", "600"])
            .arg(&pipe)
            .status();
        assert!(made.unwrap().success());
        let stand_in = File::options().read(true).write(true).open(&pipe).unwrap();
        assert!(stand_in.sync_all().is_err(), "a pipe was written out");
        let whole = std::mem::replace(&mut incoming.file, stand_in);

        incoming.commit(size, &sha256).unwrap_err();
        let mode = fs::metadata(&pipe).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "open to others before it was whole");
        drop(whole);
        assert_eq!(fs::read(&target).unwrap(), b"before");
    }

    #[test]
    fn a_failed_sync_cannot_be_made_good() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let mut incoming = Incoming::create(&target, false).unwrap();
        incoming.write(b"abc").unwrap();
        // What cannot be written out: a device on Unix, and on Windows a file
        // that is open for reading only.
        let other = if cfg!(windows) {
            let readable = dir.path().join("readable");
            fs::write(&readable, b"").unwrap();
            File::open(&readable).unwrap()
        } else {
            File::open("/dev/null").unwrap()
        };
        let whole = std::mem::replace(&mut incoming.file, other);
        let failed = incoming.sync().unwrap_err();
        incoming.file = whole;
        assert_eq!(incoming.sync(), Err(failed));
        assert_eq!(incoming.write(b""), Err(failed));
        let (size, sha256) = incoming.written();
        assert_eq!(incoming.commit(size, &sha256), Err(failed));
        assert!(!target.exists());
    }

    /// A transfer with `force` of `after`, on a file system where the step that
    /// takes a free name ends as `step` does.
    #[cfg(unix)]
    fn replaced_where(
        target: &Path,
        step: impl FnOnce(&mut Beside) -> io::Result<()>,
    ) -> Result<bool, Failure> {
        let mut incoming = Incoming::create(target, true).unwrap();
        incoming.write(b"after").unwrap();
        incoming.replace_with(step)
    }

    #[cfg(unix)]
    fn no_such_rename() -> io::Error {
        platform::unsupported(rustix::io::Errno::NOTSUP)
    }

    #[cfg(unix)]
    #[test]
    fn force_takes_a_free_name_also_where_no_rename_spares_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let ended = replaced_where(&target, |_| Err(no_such_rename()));
        assert_eq!(ended, Ok(false));
        assert_eq!(fs::read(&target).unwrap(), b"after");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// One that is there from the start, and one that appears after the first
    /// look: it is looked at again before the rename, and hands on its rights.
    #[cfg(unix)]
    #[test]
    fn force_replaces_a_file_also_where_no_rename_spares_what_is_there() {
        use std::os::unix::fs::PermissionsExt;

        for appears in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("file");
            let mode = || fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            // What the file then shows: exFAT keeps no bits.
            let shown = std::cell::Cell::new(0);
            let put = || {
                fs::write(&target, b"before").unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
                shown.set(mode());
            };
            if !appears {
                put();
            }
            let ended = replaced_where(&target, |_| {
                put();
                Err(no_such_rename())
            });
            assert_eq!(ended, Ok(true), "appears: {appears}");
            assert_eq!(fs::read(&target).unwrap(), b"after");
            assert_eq!(mode(), shown.get(), "appears: {appears}");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    /// A directory that appears is refused there too.
    #[cfg(unix)]
    #[test]
    fn a_directory_that_appears_is_not_replaced_where_no_rename_spares_it() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        let ended = replaced_where(&target, |_| {
            fs::create_dir(&target).unwrap();
            Err(no_such_rename())
        });
        assert_eq!(ended, Err(Failure::IsADirectory));
        assert!(target.is_dir());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn another_error_of_the_rename_to_a_free_name_fails_and_leaves_nothing() {
        for (kind, expected) in [
            (ErrorKind::PermissionDenied, Failure::Denied),
            (ErrorKind::InvalidInput, Failure::Io),
            (ErrorKind::TimedOut, Failure::Io),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut incoming = Incoming::create(&dir.path().join("file"), true).unwrap();
            incoming.write(b"after").unwrap();
            let ended = incoming.replace_with(|_| Err(kind.into()));
            assert_eq!(ended, Err(expected), "{kind}");
            drop(incoming);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0, "{kind}");
        }
    }
}
