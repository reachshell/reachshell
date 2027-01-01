//! What differs between operating systems: finding a target, creating the file
//! beside it, renaming that, and opening a file to read.
//!
//! Each has the same names: `Target`, the directory above a target and the name
//! in it; `Beside`, the file beside it, removed on drop unless it was renamed;
//! `Rights`, what a replaced file hands on; `take_rights` and `open_regular`; and
//! `is_unsupported`, whether a rename to a free name failed because there is none.
//!
//! [`for_windows`] is another thing: what the two cores share of Windows, which
//! has nothing to do with a transfer and is here because this module may have
//! `unsafe` in it already and both cores depend on the crate.

use std::ffi::OsStr;
use std::path::{Path, is_separator};

use reach_proto::transfer::Failure;

mod label;
pub(crate) use label::labels_in;
#[cfg(unix)]
mod unix;
#[cfg(all(unix, test))]
pub(crate) use unix::unsupported;
#[cfg(unix)]
pub(crate) use unix::{Beside, Rights, Target, is_unsupported, open_regular, take_rights};

#[cfg(any(windows, test))]
mod volume;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{Beside, Rights, Target, open_regular, take_rights};

/// Integrity labels, directories by their handles, and those the system names. Elsewhere than on Windows
/// it has only the data, for the tests of what decides by it.
pub mod for_windows {
    pub use super::label::{Label, NO_READ_UP, NO_WRITE_UP};
    #[cfg(windows)]
    pub use super::windows::{
        Allocated, create_dir_in, create_labelled_dir, hold_dir, keeps_lower_levels_out, label_of,
        labels_of, own_level, profile_directory, program_folders, resolved_path, system_directory,
    };
}

/// Never on Windows: not to replace is what its rename does unless it is told
/// otherwise, so there is no file system that has only the replacing one.
#[cfg(windows)]
pub(crate) fn is_unsupported(_error: &std::io::Error) -> bool {
    false
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_alone_is_in_the_working_directory() {
        let name = Path::new("file");
        assert_eq!(split(name), Ok((Path::new("."), name.as_os_str())));
        let below = Path::new("directory").join(name);
        let above = Path::new("directory");
        assert_eq!(split(&below), Ok((above, name.as_os_str())));
    }
}
