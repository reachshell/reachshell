//! The directories of command files: where they are, and that a host clears
//! away what an earlier one left behind after a hard stop.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::Barrier;

use reach_host::Runner;

/// A directory the runners of one test keep their directories in.
struct Parent {
    _temp: tempfile::TempDir,
    path: PathBuf,
}

fn parent() -> Parent {
    // Private on Unix from the start.
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("command_files");
    drop(Runner::in_directory(&path).unwrap());
    Parent { _temp: temp, path }
}

/// What a host that was stopped hard leaves: a run directory whose lock nobody
/// holds, with the text of a command.
fn left_behind(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).unwrap();
    fs::write(lock_of(&dir), "").unwrap();
    fs::write(dir.join("command-abc.sh"), "echo secret").unwrap();
    dir
}

fn lock_of(dir: &Path) -> PathBuf {
    dir.with_extension("lock")
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect()
}

const NAME: &str = "run-aaaaaaaaaaaaaaaa";

#[test]
fn a_left_behind_directory_is_removed_when_a_runner_starts() {
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert!(!dir.exists(), "the command text stayed");
    assert!(!lock_of(&dir).exists());
    assert_eq!(runner.not_cleared(), None);
    assert_eq!(entries(&parent.path).len(), 2, "only the runner's own two");
    drop(runner);
    assert_eq!(entries(&parent.path), Vec::<PathBuf>::new());
}

#[test]
fn a_directory_whose_runner_lives_stays() {
    let parent = parent();
    let first = Runner::in_directory(&parent.path).unwrap();
    let held = entries(&parent.path);
    assert_eq!(held.len(), 2, "a directory and its lock");
    let second = Runner::in_directory(&parent.path).unwrap();
    assert!(
        held.iter().all(|path| path.exists()),
        "a living runner lost its directory"
    );
    assert_eq!(entries(&parent.path).len(), 4);
    assert_eq!(second.not_cleared(), None);
    drop(first);
    drop(second);
}

#[test]
fn a_directory_whose_lock_is_held_stays() {
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    let lock = File::options()
        .read(true)
        .write(true)
        .open(lock_of(&dir))
        .unwrap();
    lock.try_lock().unwrap();
    let _runner = Runner::in_directory(&parent.path).unwrap();
    assert!(dir.join("command-abc.sh").is_file());
}

#[test]
fn other_names_and_files_are_left_alone() {
    let parent = parent();
    let old = left_behind(&parent.path, "reachshell-AbC123");
    let short = left_behind(&parent.path, "run-abc");
    let file = parent.path.join("run-bbbbbbbbbbbbbbbb");
    fs::write(&file, "not a directory").unwrap();
    let _runner = Runner::in_directory(&parent.path).unwrap();
    assert!(old.join("command-abc.sh").is_file());
    assert!(short.join("command-abc.sh").is_file());
    assert!(file.is_file());
}

#[cfg(unix)]
fn link(target: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(target, at).unwrap();
    true
}

/// Windows lets only some accounts make links; CI's does.
#[cfg(windows)]
fn link(target: &Path, at: &Path) -> bool {
    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, at)
    } else {
        std::os::windows::fs::symlink_file(target, at)
    };
    made.is_ok()
}

#[test]
fn a_link_named_like_a_run_directory_is_not_followed() {
    let parent = parent();
    let outside = tempfile::tempdir().unwrap();
    let target = left_behind(outside.path(), NAME);
    let at = parent.path.join(NAME);
    if !link(&target, &at) {
        return;
    }
    let _runner = Runner::in_directory(&parent.path).unwrap();
    assert!(target.join("command-abc.sh").is_file());
    assert!(lock_of(&target).is_file());
    assert!(fs::symlink_metadata(&at).is_ok());
}

#[test]
fn links_inside_a_left_behind_directory_are_removed_not_followed() {
    let parent = parent();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("file");
    fs::write(&file, "keep").unwrap();
    let dir = left_behind(&parent.path, NAME);
    if !link(&file, &dir.join("to-a-file")) || !link(outside.path(), &dir.join("to-a-directory")) {
        return;
    }
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
    assert!(!dir.exists(), "{:?}", runner.not_cleared());
}

/// A host stopped between making the lock and the directory, or between
/// removing the two, leaves one of them.
#[test]
fn a_lock_or_a_directory_alone_is_removed() {
    let parent = parent();
    let lock = parent.path.join("run-cccccccccccccccc.lock");
    fs::write(&lock, "").unwrap();
    let dir = left_behind(&parent.path, NAME);
    fs::remove_file(lock_of(&dir)).unwrap();
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(runner.not_cleared(), None);
    assert!(!lock.exists() && !dir.exists());
}

/// Something in a left-behind directory that cannot be removed.
#[test]
fn a_clean_up_that_fails_does_not_stop_the_start() {
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    let stuck = dir.join("stuck");
    fs::create_dir(&stuck).unwrap();
    let inner = stuck.join("file");
    fs::write(&inner, "").unwrap();
    #[cfg(unix)]
    let held = {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
    };
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .read(true)
            .share_mode(0)
            .open(&inner)
            .unwrap()
    };
    let runner = Runner::in_directory(&parent.path).unwrap();
    let not_cleared = runner.not_cleared().map(Path::to_path_buf);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let () = held;
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[cfg(windows)]
    drop(held);
    assert_eq!(not_cleared.as_deref(), Some(parent.path.as_path()));
    assert!(inner.exists());
    // What was left stays marked, so the next start tries again.
    assert!(lock_of(&dir).is_file());
    drop(runner);
    let next = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(next.not_cleared(), None);
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn a_parent_that_others_can_enter_or_that_is_a_link_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let open = temp.path().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Runner::in_directory(&open).is_err());
    let private = parent();
    let at = temp.path().join("link");
    link(&private.path, &at);
    assert!(Runner::in_directory(&at).is_err());
}

/// Hosts that start at the same moment do not clear away each other's
/// directory while it is being made.
#[test]
fn runners_that_start_together_all_start() {
    let parent = parent();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..300 {
                    let runner = Runner::in_directory(&parent.path).unwrap();
                    assert_eq!(runner.not_cleared(), None);
                }
            });
        }
    });
    assert_eq!(entries(&parent.path), Vec::<PathBuf>::new());
}

/// While hosts live, the directory and the lock of each of them are there. A
/// host that clears away may take a lock file in the moment between its making
/// and its locking; the runner that made it has to notice and take another
/// name, or its live directory counts as left behind.
#[test]
fn every_runner_that_starts_with_others_keeps_its_directory_and_lock() {
    const AT_ONCE: usize = 8;
    // Without the second look at the lock file, about one round in twenty
    // loses one, so this many rounds miss that less than once in 10^15 runs.
    const ROUNDS: usize = 800;
    let parent = parent();
    let started = Barrier::new(AT_ONCE + 1);
    let looked = Barrier::new(AT_ONCE + 1);
    let mut incomplete = 0;
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                for _ in 0..ROUNDS {
                    started.wait();
                    let runner = Runner::in_directory(&parent.path).unwrap();
                    started.wait();
                    looked.wait();
                    drop(runner);
                    looked.wait();
                }
            });
        }
        for _ in 0..ROUNDS {
            started.wait();
            started.wait();
            let names = entries(&parent.path);
            let dirs = names.iter().filter(|path| path.is_dir());
            // Counted and not asserted: a panic here would leave the others
            // waiting.
            let complete = dirs.clone().count() == AT_ONCE
                && dirs.into_iter().all(|dir| lock_of(dir).is_file())
                && names.len() == 2 * AT_ONCE;
            incomplete += usize::from(!complete);
            looked.wait();
            looked.wait();
        }
    });
    assert_eq!(incomplete, 0, "of {ROUNDS} rounds");
}
