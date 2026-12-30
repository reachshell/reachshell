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
use std::sync::{Barrier, Mutex};

use reach_host::{Chunk, Runner};
use reach_proto::limits::{CLEAN_UP_LIMIT, MAX_LEFT_COMMAND_FILES};

/// A directory the runners of one test keep their directories in.
struct Parent {
    _temp: tempfile::TempDir,
    path: PathBuf,
}

fn parent() -> Parent {
    // Private on Unix from the start.
    let temp = tempfile::tempdir().unwrap();
    // An elevated host on Windows says where the directory really is.
    let place = temp.path().canonicalize().unwrap();
    let place = place.to_str().unwrap();
    let path = Path::new(place.strip_prefix(r"\\?\").unwrap_or(place)).join("command_files");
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

type Link = fn(&Path, &Path) -> bool;

#[cfg(unix)]
fn link(target: &Path, at: &Path) -> bool {
    std::os::unix::fs::symlink(target, at).unwrap();
    true
}

/// Windows lets only some accounts make symbolic links. Where this one may not,
/// the test says that it did not run that case.
#[cfg(windows)]
fn link(target: &Path, at: &Path) -> bool {
    use std::io::Write;

    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, at)
    } else {
        std::os::windows::fs::symlink_file(target, at)
    };
    if made.is_err() {
        // Written past the capture of the test runner, so that it shows.
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED in part: this account cannot make a symbolic link to {}",
            target.display()
        );
    }
    made.is_ok()
}

/// A junction leads to a directory the same way, and any account may make one.
#[cfg(windows)]
fn junction(target: &Path, at: &Path) -> bool {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([at, target])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    true
}

/// Every kind of link to a directory that the system has: each is its own case.
fn directory_links() -> Vec<Link> {
    #[cfg(windows)]
    return vec![link as Link, junction as Link];
    #[cfg(unix)]
    return vec![link as Link];
}

#[test]
fn a_link_named_like_a_run_directory_is_not_followed() {
    for link in directory_links() {
        let parent = parent();
        let outside = tempfile::tempdir().unwrap();
        let target = left_behind(outside.path(), NAME);
        let at = parent.path.join(NAME);
        if !link(&target, &at) {
            continue;
        }
        let _runner = Runner::in_directory(&parent.path).unwrap();
        assert!(target.join("command-abc.sh").is_file());
        assert!(lock_of(&target).is_file());
        assert!(fs::symlink_metadata(&at).is_ok());
    }
}

#[test]
fn links_inside_a_left_behind_directory_are_removed_not_followed() {
    for directory_link in directory_links() {
        let parent = parent();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("file");
        fs::write(&file, "keep").unwrap();
        let dir = left_behind(&parent.path, NAME);
        // Each on its own: the second can be made where the first cannot.
        let to_a_file = link(&file, &dir.join("to-a-file"));
        let to_a_directory = directory_link(outside.path(), &dir.join("to-a-directory"));
        if !to_a_file && !to_a_directory {
            continue;
        }
        let runner = Runner::in_directory(&parent.path).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
        assert!(!dir.exists(), "{:?}", runner.not_cleared());
    }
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

/// Something is in the way of removing a left-behind directory: here something
/// that is no file where its lock belongs, which stops every account.
#[test]
fn a_clean_up_that_fails_does_not_stop_the_start() {
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    fs::remove_file(lock_of(&dir)).unwrap();
    fs::create_dir(lock_of(&dir)).unwrap();
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(runner.not_cleared(), Some(parent.path.as_path()));
    let left = runner.leftover().unwrap();
    assert!(
        [dir.clone(), lock_of(&dir)].contains(&left.path),
        "{left:?}"
    );
    assert!(
        left.reason.contains("the lock is not a file of this user"),
        "{left:?}"
    );
    // Waiting would not help.
    assert!(left.after < CLEAN_UP_LIMIT / 2, "{left:?}");
    assert!(dir.join("command-abc.sh").is_file());
    drop(runner);
    // The next start tries again.
    fs::remove_dir(lock_of(&dir)).unwrap();
    let next = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(next.not_cleared(), None);
    assert!(!dir.exists());
}

/// Something else has a lock open so that it cannot be removed yet, for longer
/// than a few looks take. A host that is not scheduled halfway through removing
/// its lock has the same effect; that state cannot be made without `unsafe`.
#[cfg(windows)]
#[test]
fn a_lock_that_cannot_be_removed_for_a_while_is_waited_for() {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARED_FOR_READING_AND_WRITING_ONLY: u32 = 3;
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    let held = fs::File::options()
        .read(true)
        .share_mode(SHARED_FOR_READING_AND_WRITING_ONLY)
        .open(lock_of(&dir))
        .unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(held);
        });
        let runner = Runner::in_directory(&parent.path).unwrap();
        assert!(runner.leftover().is_none(), "{:?}", runner.leftover());
    });
    assert!(!lock_of(&dir).exists());
}

/// A run directory holds the files of commands and nothing else, so only those
/// are removed. A command can plant whatever it likes for the next start: a
/// tree is not walked into.
#[test]
fn a_sub_directory_is_not_walked_into() {
    let parent = parent();
    let dir = left_behind(&parent.path, NAME);
    let mut deepest = dir.clone();
    for _ in 0..100 {
        deepest.push("d");
    }
    fs::create_dir_all(&deepest).unwrap();
    fs::write(deepest.join("planted"), "").unwrap();
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(runner.not_cleared(), Some(parent.path.as_path()));
    assert!(
        deepest.join("planted").is_file(),
        "the tree was walked into"
    );
    assert!(
        !dir.join("command-abc.sh").exists(),
        "the command text stayed"
    );
    assert!(lock_of(&dir).is_file());
}

/// `count` files in a left-behind directory.
fn left_behind_with(parent: &Path, count: usize) -> PathBuf {
    let dir = left_behind(parent, NAME);
    for n in 1..count {
        fs::write(dir.join(format!("command-{n}.sh")), "").unwrap();
    }
    dir
}

#[test]
fn as_many_files_as_the_limit_are_removed() {
    let parent = parent();
    let dir = left_behind_with(&parent.path, MAX_LEFT_COMMAND_FILES);
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(runner.not_cleared(), None);
    assert!(!dir.exists());
}

/// However many there are, only so many are removed at a start.
#[test]
fn a_directory_with_too_many_files_is_left_and_said_so() {
    let parent = parent();
    let planted = 10 * MAX_LEFT_COMMAND_FILES;
    let dir = left_behind_with(&parent.path, planted);
    let runner = Runner::in_directory(&parent.path).unwrap();
    assert_eq!(runner.not_cleared(), Some(parent.path.as_path()));
    let left = runner.leftover().unwrap();
    assert_eq!(left.path, lock_of(&dir));
    assert_eq!(left.reason, "it holds more files than a run directory");
    assert_eq!(entries(&dir).len(), planted - MAX_LEFT_COMMAND_FILES);
    assert!(lock_of(&dir).is_file());
}

/// The own directory of a runner, into which its commands can plant as well, is
/// not walked into either.
#[test]
fn a_runner_that_ends_does_not_walk_into_what_was_planted_in_its_directory() {
    let parent = parent();
    let runner = Runner::in_directory(&parent.path).unwrap();
    let own = entries(&parent.path)
        .into_iter()
        .find(|path| path.is_dir())
        .unwrap();
    fs::create_dir(own.join("d")).unwrap();
    fs::write(own.join("d/planted"), "").unwrap();
    drop(runner);
    assert!(own.join("d/planted").is_file());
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

/// The person at the host is told which directory is in the way, and why.
#[cfg(unix)]
#[test]
fn a_refusal_names_the_directory_and_the_reason() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let open = temp.path().join("open");
    fs::create_dir(&open).unwrap();
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).unwrap();
    let said = Runner::in_directory(&open).err().unwrap().to_string();
    assert!(said.contains(open.to_str().unwrap()), "{said}");
    assert!(said.contains("others have access"), "{said}");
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
                    assert!(runner.leftover().is_none(), "{:?}", runner.leftover());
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
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                for _ in 0..ROUNDS {
                    started.wait();
                    // Not unwrapped: a thread that panics leaves the others
                    // waiting for it.
                    let runner = Runner::in_directory(&parent.path)
                        .map_err(|error| failures.lock().unwrap().push(error.to_string()));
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
    let failures = failures.into_inner().unwrap();
    assert_eq!(failures.first(), None, "{} starts failed", failures.len());
    assert_eq!(incomplete, 0, "of {ROUNDS} rounds");
}

/// What living runners have stays while others clear away around them, and is
/// still good to run commands from.
#[tokio::test]
async fn runners_that_live_keep_what_they_have_while_others_clear_away() {
    let parent = parent();
    let held: Vec<Runner> = (0..4)
        .map(|_| Runner::in_directory(&parent.path).unwrap())
        .collect();
    let theirs = entries(&parent.path);
    assert_eq!(theirs.len(), 2 * held.len());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..50 {
                    drop(Runner::in_directory(&parent.path).unwrap());
                }
            });
        }
    });
    let mut left = held.len();
    for runner in held {
        let (out, mut chunks) = tokio::sync::mpsc::channel(8);
        let spec = reach_host::CommandSpec {
            seq: 1,
            shell: None,
            text: "echo here".to_owned(),
            timeout: std::time::Duration::from_secs(60),
        };
        runner.run(spec, out).await.unwrap();
        assert!(matches!(chunks.recv().await, Some(Chunk::Stdout(_))));
        // Its own two and those of the runners not yet dropped.
        let present = theirs.iter().filter(|path| path.exists()).count();
        assert_eq!(present, 2 * left);
        drop(runner);
        left -= 1;
    }
    assert_eq!(entries(&parent.path), Vec::<PathBuf>::new());
}

/// A command of the session can move the run directory away and put a link in
/// its place. Removing it at the end must not go where the link leads.
#[test]
fn a_run_directory_replaced_by_a_link_is_not_followed_at_the_end() {
    for link in directory_links() {
        let parent = parent();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("file");
        fs::write(&file, "keep").unwrap();
        let runner = Runner::in_directory(&parent.path).unwrap();
        let dir = entries(&parent.path)
            .into_iter()
            .find(|path| path.is_dir())
            .unwrap();
        fs::rename(&dir, outside.path().join("moved")).unwrap();
        if !link(outside.path(), &dir) {
            continue;
        }
        drop(runner);
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
    }
}
