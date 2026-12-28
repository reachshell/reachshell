//! What differs between operating systems: finding a target, creating the file
//! beside it, renaming that, and opening a file to read.
//!
//! Each has the same names: `Target`, the directory above a target and the name
//! in it; `Beside`, the file beside it, removed on drop unless it was renamed;
//! `Rights`, what a replaced file hands on; `take_rights` and `open_regular`.

use std::ffi::OsStr;
use std::path::{Path, is_separator};

use reach_proto::transfer::Failure;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{Beside, Rights, Target, open_regular, take_rights};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Beside, Rights, Target, open_regular, take_rights};

/// What is at a target. A link is not followed.
#[derive(Debug)]
pub(crate) enum Entry {
    /// A regular file, with what a file that replaces it takes over.
    File(Rights),
    /// A directory. On Windows also a link or junction to one.
    Directory,
    /// A link, wherever it leads.
    Link,
    /// Anything else: a device, a pipe or a socket.
    Special,
}

/// How the file beside a target is named. Nobody can know the name before, and
/// it is only ever created, never opened.
fn beside_name() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder
        .prefix(".reachshell-")
        .suffix(".part")
        .rand_bytes(16);
    builder
}

/// The directory above a target and the name in it.
///
/// A path that ends in a separator, `.` or `..` can only name a directory, and
/// is not shortened to the name before that.
fn split(target: &Path) -> Result<(&Path, &OsStr), Failure> {
    let bytes = target.as_os_str().as_encoded_bytes();
    let before_dot = bytes.strip_suffix(b".").unwrap_or(bytes);
    if before_dot
        .last()
        .is_some_and(|last| is_separator(char::from(*last)))
    {
        return Err(Failure::IsADirectory);
    }
    match (target.parent(), target.file_name()) {
        (Some(parent), Some(name)) if parent.as_os_str().is_empty() => Ok((Path::new("."), name)),
        (Some(parent), Some(name)) => Ok((parent, name)),
        _ => Err(Failure::IsADirectory),
    }
}
