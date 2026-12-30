//! The sending side: one regular file, read as large as it was when opened.

use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

use reach_proto::limits::MAX_TRANSFER_SIZE;
use reach_proto::transfer::Failure;
use sha2::{Digest, Sha256};

use crate::{failure, platform};

/// A regular file that is being sent.
#[derive(Debug)]
pub struct Outgoing {
    file: File,
    size: u64,
    read: u64,
    hash: Sha256,
}

impl Outgoing {
    /// Opens a regular file, or a link to one.
    ///
    /// # Errors
    ///
    /// [`Failure::NotAFile`] for anything else, [`Failure::TooLarge`] over
    /// [`MAX_TRANSFER_SIZE`], [`Failure::Mismatch`] for a file that says it is
    /// empty and is not (as those under `/proc` do), and what the operating
    /// system refuses.
    pub fn open(path: &Path) -> Result<Self, Failure> {
        // The open file is asked, never the path: that could name another by now.
        let file = platform::open_regular(path)?;
        let size = file.metadata().map_err(|error| failure(&error))?.len();
        if size > MAX_TRANSFER_SIZE {
            return Err(Failure::TooLarge);
        }
        let mut outgoing = Self {
            file,
            size,
            read: 0,
            hash: Sha256::new(),
        };
        // A sender has nothing to read then, and the read that reaches the size
        // is what notices content after it.
        if size == 0 {
            outgoing.read(&mut [0])?;
        }
        Ok(outgoing)
    }

    /// The size the file had when it was opened, which is what is sent.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Reads the next bytes into `block` and returns how many, which may be fewer
    /// than fit. 0 means that all of [`size`](Self::size) was read.
    ///
    /// # Errors
    ///
    /// [`Failure::Mismatch`] if the file ends before its size, or goes on after
    /// it: the read that reaches the size looks. Otherwise what the operating
    /// system refuses.
    pub fn read(&mut self, block: &mut [u8]) -> Result<usize, Failure> {
        if block.is_empty() {
            return Ok(0);
        }
        let left = self.size.saturating_sub(self.read);
        let most = usize::try_from(left).map_or(block.len(), |left| left.min(block.len()));
        let (block, _) = block.split_at_mut(most);
        let read = read_some(&mut self.file, block)?;
        if read == 0 && left > 0 {
            return Err(Failure::Mismatch);
        }
        let (content, _) = block.split_at(read);
        self.hash.update(content);
        self.read = self.read.saturating_add(read as u64);
        if self.read == self.size && read_some(&mut self.file, &mut [0])? > 0 {
            return Err(Failure::Mismatch);
        }
        Ok(read)
    }

    /// How many bytes were read so far, and their SHA-256.
    pub fn so_far(&self) -> (u64, [u8; 32]) {
        (self.read, self.hash.clone().finalize().into())
    }

    /// The SHA-256 of what was read, which is all of the file once
    /// [`read`](Self::read) has returned [`size`](Self::size) bytes.
    pub fn finish(self) -> [u8; 32] {
        self.hash.finalize().into()
    }
}

/// One read, begun again if a signal cut it short.
fn read_some(from: &mut impl Read, block: &mut [u8]) -> Result<usize, Failure> {
    loop {
        match from.read(block) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result.map_err(|error| read_failure(&error)),
        }
    }
}

/// Why an open file could not be read. The name was found and is not looked at
/// again, and reading takes no room, whatever a system says (one that fetches the
/// content only now, for example).
fn read_failure(error: &io::Error) -> Failure {
    match failure(error) {
        Failure::Denied => Failure::Denied,
        _ => Failure::Io,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_is_not_allowed_or_fails() {
        for (kind, expected) in [
            (ErrorKind::PermissionDenied, Failure::Denied),
            (ErrorKind::StorageFull, Failure::Io),
            (ErrorKind::QuotaExceeded, Failure::Io),
            (ErrorKind::NotFound, Failure::Io),
            (ErrorKind::AlreadyExists, Failure::Io),
            (ErrorKind::IsADirectory, Failure::Io),
            (ErrorKind::TimedOut, Failure::Io),
        ] {
            assert_eq!(read_failure(&kind.into()), expected, "{kind}");
        }
    }

    #[test]
    fn a_read_goes_on_after_a_signal_and_after_nothing_else() {
        /// Fails so once for each kind, and gives a byte after that.
        struct Failing(Vec<ErrorKind>);

        impl Read for Failing {
            fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
                match self.0.pop() {
                    Some(kind) => Err(kind.into()),
                    None => {
                        block[0] = b'x';
                        Ok(1)
                    }
                }
            }
        }

        let mut byte = [0];
        let mut interrupted = Failing(vec![ErrorKind::Interrupted; 2]);
        assert_eq!(read_some(&mut interrupted, &mut byte), Ok(1));
        assert_eq!(byte, *b"x");
        let mut failing = Failing(vec![ErrorKind::PermissionDenied]);
        assert_eq!(read_some(&mut failing, &mut byte), Err(Failure::Denied));
    }
}
