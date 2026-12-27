//! The run directory of one [`Runner`](super::Runner), which holds the files of
//! its commands, and the clearing away of those that an earlier host left.
//!
//! All run directories are in one parent that only this user can use. Beside
//! each, `<its name>.lock` is the lock its runner keeps for as long as it
//! lives. A run directory is *left behind* when nobody holds that lock, which is
//! how a host that was killed, crashed or lost power leaves it, with the text of
//! commands inside. Age plays no part. What is left behind is removed when the
//! next runner starts, before it can run anything.
//!
//! The order keeps hosts that start at the same moment out of each other's way:
//! the lock is taken before the directory is made, and removed after it is gone.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use super::platform::{OperatingSystem as _, Os};

/// How the name of a run directory begins; [`RANDOM_LEN`] letters and digits
/// follow.
const PREFIX: &str = "run-";

const RANDOM_LEN: usize = 16;

const LOCK_SUFFIX: &str = ".lock";

/// Attempts to make a lock that another host, clearing away at the same moment,
/// does not take for a left-behind one.
const CREATE_ATTEMPTS: u32 = 16;

/// How often what could not be cleared away is looked at before it counts as
/// left, [`CLEAR_PAUSE`] apart.
const CLEAR_ATTEMPTS: u32 = 10;

const CLEAR_PAUSE: Duration = Duration::from_millis(10);

/// Removed on drop, as far as the system allows.
pub(super) struct RunDir {
    path: PathBuf,
    lock_path: PathBuf,
    /// Held until the directory is gone.
    _lock: File,
}

impl RunDir {
    /// A new directory in `parent`, locked. `parent` has been
    /// [prepared](super::platform::OperatingSystem::prepare_parent).
    pub(super) fn create(parent: &Path) -> io::Result<Self> {
        let (lock, lock_path) = lock_in(parent)?;
        // The lock's name without its ending.
        let path = lock_path.with_extension("");
        Os::create_run_dir(&path)?;
        Ok(Self {
            path,
            lock_path,
            _lock: lock,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        let removed = remove_dir(&self.path).and_then(|()| fs::remove_file(&self.lock_path));
        if removed.is_err() {
            tracing::warn!("the directory of the command files could not be removed");
        }
    }
}

/// A new lock file in `parent`, locked.
fn lock_in(parent: &Path) -> io::Result<(File, PathBuf)> {
    for _ in 0..CREATE_ATTEMPTS {
        let (file, path) = tempfile::Builder::new()
            .prefix(PREFIX)
            .suffix(LOCK_SUFFIX)
            .rand_bytes(RANDOM_LEN)
            .tempfile_in(parent)?
            .keep()?;
        // Waits for a host that is just looking at it.
        file.lock()?;
        // Which may have removed it.
        if fs::symlink_metadata(&path).is_ok() {
            return Ok((file, path));
        }
    }
    Err(io::Error::other("no lock for command files can be made"))
}

/// The run directory that an entry of the parent belongs to, if this user may
/// clear it away: the directory itself, a real one and not a link to one, or its
/// lock, a real file; named like one, and the user's own.
fn run_name(name: &str, is_dir: bool, is_file: bool, own: bool) -> Option<&str> {
    let (run, kind) = match name.strip_suffix(LOCK_SUFFIX) {
        Some(run) => (run, is_file),
        None => (name, is_dir),
    };
    let named = run.strip_prefix(PREFIX).is_some_and(|random| {
        random.len() == RANDOM_LEN && random.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    (named && kind && own).then_some(run)
}

/// Calls `settled` for each of `left` until it says yes, at most
/// [`CLEAR_ATTEMPTS`] times. False if something never did.
fn settle<T>(mut left: Vec<T>, mut settled: impl FnMut(&T) -> bool) -> bool {
    for attempt in 0..CLEAR_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(CLEAR_PAUSE);
        }
        left.retain(|item| !settled(item));
        if left.is_empty() {
            break;
        }
    }
    left.is_empty()
}

/// Removes every left-behind run directory in `parent`. False if something that
/// should have gone is still there.
///
/// Another host may be removing its own directory at the same moment, which a
/// system can answer with an error instead of "not found" (Windows does so for
/// a file that is still open somewhere). Such an entry is looked at again.
pub(super) fn clear_left_behind(parent: &Path) -> bool {
    let Ok(entries) = fs::read_dir(parent) else {
        return false;
    };
    let mut all = true;
    let mut names = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => names.push(entry.file_name()),
            Err(error) => all &= error.kind() == io::ErrorKind::NotFound,
        }
    }
    settle(names, |name| clear_entry(parent, name)) && all
}

/// Removes what the entry `name` of `parent` belongs to, if it is this user's to
/// clear away and nobody holds it. False if it should have gone and has not.
fn clear_entry(parent: &Path, name: &OsStr) -> bool {
    // Says what the entry is, not what a link leads to.
    let found = match fs::symlink_metadata(parent.join(name)) {
        Ok(found) => found,
        Err(error) => return error.kind() == io::ErrorKind::NotFound,
    };
    let own = Os::owned_by_user(&found);
    let run = name
        .to_str()
        .and_then(|name| run_name(name, found.is_dir(), found.is_file(), own));
    let Some(run) = run else {
        return true;
    };
    let dir = parent.join(run);
    let lock = parent.join(format!("{run}{LOCK_SUFFIX}"));
    // Another host may have removed it meanwhile.
    clear(&dir, &lock).is_ok()
        || [&dir, &lock].iter().all(|path| {
            fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        })
}

/// Removes one run directory and its lock unless a living runner holds it.
fn clear(dir: &Path, lock: &Path) -> io::Result<()> {
    match fs::symlink_metadata(lock) {
        Ok(found) if found.is_file() => {
            let file = OpenOptions::new().read(true).write(true).open(lock)?;
            match file.try_lock() {
                Ok(()) => {
                    remove_dir(dir)?;
                    fs::remove_file(lock)
                }
                Err(TryLockError::WouldBlock) => Ok(()),
                Err(TryLockError::Error(error)) => Err(error),
            }
        }
        Ok(_) => Err(io::Error::other("the lock is not a file")),
        // The lock is made first and removed last: nobody has this one.
        Err(error) if error.kind() == io::ErrorKind::NotFound => remove_dir(dir),
        Err(error) => Err(error),
    }
}

/// Removes a run directory with what is in it. Follows no link, neither at
/// `dir` nor inside; what is not this user's directory stays.
fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(found) if found.is_dir() && Os::owned_by_user(&found) => fs::remove_dir_all(dir),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another user's directory cannot be made without root, so the decision is
    /// tested by itself.
    #[test]
    fn what_fails_only_while_another_host_removes_it_does_not_count() {
        let mut calls = Vec::new();
        assert!(settle(vec!["passing", "going"], |&item| {
            calls.push(item);
            item == "passing" || calls.len() > 3
        }));
        // What is settled is not looked at again.
        assert_eq!(calls, ["passing", "going", "going", "going"]);

        let mut looked = 0;
        assert!(!settle(vec!["stuck"], |_| {
            looked += 1;
            false
        }));
        assert_eq!(looked, CLEAR_ATTEMPTS);
    }

    #[test]
    fn only_what_is_this_users_and_named_like_a_run_is_cleared() {
        let run = "run-AbCd0123efgh4567";
        let lock = "run-AbCd0123efgh4567.lock";
        assert_eq!(run_name(run, true, false, true), Some(run));
        assert_eq!(run_name(lock, false, true, true), Some(run));
        assert_eq!(run_name(run, true, false, false), None, "someone else's");
        assert_eq!(run_name(lock, false, true, false), None, "someone else's");
        assert_eq!(run_name(run, false, true, true), None, "a file");
        assert_eq!(run_name(run, false, false, true), None, "a link");
        assert_eq!(run_name(lock, false, false, true), None, "a link");
        assert_eq!(run_name(lock, true, false, true), None, "a directory");
        for other in [
            "run-",
            "run-AbCd0123efgh456",
            "run-AbCd0123efgh45678",
            "run-AbCd0123efgh456.",
            "reachshell-AbCd0123efgh4567",
            "Run-AbCd0123efgh4567",
        ] {
            assert_eq!(run_name(other, true, false, true), None, "{other}");
        }
    }
}
