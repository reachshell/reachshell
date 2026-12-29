//! The files of a transfer: what is at the target before, during and after, and
//! what is refused.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use reach_proto::limits::MAX_TRANSFER_SIZE;
use reach_proto::transfer::Failure;
use reach_transfer::{Incoming, Outgoing, resolve};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const CONTENT: &[u8] = b"what the sender sent";
const BEFORE: &[u8] = b"what was there before";

fn sha256(content: &[u8]) -> [u8; 32] {
    Sha256::digest(content).into()
}

fn temp() -> TempDir {
    tempfile::tempdir().unwrap()
}

/// The names in a directory, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// A transfer of `CONTENT` to `target` that only has to be committed.
fn arrived(target: &Path, force: bool) -> Incoming {
    let mut incoming = Incoming::create(target, force).unwrap();
    incoming.write(CONTENT).unwrap();
    incoming
}

fn commit(incoming: Incoming) -> Result<bool, Failure> {
    incoming.commit(CONTENT.len() as u64, &sha256(CONTENT))
}

fn refused(target: &Path, force: bool) -> Failure {
    match Incoming::create(target, force) {
        Ok(_) => panic!("{} was accepted", target.display()),
        Err(failure) => failure,
    }
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(to, at).unwrap();
    true
}

/// Windows lets only some accounts make symbolic links. Where this one may not,
/// the test says that it did not run that case.
#[cfg(windows)]
fn link(to: &Path, at: &Path) -> bool {
    let made = if to.is_dir() {
        std::os::windows::fs::symlink_dir(to, at)
    } else {
        std::os::windows::fs::symlink_file(to, at)
    };
    if made.is_err() {
        // Written past the capture of the test runner, so that it shows.
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED in part: this account cannot make a symbolic link to {}",
            to.display()
        );
    }
    made.is_ok()
}

#[cfg(windows)]
type Link = fn(&Path, &Path) -> bool;

/// A junction leads to a directory the same way, and any account may make one.
#[cfg(windows)]
fn junction(to: &Path, at: &Path) -> bool {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([at, to])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    true
}

#[test]
fn a_file_arrives_whole_under_its_name() {
    let dir = temp();
    let target = dir.path().join("a name with spaces and ü.txt");
    let mut incoming = Incoming::create(&target, false).unwrap();
    assert_eq!(incoming.written(), (0, sha256(b"")));
    let (first, second) = CONTENT.split_at(7);
    incoming.write(first).unwrap();
    assert_eq!(incoming.written(), (7, sha256(first)));
    incoming.write(b"").unwrap();
    incoming.write(second).unwrap();
    assert_eq!(commit(incoming), Ok(false));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(names(dir.path()), ["a name with spaces and ü.txt"]);
}

#[test]
fn an_empty_file_arrives() {
    let dir = temp();
    let target = dir.path().join("empty");
    let incoming = Incoming::create(&target, false).unwrap();
    assert_eq!(incoming.commit(0, &sha256(b"")), Ok(false));
    assert_eq!(fs::read(&target).unwrap(), b"");
}

#[test]
fn nothing_is_at_the_target_before_commit() {
    let dir = temp();
    let target = dir.path().join("file");
    let incoming = arrived(&target, false);
    assert!(!target.exists());
    let beside = names(dir.path());
    assert_eq!(beside.len(), 1);
    let random = beside[0]
        .strip_prefix(".reachshell-")
        .and_then(|name| name.strip_suffix(".part"))
        .unwrap();
    assert_eq!(random.len(), 16);
    commit(incoming).unwrap();
    assert!(target.exists());

    // Nor is what was there touched.
    fs::write(&target, BEFORE).unwrap();
    let incoming = arrived(&target, true);
    assert_eq!(fs::read(&target).unwrap(), BEFORE);
    assert_eq!(commit(incoming), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
}

#[test]
fn a_wrong_hash_leaves_no_file_and_no_beside_file() {
    let dir = temp();
    let target = dir.path().join("file");
    let size = CONTENT.len() as u64;
    let result = arrived(&target, false).commit(size, &sha256(b"something else"));
    assert_eq!(result, Err(Failure::Mismatch));
    assert_eq!(names(dir.path()), [""; 0]);

    fs::write(&target, BEFORE).unwrap();
    let result = arrived(&target, true).commit(size, &sha256(b"something else"));
    assert_eq!(result, Err(Failure::Mismatch));
    assert_eq!(names(dir.path()), ["file"]);
    assert_eq!(fs::read(&target).unwrap(), BEFORE);
}

#[test]
fn a_wrong_size_leaves_no_file() {
    let dir = temp();
    let target = dir.path().join("file");
    let size = CONTENT.len() as u64;
    // Short of what was stated, and longer, each with the hash of what came.
    for stated in [size + 1, size - 1] {
        let result = arrived(&target, false).commit(stated, &sha256(CONTENT));
        assert_eq!(result, Err(Failure::Mismatch));
        assert_eq!(names(dir.path()), [""; 0]);
    }
}

#[test]
fn dropping_removes_the_beside_file() {
    let dir = temp();
    let incoming = arrived(&dir.path().join("file"), false);
    assert_eq!(names(dir.path()).len(), 1);
    drop(incoming);
    assert_eq!(names(dir.path()), [""; 0]);
}

#[test]
fn an_existing_target_is_refused_without_force() {
    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, BEFORE).unwrap();
    assert_eq!(refused(&file, false), Failure::Exists);

    let to_file = dir.path().join("link");
    if link(&file, &to_file) {
        assert_eq!(refused(&to_file, false), Failure::Exists);
    }
    let dangling = dir.path().join("dangling");
    if link(&dir.path().join("nothing"), &dangling) {
        assert_eq!(refused(&dangling, false), Failure::Exists);
        assert!(!names(dir.path()).contains(&"nothing".to_owned()));
    }
    assert_eq!(fs::read(&file).unwrap(), BEFORE);
}

#[test]
fn a_target_that_appears_during_the_transfer_is_not_replaced_without_force() {
    let dir = temp();
    let target = dir.path().join("file");
    let incoming = arrived(&target, false);
    fs::write(&target, BEFORE).unwrap();
    assert_eq!(commit(incoming), Err(Failure::Exists));
    assert_eq!(fs::read(&target).unwrap(), BEFORE);
    assert_eq!(names(dir.path()), ["file"]);

    // A link counts as well, also one that leads nowhere.
    let at = dir.path().join("link");
    let incoming = arrived(&at, false);
    if link(&dir.path().join("nothing"), &at) {
        assert_eq!(commit(incoming), Err(Failure::Exists));
        assert!(fs::symlink_metadata(&at).unwrap().is_symlink());
        assert_eq!(names(dir.path()), ["file", "link"]);
    }

    let at = dir.path().join("directory");
    let incoming = arrived(&at, false);
    fs::create_dir(&at).unwrap();
    assert_eq!(commit(incoming), Err(Failure::IsADirectory));
    assert!(at.is_dir());
}

/// Whether the file system of `dir` keeps the permission bits it is given. exFAT
/// has none and shows the same for every file; there the test says that it did
/// not run.
#[cfg(unix)]
fn keeps_permission_bits(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let probe = tempfile::NamedTempFile::new_in(dir).unwrap();
    let keeps = [0o640, 0o604].into_iter().all(|bits| {
        fs::set_permissions(probe.path(), fs::Permissions::from_mode(bits)).is_ok()
            && mode(probe.path()) == bits
    });
    if !keeps {
        // Written past the capture of the test runner, so that it shows.
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: the file system of the temporary directory has no permission bits"
        );
    }
    keeps
}

/// Unix only: Windows has no permission bits.
#[cfg(unix)]
#[test]
fn force_replaces_a_file_and_keeps_its_permission_bits_but_not_setuid() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    if !keeps_permission_bits(dir.path()) {
        return;
    }
    let target = dir.path().join("file");
    fs::write(&target, BEFORE).unwrap();
    // On macOS a file has the group of its directory, and setgid cannot be set
    // for a group this account is not in.
    let group = rustix::process::getegid().as_raw();
    std::os::unix::fs::chown(&target, None, Some(group)).unwrap();
    // Wider than a usual umask leaves, so that the umask is seen not to count.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o6757)).unwrap();
    assert_eq!(mode(&target), 0o6757, "the bits could not be set");
    let incoming = arrived(&target, true);
    let beside = dir.path().join(&names(dir.path())[0]);
    assert_eq!(mode(&beside), 0o600, "open to others before it is whole");
    assert_eq!(commit(incoming), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(mode(&target), 0o757);
}

/// Unix only: Windows has no group of this kind.
#[cfg(unix)]
#[test]
fn force_keeps_the_group_of_the_replaced_file() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};

    let dir = temp();
    if !keeps_permission_bits(dir.path()) {
        return;
    }
    let target = dir.path().join("file");
    fs::write(&target, BEFORE).unwrap();
    let usual = fs::metadata(&target).unwrap().gid();
    // Another group of this account's, which it may give to a file.
    let other = rustix::process::getgroups()
        .unwrap()
        .into_iter()
        .map(|group| group.as_raw())
        .find(|group| *group != usual && chown(&target, None, Some(*group)).is_ok());
    let Some(other) = other else {
        // Written past the capture of the test runner, so that it shows.
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this account has no second group"
        );
        return;
    };
    fs::set_permissions(&target, fs::Permissions::from_mode(0o660)).unwrap();
    assert_eq!(commit(arrived(&target, true)), Ok(true));
    let metadata = fs::metadata(&target).unwrap();
    assert_eq!(metadata.gid(), other);
    assert_eq!(metadata.mode() & 0o7777, 0o660);
}

#[test]
fn force_onto_a_free_name_replaces_nothing_and_onto_a_file_replaces_it() {
    let dir = temp();
    let target = dir.path().join("file");
    assert_eq!(commit(arrived(&target, true)), Ok(false));
    fs::write(&target, "before").unwrap();
    assert_eq!(commit(arrived(&target, true)), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(names(dir.path()), ["file"]);
}

// On macOS only a `TMPDIR` on exFAT brings the test above to the replacing rename
// that stands in where nothing else takes a free name. What leads there is
// tested by itself in `platform/unix.rs` and `incoming.rs`.

/// With `force` and nothing at the target the name is taken as a free one, so
/// that of transfers that arrive together exactly one finds nothing there.
///
/// On Windows a file that has just arrived is still held by the transfer that
/// brought it, so that nobody can move it away under that transfer; one that
/// is to replace it in that moment is refused, and leaves nothing behind.
#[test]
fn of_transfers_that_arrive_together_one_replaces_nothing() {
    use std::sync::{Arc, Barrier};

    const TOGETHER: usize = 8;
    let dir = temp();
    for round in 0..40 {
        let target = dir.path().join(format!("file-{round}"));
        let together = Arc::new(Barrier::new(TOGETHER));
        let threads: Vec<_> = (0..TOGETHER)
            .map(|_| {
                let incoming = arrived(&target, true);
                let together = Arc::clone(&together);
                std::thread::spawn(move || {
                    together.wait();
                    commit(incoming)
                })
            })
            .collect();
        let ended: Vec<Result<bool, Failure>> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        let found_nothing = ended.iter().filter(|ended| **ended == Ok(false)).count();
        assert_eq!(found_nothing, 1, "round {round}: {ended:?}");
        let refused = if cfg!(windows) {
            Err(Failure::Denied)
        } else {
            Ok(true)
        };
        assert!(
            ended.iter().all(|ended| ended.is_ok() || *ended == refused),
            "round {round}: {ended:?}"
        );
        assert_eq!(fs::read(&target).unwrap(), CONTENT);
    }
    // No file beside a target stays, also not of a transfer that was refused.
    assert_eq!(names(dir.path()).len(), 40);
}

/// Linux only: the name of an access list, and of the one that a directory hands
/// down to new files.
#[cfg(target_os = "linux")]
const ACCESS: &str = "system.posix_acl_access";
#[cfg(target_os = "linux")]
const HANDED_DOWN: &str = "system.posix_acl_default";

/// Gives `path` an access list: the rights of its owner, of the named user 65534,
/// of its group, and the mask. Others have none. Without access lists on the
/// file system it says that the test did not run, and returns `false`.
#[cfg(target_os = "linux")]
fn set_list(path: &Path, list: &str, [owner, named, group, mask]: [u16; 4]) -> bool {
    use rustix::fs::{XattrFlags, setxattr};

    // Version 2, then entries of a kind, the rights and an ID, all little-endian.
    let mut value = 2_u32.to_le_bytes().to_vec();
    for (kind, rights, id) in [
        (0x01_u16, owner, u32::MAX),
        (0x02, named, 65534),
        (0x04, group, u32::MAX),
        (0x10, mask, u32::MAX),
        (0x20, 0, u32::MAX),
    ] {
        value.extend(kind.to_le_bytes());
        value.extend(rights.to_le_bytes());
        value.extend(id.to_le_bytes());
    }
    match setxattr(path, list, &value, XattrFlags::empty()) {
        Ok(()) => true,
        Err(rustix::io::Errno::NOTSUP) => {
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED: the file system of the temporary directory has no access lists"
            );
            false
        }
        Err(error) => panic!("{error}"),
    }
}

#[cfg(target_os = "linux")]
fn has_list(path: &Path) -> bool {
    match rustix::fs::getxattr(path, ACCESS, &mut [0_u8; 256]) {
        Ok(_) => true,
        Err(rustix::io::Errno::NODATA) => false,
        Err(error) => panic!("{error}"),
    }
}

/// The lower twelve bits of the mode.
#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Linux only: an access list that the directory hands down to new files. The
/// mode of a file for its owner only masks it; the mode of a replaced file,
/// given to the new one, would open it to whom the list names.
#[cfg(target_os = "linux")]
#[test]
fn a_replaced_files_bits_do_not_open_an_inherited_access_list() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    if !set_list(dir.path(), HANDED_DOWN, [7, 5, 5, 5]) {
        return;
    }
    let target = dir.path().join("file");
    fs::write(&target, BEFORE).unwrap();
    // The file that is replaced has no list: its group may read, nobody else.
    rustix::fs::removexattr(&target, ACCESS).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(!has_list(&target));

    let incoming = arrived(&target, true);
    let beside = dir.path().join(&names(dir.path())[0]);
    assert!(has_list(&beside), "the directory handed nothing down");
    assert_eq!(mode(&beside), 0o600);
    assert_eq!(commit(incoming), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(mode(&target), 0o640);
    assert!(!has_list(&target), "the named user of the list may read it");

    // A new file keeps the list, which its mode masks: it is its owner's only.
    let new = dir.path().join("new");
    assert_eq!(commit(arrived(&new, true)), Ok(false));
    assert_eq!(mode(&new), 0o600);
}

/// Linux only: what a file with an access list shows as the bits of its group is
/// the mask of the list, which can be more than its group ever had.
#[cfg(target_os = "linux")]
#[test]
fn the_mask_of_a_replaced_files_access_list_does_not_become_rights_of_its_group() {
    let dir = temp();
    let target = dir.path().join("file");
    fs::write(&target, BEFORE).unwrap();
    // The group may read; only the named user may write as well.
    if !set_list(&target, ACCESS, [7, 6, 4, 6]) {
        return;
    }
    assert_eq!(mode(&target), 0o760, "the mask is not shown");
    assert_eq!(commit(arrived(&target, true)), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(mode(&target), 0o700);
    assert!(!has_list(&target));

    // One that appears during the transfer counts the same.
    let later = dir.path().join("later");
    let incoming = arrived(&later, true);
    fs::write(&later, BEFORE).unwrap();
    assert!(set_list(&later, ACCESS, [6, 6, 4, 6]));
    assert_eq!(commit(incoming), Ok(true));
    assert_eq!(mode(&later), 0o600);
}

/// Unix only: a directory in which files can be made and that cannot be listed.
/// Nothing lists it, so it takes a file where the system can hold such a one
/// open (Linux); elsewhere it is refused.
#[cfg(unix)]
#[test]
fn a_directory_that_can_only_be_written_takes_a_file_where_the_system_allows_it() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    let closed = dir.path().join("closed");
    fs::create_dir(&closed).unwrap();
    let set = |mode| fs::set_permissions(&closed, fs::Permissions::from_mode(mode)).unwrap();
    set(0o300);
    if fs::read_dir(&closed).is_ok() {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this account lists a directory that it may only write in"
        );
        return;
    }
    let target = closed.join("file");
    let ended: Vec<_> = [false, true]
        .into_iter()
        .map(|force| {
            let mut incoming = Incoming::create(&target, force)?;
            incoming.write(CONTENT)?;
            commit(incoming)
        })
        .collect();
    // Dropped before its end: the file beside the target goes there too.
    drop(Incoming::create(&closed.join("dropped"), false));
    set(0o700);
    if cfg!(target_os = "linux") {
        assert_eq!(ended, [Ok(false), Ok(true)]);
        assert_eq!(names(&closed), ["file"]);
        assert_eq!(fs::read(&target).unwrap(), CONTENT);
    } else {
        assert_eq!(ended, [Err(Failure::Denied), Err(Failure::Denied)]);
        assert_eq!(names(&closed), [""; 0]);
    }
}

#[test]
fn force_replaces_a_link_and_leaves_what_it_pointed_to() {
    let dir = temp();
    let pointee = dir.path().join("pointee");
    fs::write(&pointee, BEFORE).unwrap();
    let target = dir.path().join("target");
    if !link(&pointee, &target) {
        return;
    }
    assert_eq!(commit(arrived(&target, true)), Ok(true));
    assert!(fs::symlink_metadata(&target).unwrap().is_file());
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(fs::read(&pointee).unwrap(), BEFORE);
}

/// Unix only: the bits a link leads to are not those of the replaced entry.
#[cfg(unix)]
#[test]
fn the_permission_bits_behind_a_link_are_not_taken() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    let pointee = dir.path().join("pointee");
    fs::write(&pointee, BEFORE).unwrap();
    fs::set_permissions(&pointee, fs::Permissions::from_mode(0o644)).unwrap();
    let target = dir.path().join("target");
    link(&pointee, &target);
    commit(arrived(&target, true)).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
}

/// Unix only: on Windows a link to a directory is refused like the directory.
#[cfg(unix)]
#[test]
fn force_replaces_a_link_to_a_directory_and_not_the_directory() {
    let dir = temp();
    let pointee = dir.path().join("pointee");
    fs::create_dir(&pointee).unwrap();
    let target = dir.path().join("target");
    link(&pointee, &target);
    assert_eq!(commit(arrived(&target, true)), Ok(true));
    assert_eq!(fs::read(&target).unwrap(), CONTENT);
    assert_eq!(names(&pointee), [""; 0]);
}

/// Makes a special file. The first value has to live as long as the file is used.
#[cfg(unix)]
type Special = fn(&Path) -> Option<std::os::unix::net::UnixListener>;

#[cfg(unix)]
const SPECIAL: [Special; 2] = [
    |at| {
        let made = std::process::Command::new("mkfifo").arg(at).status();
        assert!(made.unwrap().success());
        None
    },
    |at| Some(std::os::unix::net::UnixListener::bind(at).unwrap()),
];

/// Unix only: on Windows a pipe has no entry in a directory, and a socket file
/// cannot be told from a regular one, so it is replaced.
#[cfg(unix)]
#[test]
fn a_pipe_or_socket_is_never_replaced() {
    use std::os::unix::fs::FileTypeExt;

    for make in SPECIAL {
        let is_there = |path: &Path| {
            let kind = fs::symlink_metadata(path).unwrap().file_type();
            assert!(kind.is_fifo() || kind.is_socket(), "it was replaced");
        };
        let dir = temp();
        let target = dir.path().join("before");
        let _listener = make(&target);
        assert_eq!(refused(&target, true), Failure::NotAFile);
        assert_eq!(refused(&target, false), Failure::Exists);
        is_there(&target);

        let target = dir.path().join("during");
        let incoming = arrived(&target, true);
        let _listener = make(&target);
        assert_eq!(commit(incoming), Err(Failure::NotAFile));
        is_there(&target);
        assert_eq!(names(dir.path()), ["before", "during"]);
    }
}

/// Unix only, as above. The null device is there on every system, and nobody but
/// root could replace it if this failed.
#[cfg(unix)]
#[test]
fn a_device_is_never_replaced() {
    assert_eq!(refused(Path::new("/dev/null"), true), Failure::NotAFile);
}

#[test]
fn a_directory_is_never_replaced() {
    let dir = temp();
    let target = dir.path().join("directory");
    fs::create_dir(&target).unwrap();
    for force in [false, true] {
        assert_eq!(refused(&target, force), Failure::IsADirectory);
    }

    // One that appears during the transfer.
    let target = dir.path().join("later");
    let incoming = arrived(&target, true);
    fs::create_dir(&target).unwrap();
    assert_eq!(commit(incoming), Err(Failure::IsADirectory));
    assert!(target.is_dir());
    assert_eq!(names(dir.path()), ["directory", "later"]);
}

/// Windows only: there a link to a directory is a directory itself.
#[cfg(windows)]
#[test]
fn a_link_or_junction_to_a_directory_is_never_replaced() {
    for link in [link as Link, junction as Link] {
        let dir = temp();
        let pointee = dir.path().join("pointee");
        fs::create_dir(&pointee).unwrap();
        let target = dir.path().join("target");
        if !link(&pointee, &target) {
            continue;
        }
        for force in [false, true] {
            assert_eq!(refused(&target, force), Failure::IsADirectory);
        }
        let target = dir.path().join("later");
        let incoming = arrived(&target, true);
        link(&pointee, &target);
        assert_eq!(commit(incoming), Err(Failure::IsADirectory));
        assert_eq!(names(&pointee), [""; 0]);
        assert_eq!(names(dir.path()), ["later", "pointee", "target"]);
    }
}

/// Windows only: a name with a colon is a stream of another file there.
#[cfg(windows)]
#[test]
fn a_stream_of_a_file_is_not_written() {
    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, BEFORE).unwrap();
    for name in ["file:stream", "file::$DATA"] {
        for force in [false, true] {
            let result =
                Incoming::create(&dir.path().join(name), force).and_then(|mut incoming| {
                    incoming.write(CONTENT)?;
                    commit(incoming)
                });
            assert!(result.is_err(), "{name} was written");
            assert_eq!(fs::read(&file).unwrap(), BEFORE);
            assert_eq!(names(dir.path()), ["file"]);
        }
    }
    assert!(File::open(dir.path().join("file:stream")).is_err());
}

/// Windows only: it leaves out a dot or space at the end of a name.
#[cfg(windows)]
#[test]
fn a_name_that_ends_in_a_dot_is_the_one_windows_makes_of_it() {
    let dir = temp();
    fs::write(dir.path().join("file"), BEFORE).unwrap();
    for name in ["file.", "file "] {
        assert_eq!(refused(&dir.path().join(name), false), Failure::Exists);
    }
    assert_eq!(commit(arrived(&dir.path().join("file."), true)), Ok(true));
    assert_eq!(names(dir.path()), ["file"]);
}

#[test]
fn a_path_that_can_only_be_a_directory_is_not_shortened_to_a_file() {
    let dir = temp();
    let mut only_directories = vec!["new/", "new/.", "new/..", ".", ".."];
    if cfg!(windows) {
        // Windows leaves out dots and spaces at the end of a path, and with them
        // the word that this is no file.
        only_directories.extend(["new\\. ", "new/ ", "new\\...", "new\\. .", "new/.  "]);
    }
    for name in only_directories {
        // `join` keeps these as they are written.
        let target = dir.path().join(name);
        for force in [false, true] {
            assert_eq!(
                refused(&target, force),
                Failure::IsADirectory,
                "{name:?} {force}"
            );
        }
    }
    assert_eq!(names(dir.path()), [""; 0]);
}

/// Unix only: there a dot and a space are a name like any other.
#[cfg(unix)]
#[test]
fn a_name_of_dots_and_spaces_is_a_name() {
    let dir = temp();
    for name in [". ", " ", "..."] {
        assert_eq!(commit(arrived(&dir.path().join(name), false)), Ok(false));
    }
    assert_eq!(names(dir.path()), [" ", ". ", "..."]);
}

#[test]
fn a_missing_parent_is_said() {
    let dir = temp();
    let target = dir.path().join("missing").join("file");
    assert_eq!(refused(&target, false), Failure::NoParent);
    assert_eq!(names(dir.path()), [""; 0]);

    fs::write(dir.path().join("a file"), BEFORE).unwrap();
    let target = dir.path().join("a file").join("file");
    assert_eq!(refused(&target, true), Failure::NoParent);
}

/// Unix only: Windows refuses to rename the parent, see
/// `the_parent_cannot_be_renamed_during_a_transfer`.
#[cfg(unix)]
#[test]
fn the_parent_swapped_for_a_link_does_not_redirect_the_file() {
    for force in [false, true] {
        let dir = temp();
        let parent = dir.path().join("parent");
        let away = dir.path().join("away");
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        let incoming = arrived(&parent.join("file"), force);
        fs::rename(&parent, &away).unwrap();
        link(&elsewhere, &parent);
        assert_eq!(commit(incoming), Ok(false));
        assert_eq!(names(&elsewhere), [""; 0]);
        assert_eq!(names(&away), ["file"]);
        assert_eq!(fs::read(away.join("file")).unwrap(), CONTENT);
    }
}

/// Unix only, because Windows refuses to rename the parent.
#[cfg(unix)]
#[test]
fn the_beside_file_is_removed_also_from_a_parent_that_was_renamed() {
    let dir = temp();
    let parent = dir.path().join("parent");
    let away = dir.path().join("away");
    fs::create_dir(&parent).unwrap();
    let incoming = arrived(&parent.join("file"), false);
    fs::rename(&parent, &away).unwrap();
    drop(incoming);
    assert_eq!(names(&away), [""; 0]);
}

/// Windows only: the counterpart of the swapped parent. There the directory
/// cannot be renamed away while the transfer holds it.
#[cfg(windows)]
#[test]
fn the_parent_cannot_be_renamed_during_a_transfer() {
    let dir = temp();
    let above = dir.path().join("above");
    let parent = above.join("parent");
    fs::create_dir_all(&parent).unwrap();
    let incoming = arrived(&parent.join("file"), false);
    fs::rename(&parent, above.join("away")).unwrap_err();
    fs::rename(&above, dir.path().join("away")).unwrap_err();
    commit(incoming).unwrap();
    assert_eq!(fs::read(parent.join("file")).unwrap(), CONTENT);
    // Not for longer than the transfer.
    fs::rename(&parent, above.join("away")).unwrap();
}

/// Windows only: a junction on the way to the parent can be pointed elsewhere,
/// because nothing holds the junction itself.
#[cfg(windows)]
#[test]
fn a_junction_changed_during_a_transfer_does_not_redirect_the_file() {
    let dir = temp();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    let parent = dir.path().join("parent");
    junction(&first, &parent);
    let incoming = arrived(&parent.join("file"), false);
    fs::remove_dir(&parent).unwrap();
    junction(&second, &parent);
    commit(incoming).unwrap();
    assert_eq!(names(&first), ["file"]);
    assert_eq!(names(&second), [""; 0]);
}

/// Unix only: on Windows a file gets the rights its directory hands down.
#[cfg(unix)]
#[test]
fn a_new_file_is_for_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp();
    let target = dir.path().join("file");
    // The umask must not be what keeps others out. It counts for the whole
    // process; no other test here depends on it.
    rustix::process::umask(rustix::fs::Mode::empty());
    commit(arrived(&target, false)).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o600);
}

fn not_opened(path: &Path) -> Failure {
    match Outgoing::open(path) {
        Ok(_) => panic!("{} was opened", path.display()),
        Err(failure) => failure,
    }
}

/// Reads to the end in pieces of an odd size.
fn read_all(outgoing: &mut Outgoing) -> Result<Vec<u8>, Failure> {
    let mut content = Vec::new();
    let mut block = [0; 1000];
    loop {
        let read = outgoing.read(&mut block)?;
        if read == 0 {
            return Ok(content);
        }
        content.extend_from_slice(&block[..read]);
    }
}

#[test]
fn what_was_read_so_far_can_be_told() {
    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, CONTENT).unwrap();
    let mut outgoing = Outgoing::open(&file).unwrap();
    assert_eq!(outgoing.so_far(), (0, sha256(b"")));
    let read = outgoing.read(&mut [0; 5]).unwrap();
    assert_eq!(outgoing.so_far(), (read as u64, sha256(&CONTENT[..read])));
}

#[test]
fn a_file_is_read_whole_also_through_a_link() {
    let dir = temp();
    let content = CONTENT.repeat(5000);
    let file = dir.path().join("file");
    fs::write(&file, &content).unwrap();
    let mut paths = vec![file.clone()];
    let to_file = dir.path().join("link");
    if link(&file, &to_file) {
        paths.push(to_file);
    }
    for path in paths {
        let mut outgoing = Outgoing::open(&path).unwrap();
        assert_eq!(outgoing.size(), content.len() as u64);
        assert_eq!(outgoing.read(&mut []), Ok(0));
        assert!(read_all(&mut outgoing).unwrap() == content);
        assert_eq!(outgoing.finish(), sha256(&content));
    }
}

#[test]
fn only_a_regular_file_is_sent() {
    let dir = temp();
    assert_eq!(not_opened(dir.path()), Failure::NotAFile);
    assert_eq!(not_opened(&dir.path().join("missing")), Failure::NotFound);
    // Under something that is no directory there is nothing.
    let file = dir.path().join("file");
    fs::write(&file, CONTENT).unwrap();
    assert_eq!(not_opened(&file.join("x")), Failure::NotFound);
    special_files_are_not_sent(dir.path());
}

/// A pipe without a writer must not be waited for either.
#[cfg(unix)]
fn special_files_are_not_sent(dir: &Path) {
    let fifo = dir.join("fifo");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());
    let socket = dir.join("socket");
    let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    for path in [&fifo, &socket, Path::new("/dev/null")] {
        assert_eq!(not_opened(path), Failure::NotAFile, "{}", path.display());
    }
}

/// The null device: to the standard library it is a file, of size 0.
#[cfg(windows)]
fn special_files_are_not_sent(_dir: &Path) {
    assert_eq!(not_opened(Path::new(r"\\.\NUL")), Failure::NotAFile);
}

#[test]
fn a_file_over_the_limit_is_not_opened() {
    let dir = temp();
    let path = dir.path().join("file");
    let file = File::create(&path).unwrap();
    // Takes no time and hardly any space: nothing is written.
    file.set_len(MAX_TRANSFER_SIZE + 1).unwrap();
    assert_eq!(not_opened(&path), Failure::TooLarge);
    file.set_len(MAX_TRANSFER_SIZE).unwrap();
    assert_eq!(Outgoing::open(&path).unwrap().size(), MAX_TRANSFER_SIZE);
}

#[test]
fn a_file_that_shrinks_while_read_is_a_mismatch() {
    let dir = temp();
    let path = dir.path().join("file");
    fs::write(&path, [7; 5000]).unwrap();
    let mut outgoing = Outgoing::open(&path).unwrap();
    assert_eq!(outgoing.read(&mut [0; 1000]), Ok(1000));
    let file = File::options().write(true).open(&path).unwrap();
    file.set_len(3000).unwrap();
    assert_eq!(read_all(&mut outgoing), Err(Failure::Mismatch));
}

/// Such a file says that it is empty. To send it so would be a wrong success.
#[cfg(target_os = "linux")]
#[test]
fn a_file_without_a_true_size_is_not_opened() {
    assert_eq!(not_opened(Path::new("/proc/version")), Failure::Mismatch);
}

#[test]
fn a_file_that_grows_while_read_is_a_mismatch() {
    let dir = temp();
    let path = dir.path().join("file");
    // Also one that was empty.
    for size in [5000, 0] {
        fs::write(&path, vec![7; size]).unwrap();
        let mut outgoing = Outgoing::open(&path).unwrap();
        let mut file = File::options().append(true).open(&path).unwrap();
        file.write_all(b"more").unwrap();
        // The read that reaches the size says it: a sender stops there.
        let mut block = vec![0; size + 100];
        assert_eq!(outgoing.read(&mut block), Err(Failure::Mismatch));
    }
}

#[test]
fn a_relative_name_is_under_the_base_and_nothing_is_expanded() {
    let base = std::env::temp_dir();
    for named in [
        "file",
        "~",
        "~/file",
        "$HOME/file",
        "%TEMP%",
        "../file",
        "a/../b",
        "*",
    ] {
        let mut expected = base.clone();
        expected.push(named);
        let resolved = resolve(&base, named);
        assert_eq!(resolved, expected);
        assert!(resolved.starts_with(&base));
        assert!(resolved.to_str().unwrap().ends_with(named), "{named}");
    }
    let absolute: PathBuf = std::env::current_dir().unwrap().join("file");
    assert_eq!(resolve(&base, absolute.to_str().unwrap()), absolute);
}

/// The drive of a path, such as `C:`.
#[cfg(windows)]
fn drive(path: &Path) -> &str {
    let std::path::Component::Prefix(prefix) = path.components().next().unwrap() else {
        panic!("{} has no drive", path.display());
    };
    prefix.as_os_str().to_str().unwrap()
}

/// Windows only: `C:file` is a file in whatever directory this process is in on
/// that drive, which nobody named.
#[cfg(windows)]
#[test]
fn a_name_with_a_drive_and_no_root_is_refused() {
    let base = temp();
    // It exists, so that it is the form of the name that is refused.
    let here = std::env::current_dir().unwrap();
    let file = tempfile::NamedTempFile::new_in(&here).unwrap();
    let name = file.path().file_name().unwrap().to_str().unwrap();
    let named = format!("{}{name}", drive(&here));
    assert_eq!(not_opened(&resolve(base.path(), &named)), Failure::NotFound);
    for named in [named, format!("{}reachshell-new", drive(&here))] {
        for force in [false, true] {
            let target = resolve(base.path(), &named);
            assert_eq!(refused(&target, force), Failure::NotFound, "{named}");
        }
    }
    assert_eq!(names(base.path()), [""; 0]);
}

/// Windows only: `\file` is at the root of the drive the base is on.
#[cfg(windows)]
#[test]
fn a_name_with_a_root_and_no_drive_is_on_the_drive_of_the_base() {
    let base = temp();
    let dir = temp();
    let target = dir.path().join("file");
    let named = target
        .to_str()
        .unwrap()
        .strip_prefix(drive(base.path()))
        .unwrap();
    assert!(named.starts_with('\\'), "{named}");
    let resolved = resolve(base.path(), named);
    assert_eq!(resolved, target);
    commit(arrived(&resolved, false)).unwrap();
    assert_eq!(names(dir.path()), ["file"]);
    let mut outgoing = Outgoing::open(&resolved).unwrap();
    assert_eq!(read_all(&mut outgoing).unwrap(), CONTENT);
    assert_eq!(names(base.path()), [""; 0]);
}

/// A path of `name` in `parent` as it is written, which `join` would not make of
/// a name that has a drive in it.
#[cfg(windows)]
fn written(parent: &Path, name: &str) -> PathBuf {
    format!("{}\\{name}", parent.display()).into()
}

/// A file arriving at `target` and committed, or the first refusal.
#[cfg(windows)]
fn pushed(target: &Path, force: bool) -> Result<bool, Failure> {
    let mut incoming = Incoming::create(target, force)?;
    incoming.write(CONTENT)?;
    commit(incoming)
}

/// Windows only: a last name such as `C:other` is a path of its own to the
/// system, in whatever directory this process is in on that drive.
#[cfg(windows)]
#[test]
fn a_last_name_with_a_drive_in_it_is_not_taken_for_a_path() {
    let here = std::env::current_dir().unwrap();
    let dir = temp();
    // `\\?\C:\…`, in which only `\` separates and nothing is made of a name.
    let verbatim = fs::canonicalize(dir.path()).unwrap();
    assert!(verbatim.to_str().unwrap().starts_with(r"\\?\"));
    let elsewhere = format!("reachshell-test-{}", std::process::id());
    for name in [
        format!("{}{elsewhere}", drive(&here)),
        format!("{}{elsewhere}", drive(&here).to_lowercase()),
        format!("file:{elsewhere}"),
    ] {
        for parent in [dir.path(), verbatim.as_path()] {
            for force in [false, true] {
                let target = written(parent, &name);
                let result = pushed(&target, force);
                let outside = here.join(&elsewhere);
                let escaped = outside.exists();
                let _ = fs::remove_file(&outside);
                assert!(!escaped, "{} was written elsewhere", target.display());
                assert_eq!(result, Err(Failure::NotAFile), "{}", target.display());
                assert_eq!(names(dir.path()), [""; 0], "{}", target.display());
            }
        }
    }
}

/// Windows only: names that mean a device wherever they are, with whatever is
/// behind a dot.
#[cfg(windows)]
#[test]
fn a_device_name_is_refused_before_anything_is_created() {
    let dir = temp();
    let verbatim = fs::canonicalize(dir.path()).unwrap();
    for name in [
        "CON",
        "con",
        "PRN",
        "AUX",
        "aux",
        "NUL",
        "nul",
        "COM1",
        "com9",
        "COM0",
        "LPT1",
        "lpt9",
        "COM\u{b9}",
        "LPT\u{b3}",
        "CONIN$",
        "conout$",
        "con.txt",
        "NUL.tar.gz",
        "aux.",
        "aux ",
        "COM1 .txt",
        "nul:",
    ] {
        for parent in [dir.path(), verbatim.as_path()] {
            let path = written(parent, name);
            for force in [false, true] {
                assert_eq!(pushed(&path, force), Err(Failure::NotAFile), "{name}");
            }
            assert_eq!(not_opened(&path), Failure::NotAFile, "{name}");
            assert_eq!(names(dir.path()), [""; 0], "{name}");
        }
    }
    for path in [
        r"\\.\NUL",
        r"\\.\COM1",
        r"\\.\CON",
        r"\\.\pipe\reachshell-none",
        // Verbatim, and what the system makes that of.
        r"\\?\NUL",
        r"\\?\COM1",
        r"\\?\pipe\reachshell-none",
        r"\\?\C:",
        r"\\?\C:name",
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}",
        r"\\?\GLOBALROOT\Device\Null",
        r"\\?\GLOBALROOT\Device\NamedPipe\reachshell-none",
        "//?/NUL",
        "//?/COM1",
        "//?/pipe/reachshell-none",
        r"\\?/NUL",
        "//./NUL",
        // A pipe by way of the network, also of this computer.
        r"\\localhost\pipe\reachshell-none",
        r"\\localhost\PIPE\reachshell-none",
        r"\\?\UNC\localhost\pipe\reachshell-none",
        "//localhost/mailslot/reachshell-none",
        // The share that leads to the pipes.
        r"\\localhost\ipc$\reachshell-none",
        r"\\?\UNC\localhost\IPC$\reachshell-none",
    ] {
        for force in [false, true] {
            assert_eq!(
                pushed(Path::new(path), force),
                Err(Failure::NotAFile),
                "{path}"
            );
        }
        assert_eq!(not_opened(Path::new(path)), Failure::NotAFile, "{path}");
    }
    // Ordinary names that only begin or end like one.
    for name in [
        "console",
        "com10",
        "nul2",
        "a.con",
        "lpt",
        "COM",
        "con-1.txt",
    ] {
        let path = dir.path().join(name);
        assert_eq!(pushed(&path, false), Ok(false), "{name}");
        assert_eq!(pushed(&path, true), Ok(true), "{name}");
        let mut outgoing = Outgoing::open(&path).unwrap();
        assert_eq!(read_all(&mut outgoing).unwrap(), CONTENT, "{name}");
    }
}

/// Windows only: a verbatim path of a pipe. Refused by the path alone, so whoever
/// serves the pipe sees nobody come.
#[cfg(windows)]
#[test]
fn a_pipe_named_by_a_verbatim_path_is_not_even_opened() {
    let name = format!("reachshell-test-{}", std::process::id());
    // Says "ready" once the pipe is there, and then who came within two seconds.
    let script = format!(
        "$p = New-Object System.IO.Pipes.NamedPipeServerStream('{name}', 'InOut', 1, 'Byte', \
         'Asynchronous'); $w = $p.WaitForConnectionAsync(); Write-Output ready; \
         if ($w.Wait(2000)) {{ Write-Output opened }} else {{ Write-Output nobody }}"
    );
    for form in [r"\\?\pipe\", "//?/pipe/", r"\\localhost\pipe\"] {
        let mut server = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said =
            std::io::BufRead::lines(std::io::BufReader::new(server.stdout.take().unwrap()));
        assert_eq!(said.next().unwrap().unwrap(), "ready");
        let path = format!("{form}{name}");
        let ended = [
            Outgoing::open(Path::new(&path)).err(),
            pushed(Path::new(&path), true).err(),
        ];
        assert_eq!(said.next().unwrap().unwrap(), "nobody", "{path}");
        assert_eq!(ended, [Some(Failure::NotAFile); 2], "{path}");
        server.wait().unwrap();
    }
}

/// Windows only: verbatim paths of files go on working.
#[cfg(windows)]
#[test]
fn a_file_named_by_a_verbatim_path_is_written_and_read() {
    let dir = temp();
    let verbatim = fs::canonicalize(dir.path()).unwrap();
    // The volume by its name instead of its drive.
    let drive = format!("{}\\", drive(dir.path()));
    let output = std::process::Command::new("mountvol")
        .args([&drive, "/L"])
        .output()
        .unwrap();
    let volume = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    assert!(volume.starts_with(r"\\?\Volume{"), "{volume}");
    let on_volume = volume + dir.path().to_str().unwrap().strip_prefix(&drive).unwrap();
    let slashes = format!("//?/{}", dir.path().display()).replace('\\', "/");
    for (name, parent) in [
        ("one", verbatim.to_str().unwrap()),
        ("two", on_volume.as_str()),
        ("three", slashes.as_str()),
    ] {
        let separator = if name == "three" { '/' } else { '\\' };
        let path = PathBuf::from(format!("{parent}{separator}{name}"));
        assert_eq!(pushed(&path, false), Ok(false), "{}", path.display());
        let mut outgoing = Outgoing::open(&path).unwrap();
        assert_eq!(read_all(&mut outgoing).unwrap(), CONTENT);
    }
    assert_eq!(names(dir.path()), ["one", "three", "two"]);
}

/// Runs `icacls` on `path`, which sets who may do what with it.
#[cfg(windows)]
fn icacls(path: &Path, args: &[&str]) {
    let output = std::process::Command::new("icacls")
        .arg(path)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// The account the tests run as, as `icacls` takes it.
#[cfg(windows)]
fn account() -> String {
    let output = std::process::Command::new("whoami").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Windows only: an account that may back up files can open any file for that,
/// whatever its access list says. A transfer is no backup.
#[cfg(windows)]
#[test]
fn a_file_the_account_may_not_read_is_not_sent() {
    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, CONTENT).unwrap();
    // Nobody but the system: the owner may still change the list, not read.
    icacls(&file, &["/inheritance:r", "/grant:r", "*S-1-5-18:(F)"]);
    if File::open(&file).is_ok() {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this account reads a file whose access list names only the system"
        );
        return;
    }
    assert_eq!(not_opened(&file), Failure::Denied);
}

/// Windows only: what another program opened for itself alone is not read past
/// it, half written as it may be.
#[cfg(windows)]
#[test]
fn a_file_that_another_holds_for_itself_is_not_sent() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, CONTENT).unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert_eq!(not_opened(&file), Failure::Io);
    drop(held);
    let mut outgoing = Outgoing::open(&file).unwrap();
    assert_eq!(read_all(&mut outgoing).unwrap(), CONTENT);
}

/// Windows only: the counterpart for an account that may restore files.
#[cfg(windows)]
#[test]
fn a_directory_the_account_may_not_write_in_takes_no_file() {
    let dir = temp();
    let closed = dir.path().join("closed");
    fs::create_dir(&closed).unwrap();
    let may_read = format!("{}:(OI)(CI)(RX)", account());
    icacls(
        &closed,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)(F)",
            "/grant:r",
            &may_read,
        ],
    );
    if File::create(closed.join("probe")).is_ok() {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this account writes in a directory that lets it only read"
        );
        return;
    }
    for force in [false, true] {
        assert_eq!(pushed(&closed.join("file"), force), Err(Failure::Denied));
    }
    assert_eq!(names(&closed), [""; 0]);
}

/// Windows only: replacing removes a file, which the account has to be allowed.
#[cfg(windows)]
#[test]
fn a_file_the_account_may_not_remove_is_not_replaced() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = temp();
    let kept = dir.path().join("kept");
    fs::create_dir(&kept).unwrap();
    let file = kept.join("file");
    fs::write(&file, BEFORE).unwrap();
    // New files may be made in the directory, nothing in it removed; the file
    // itself may only be read.
    let may_add = format!("{}:(RX,WD,AD)", account());
    icacls(
        &kept,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)(F)",
            "/grant:r",
            &may_add,
        ],
    );
    let may_read = format!("{}:(RX)", account());
    icacls(
        &file,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(F)",
            "/grant:r",
            &may_read,
        ],
    );
    // Asked without the flag for a backup, as a rename asks.
    let may_remove = fs::OpenOptions::new().access_mode(0x0001_0000).open(&file);
    if may_remove.is_ok() {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this account removes a file that it is only let read"
        );
        return;
    }
    assert_eq!(pushed(&file, true), Err(Failure::Denied));
    assert_eq!(fs::read(&file).unwrap(), BEFORE);
    assert_eq!(names(&kept), ["file"]);
    // So that the directory of the test can go.
    icacls(&kept, &["/reset", "/T"]);
}

/// Windows only: the system refuses to replace a file that a program holds open
/// without letting it be removed, and one that is marked read-only.
#[cfg(windows)]
#[test]
fn a_target_that_is_held_or_read_only_is_not_replaced() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = temp();
    let file = dir.path().join("file");
    fs::write(&file, BEFORE).unwrap();
    // Shared for reading and writing, not for removing.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&file)
        .unwrap();
    assert_eq!(pushed(&file, true), Err(Failure::Denied));
    drop(held);
    assert_eq!(fs::read(&file).unwrap(), BEFORE);
    assert_eq!(names(dir.path()), ["file"]);

    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions.clone()).unwrap();
    assert_eq!(pushed(&file, true), Err(Failure::Denied));
    assert_eq!(fs::read(&file).unwrap(), BEFORE);
    assert_eq!(names(dir.path()), ["file"]);
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&file, permissions).unwrap();
    assert_eq!(pushed(&file, true), Ok(true));
    assert_eq!(fs::read(&file).unwrap(), CONTENT);
}

/// Windows only: while a file arrives, the file beside the target can be neither
/// moved away nor removed, so the directory is never empty and stays one.
#[cfg(windows)]
#[test]
fn the_beside_file_cannot_be_moved_or_removed_during_a_transfer() {
    let dir = temp();
    let parent = dir.path().join("parent");
    fs::create_dir(&parent).unwrap();
    let incoming = arrived(&parent.join("file"), false);
    let [beside] = names(&parent).try_into().unwrap();
    fs::rename(parent.join(&beside), dir.path().join("moved")).unwrap_err();
    fs::remove_file(parent.join(&beside)).unwrap_err();
    assert_eq!(names(dir.path()), ["parent"]);
    assert_eq!(names(&parent), [beside]);
    commit(incoming).unwrap();
    assert_eq!(names(&parent), ["file"]);
    assert_eq!(fs::read(parent.join("file")).unwrap(), CONTENT);
}
