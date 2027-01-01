//! macOS and Linux.

use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::Path;

use rustix::fs::OFlags;
use rustix::io::Errno;

use crate::Unusable;

/// The user whose files are taken for nobody's in particular: root can do anything
/// with any file.
const ROOT: u32 = 0;

/// What the shells here act on in a quoted text, besides the quotes, the backtick and
/// `$`. An interactive one puts an earlier command in for `!`.
pub(crate) const ALSO_ACTED_ON_BY_A_SHELL: &[char] = &['\\', '!'];

/// A regular file that is open to read, with what was found of it. Not of its path,
/// which can lead to another file by now.
pub(crate) struct Opened {
    pub(crate) file: File,
    found: Metadata,
}

/// Opens a regular file to read, and no link to one. It never waits for the other
/// end of a pipe that has the name.
pub(crate) fn open(path: &Path) -> Result<Opened, Unusable> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(path)
        .map_err(|error| {
            // What the system says of a link that it is not to follow.
            if error.raw_os_error() == Some(Errno::LOOP.raw_os_error()) {
                Unusable::NotAFile
            } else {
                error.into()
            }
        })?;
    let found = file.metadata()?;
    if found.is_file() {
        Ok(Opened { file, found })
    } else {
        Err(Unusable::NotAFile)
    }
}

impl Opened {
    /// Why others than this user can have written or read it, if so. An access list
    /// shows here on Linux, whose mask stands in place of the group's bits; on macOS
    /// it does not.
    pub(crate) fn not_mine_alone(&self) -> Option<Unusable> {
        not_mine_alone(self.found.uid(), self.found.mode(), this_user())
    }

    /// Whether others than this user can read it, and whether they can write it.
    pub(crate) fn open_to_others(&self) -> (bool, bool) {
        open_to_others(self.found.uid(), self.found.mode(), this_user())
    }
}

fn this_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn not_mine_alone(owner: u32, mode: u32, user: u32) -> Option<Unusable> {
    if owner != user {
        Some(Unusable::NotYours)
    } else if mode & 0o077 != 0 {
        Some(Unusable::OpenToOthers)
    } else {
        None
    }
}

fn open_to_others(owner: u32, mode: u32, user: u32) -> (bool, bool) {
    // Its owner can give themselves any right.
    let foreign = owner != user && owner != ROOT;
    (foreign || mode & 0o044 != 0, foreign || mode & 0o022 != 0)
}

/// Creates the directory, and any parent that is missing, for its owner only. One
/// that exists is left as it is.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Removes a file that a write left beside the name it was for, or a link and not
/// what it leads to. The name goes and nothing else: if the file has another one by
/// then, it keeps that.
pub(crate) fn remove_leftover(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

/// The folder in which a person sees the app: that of the program, on macOS that of
/// the bundle it is in.
#[must_use]
pub fn folder_of(program: &Path) -> Option<&Path> {
    let folder = program.parent()?;
    let contents = folder
        .parent()
        .filter(|_| folder.ends_with("Contents/MacOS"));
    let bundle = contents.and_then(Path::parent);
    match bundle.filter(|bundle| bundle.extension().is_some_and(|name| name == "app")) {
        Some(bundle) if cfg!(target_os = "macos") => bundle.parent(),
        _ => Some(folder),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No test can make a file of another user.
    #[test]
    fn a_file_of_another_user_is_not_this_ones_whatever_its_mode() {
        let (anna, ben) = (501, 502);
        assert_eq!(not_mine_alone(anna, 0o100_600, anna), None);
        for other in [ben, ROOT] {
            for mode in [0o100_600, 0o100_644] {
                assert_eq!(not_mine_alone(other, mode, anna), Some(Unusable::NotYours));
            }
        }
        // Whoever owns the one beside the program can write it, but for root, who
        // can write any.
        assert_eq!(open_to_others(ben, 0o100_400, anna), (true, true));
        assert_eq!(open_to_others(ROOT, 0o100_644, anna), (true, false));
        assert_eq!(open_to_others(ROOT, 0o100_600, anna), (false, false));
        assert_eq!(open_to_others(anna, 0o100_600, anna), (false, false));
    }

    /// The same of a file on the disk. Root, whose files these are, gives one away.
    #[test]
    fn the_owner_that_is_judged_is_that_of_the_file() {
        let place = tempfile::NamedTempFile::new().unwrap();
        let mut foreign = Path::new("/etc/hosts");
        if rustix::process::geteuid().is_root() {
            std::os::unix::fs::chown(place.path(), Some(12_345), None).unwrap();
            foreign = place.path();
        }
        let opened = open(foreign).unwrap();
        assert_eq!(opened.not_mine_alone(), Some(Unusable::NotYours));
    }

    #[test]
    fn the_app_is_seen_in_the_folder_of_its_bundle() {
        let folder = |program| folder_of(Path::new(program));
        let inside = "/a/reachshell.app/Contents/MacOS/reachshell-app";
        let seen_in = if cfg!(target_os = "macos") {
            "/a"
        } else {
            "/a/reachshell.app/Contents/MacOS"
        };
        assert_eq!(folder(inside), Some(Path::new(seen_in)));
        assert_eq!(folder("/a/reachshell-app"), Some(Path::new("/a")));
        // Looks alike and is no bundle.
        let other = "/a/b/Contents/MacOS/reachshell-app";
        assert_eq!(folder(other), Path::new(other).parent());
    }
}
