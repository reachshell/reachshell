//! The program that "Set up command line" puts in its place and takes away again, in
//! a directory of the test. What it does to the search path of Windows is tested where
//! that is (`platform/windows.rs`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io;
use std::path::{Path, PathBuf};

use reach_app::Removed;
use reach_gui::testing::{remove_command_line as remove, set_up_command_line as set_up};

const SHIPPED: &str = "the program that came with the app";
const OTHER: &str = "another program of this name";

struct Place {
    /// All that a test may touch.
    all: tempfile::TempDir,
    shipped: PathBuf,
    target: PathBuf,
}

/// Nothing is at the target, nor is there a folder for it.
fn place() -> Place {
    let all = tempfile::tempdir().unwrap();
    let shipped = all.path().join("app").join("reachshell");
    std::fs::create_dir(all.path().join("app")).unwrap();
    std::fs::write(&shipped, SHIPPED).unwrap();
    let target = all.path().join("home").join(".local").join("bin");
    std::fs::create_dir(all.path().join("home")).unwrap();
    Place {
        shipped,
        target: target.join("reachshell"),
        all,
    }
}

/// The same with this file at the target.
fn place_with(content: &str) -> Place {
    let place = place();
    std::fs::create_dir_all(place.target.parent().unwrap()).unwrap();
    std::fs::write(&place.target, content).unwrap();
    place
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Every file and folder below this one, in order.
fn below(folder: &Path) -> Vec<PathBuf> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.symlink_metadata().unwrap().is_dir() {
            all.extend(below(&path));
        }
        all.push(path);
    }
    all.sort();
    all
}

/// Makes a link to a file. Whether this user may: on Windows not everyone can.
fn link(to: &Path, at: &Path) -> bool {
    #[cfg(unix)]
    let made: io::Result<()> = std::os::unix::fs::symlink(to, at);
    #[cfg(windows)]
    let made: io::Result<()> = std::os::windows::fs::symlink_file(to, at);
    if cfg!(unix) {
        made.unwrap();
        return true;
    }
    made.is_ok()
}

#[test]
fn what_was_set_up_is_there_and_is_removed() {
    let Place {
        all: _all,
        shipped,
        target,
    } = place();
    set_up(&shipped, &target).unwrap();
    assert_eq!(read(&target), SHIPPED);
    // Again, as a repair and after an update.
    std::fs::write(&shipped, "a newer one").unwrap();
    set_up(&shipped, &target).unwrap();
    assert_eq!(read(&target), "a newer one");
    assert_eq!(remove(&shipped, &target, false).unwrap(), Removed::Gone);
    assert!(target.symlink_metadata().is_err());
    assert_eq!(read(&shipped), "a newer one");
    // What is not there need not be removed.
    assert_eq!(remove(&shipped, &target, false).unwrap(), Removed::Gone);
}

#[test]
fn a_link_at_the_target_is_replaced_and_not_followed() {
    let place = place_with("");
    std::fs::remove_file(&place.target).unwrap();
    let elsewhere = place.all.path().join("elsewhere");
    std::fs::write(&elsewhere, OTHER).unwrap();
    if !link(&elsewhere, &place.target) {
        return;
    }
    set_up(&place.shipped, &place.target).unwrap();
    assert_eq!(read(&elsewhere), OTHER, "the link was followed");
    let there = place.target.symlink_metadata().unwrap();
    assert!(there.is_file(), "the link is there still");
    assert_eq!(read(&place.target), SHIPPED);
}

/// A folder is there, which no file can replace on any system.
#[test]
fn a_failed_copy_leaves_the_old_file() {
    let place = place_with("");
    std::fs::remove_file(&place.target).unwrap();
    std::fs::create_dir(&place.target).unwrap();
    std::fs::write(place.target.join("inside"), OTHER).unwrap();
    let before = below(place.all.path());
    set_up(&place.shipped, &place.target).unwrap_err();
    assert_eq!(below(place.all.path()), before, "something was left");

    // Nothing to copy: the one that is there stays as it is.
    let place = place_with(OTHER);
    for shipped in [
        place.all.path().join("gone"),
        place.all.path().join("app"),
        place.all.path().join("home"),
    ] {
        let before = below(place.all.path());
        set_up(&shipped, &place.target).unwrap_err();
        assert_eq!(read(&place.target), OTHER);
        assert_eq!(below(place.all.path()), before, "something was left");
    }
}

#[test]
fn remove_leaves_a_file_with_other_content_until_asked_again() {
    // Of the same length too.
    for other in [OTHER, "", &SHIPPED.to_uppercase()] {
        let place = place_with(other);
        let remove = |although_other| remove(&place.shipped, &place.target, although_other);
        assert_eq!(remove(false).unwrap(), Removed::OtherContent);
        assert_eq!(read(&place.target), other);
        assert_eq!(remove(true).unwrap(), Removed::Gone);
        assert!(place.target.symlink_metadata().is_err());
    }
}

/// Somebody else made it, also if it leads to the same content.
#[test]
fn a_link_is_other_content_and_goes_without_what_it_leads_to() {
    let place = place_with("");
    std::fs::remove_file(&place.target).unwrap();
    let elsewhere = place.all.path().join("elsewhere");
    std::fs::write(&elsewhere, SHIPPED).unwrap();
    if !link(&elsewhere, &place.target) {
        return;
    }
    let remove = |although_other| remove(&place.shipped, &place.target, although_other);
    assert_eq!(remove(false).unwrap(), Removed::OtherContent);
    assert_eq!(remove(true).unwrap(), Removed::Gone);
    assert!(place.target.symlink_metadata().is_err());
    assert_eq!(read(&elsewhere), SHIPPED);
}

#[test]
fn a_folder_at_the_target_is_never_removed() {
    let place = place_with("");
    std::fs::remove_file(&place.target).unwrap();
    std::fs::create_dir(&place.target).unwrap();
    let remove = |although_other| remove(&place.shipped, &place.target, although_other);
    assert_eq!(remove(false).unwrap(), Removed::OtherContent);
    remove(true).unwrap_err();
    assert!(place.target.is_dir());
}

/// An archive can have been unpacked into the very folder that is the target.
#[test]
fn the_shipped_program_is_not_removed_as_its_own_copy() {
    let place = place();
    let there = place.shipped.parent().unwrap();
    let same = there.join("..").join("app").join("reachshell");
    // A copy of it, even onto itself, would be a newer file.
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let file = std::fs::File::options().write(true).open(&place.shipped);
    file.unwrap().set_modified(long_ago).unwrap();
    set_up(&place.shipped, &same).unwrap();
    let written = place.shipped.metadata().unwrap().modified().unwrap();
    assert_eq!(written, long_ago, "it was written again");
    for although_other in [false, true] {
        remove(&place.shipped, &same, although_other).unwrap_err();
    }
    assert_eq!(read(&place.shipped), SHIPPED);
}

#[cfg(unix)]
#[test]
fn the_copy_is_0755() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o7777;
    for shipped_as in [0o700, 0o4777] {
        let place = place_with(OTHER);
        for (path, mode) in [(&place.shipped, shipped_as), (&place.target, 0o600)] {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(path, mode).unwrap();
        }
        set_up(&place.shipped, &place.target).unwrap();
        assert_eq!(mode(&place.target), 0o755);
    }
}

#[cfg(unix)]
#[test]
fn on_unix_no_other_file_is_created_or_changed() {
    let place = place();
    let home = place.all.path().join("home");
    let files = [".zprofile", ".profile", ".bashrc", ".zshrc"].map(|name| home.join(name));
    for file in &files {
        std::fs::write(file, "export PATH=/mine\n").unwrap();
    }
    let mut expected = below(&home);
    set_up(&place.shipped, &place.target).unwrap();
    expected.extend([
        home.join(".local"),
        home.join(".local/bin"),
        place.target.clone(),
    ]);
    expected.sort();
    assert_eq!(below(&home), expected);
    for file in &files {
        assert_eq!(read(file), "export PATH=/mine\n");
    }
    assert_eq!(read(&place.shipped), SHIPPED);
}

/// What the system writes at a file that came from the internet is not content, and a
/// new file has none of it.
#[test]
fn the_mark_of_a_download_does_not_go_with_the_copy() {
    let place = place();
    if cfg!(target_os = "macos") {
        let name = "com.apple.quarantine";
        let xattr = |arguments: &[&str], path: &Path| {
            let mut command = std::process::Command::new("/usr/bin/xattr");
            command.args(arguments).arg(path).output().unwrap()
        };
        let mark = ["-w", name, "0081;00000000;Safari;"];
        assert!(xattr(&mark, &place.shipped).status.success());
        set_up(&place.shipped, &place.target).unwrap();
        let marked = |path| String::from_utf8_lossy(&xattr(&[], path).stdout).contains(name);
        assert!(marked(&place.shipped));
        assert!(!marked(&place.target));
    } else if cfg!(windows) {
        let mark = |path: &Path| PathBuf::from(format!("{}:Zone.Identifier", path.display()));
        std::fs::write(mark(&place.shipped), "[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
        set_up(&place.shipped, &place.target).unwrap();
        assert!(std::fs::read(mark(&place.shipped)).is_ok());
        assert!(std::fs::read(mark(&place.target)).is_err());
    }
}
