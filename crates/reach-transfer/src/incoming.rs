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
    /// Returns whether something was replaced.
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

    /// Renames onto a regular file, a link or nothing. What appears or changes
    /// between the look and the rename is replaced too; the answer and the rights
    /// are then those of a moment before. Only a directory is refused by the
    /// rename itself as well; the look before it says so by its name on Windows,
    /// which only answers that it is not allowed.
    fn replace(&mut self) -> Result<bool, Failure> {
        let entry = self
            .beside
            .target()
            .entry()
            .map_err(|error| failure(&error))?;
        match &entry {
            Some(Entry::Directory) => return Err(Failure::IsADirectory),
            Some(Entry::File(rights)) => {
                platform::take_rights(&self.file, rights).map_err(|error| failure(&error))?;
            }
            Some(Entry::Special) => return Err(Failure::NotAFile),
            Some(Entry::Link) | None => {}
        }
        self.sync()?;
        self.beside
            .rename_replacing()
            .map_err(|error| failure(&error))?;
        Ok(entry.is_some())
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
    // Content and rights reach the disk before the name does. Otherwise a crash
    // could leave the name on a file that is not whole, which no test can show.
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
}
