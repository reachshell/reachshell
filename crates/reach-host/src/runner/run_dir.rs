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
//! A run directory holds flat files, a handful of them. A command of an earlier
//! session can have planted anything else there, so nothing is walked into,
//! only [`MAX_LEFT_COMMAND_FILES`] files are removed from one directory, and the
//! whole clean-up ends after [`CLEAN_UP_LIMIT`]. What stays is reported.
//!
//! The order keeps hosts that start at the same moment out of each other's way:
//! the lock is taken before the directory is made, and removed after it is gone.
//!
//! On a file system that cannot lock files, nobody can tell what is left behind.
//! The run directory is then named `unlocked-...`, which nobody clears away,
//! and nothing else is removed.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use reach_proto::limits::{CLEAN_UP_LIMIT, MAX_LEFT_COMMAND_FILES};

use super::platform::{OperatingSystem, Os};

/// How the name of a run directory begins; [`RANDOM_LEN`] letters and digits
/// follow.
const PREFIX: &str = "run-";

/// How the name of a run directory without a lock begins.
const UNLOCKED_PREFIX: &str = "unlocked-";

const RANDOM_LEN: usize = 16;

const LOCK_SUFFIX: &str = ".lock";

/// Attempts to make a lock that another host, clearing away at the same moment,
/// does not take for a left-behind one.
const CREATE_ATTEMPTS: u32 = 16;

/// How often a new lock that another host holds is tried before another is made,
/// [`CLEAR_PAUSE`] apart.
const LOCK_ATTEMPTS: u32 = 10;

const CLEAR_PAUSE: Duration = Duration::from_millis(10);

/// How a file is locked without waiting.
pub(super) type TryLock = fn(&File) -> Result<(), TryLockError>;

/// The question whether an entry is this user's. A parameter, so that a test
/// can have entries of another user, which only root can make.
pub(super) type Owned = fn(&Metadata) -> bool;

/// Removed on drop, as far as the system allows.
pub(super) struct RunDir {
    path: PathBuf,
    /// The lock file, held until the directory is gone. None on a file system
    /// that cannot lock.
    lock: Option<(File, PathBuf)>,
    /// Goes last: the parent stays where it is until all else is gone.
    _parent: Parent,
}

type Parent = <Os as OperatingSystem>::Parent;

impl RunDir {
    /// A new directory in `parent`, locked if the file system can.
    /// `parent` and `held` are what
    /// [preparing](super::platform::OperatingSystem::prepare_parent) it gave.
    pub(super) fn create(parent: &Path, held: Parent, try_lock: TryLock) -> io::Result<Self> {
        let (path, lock) = match lock_in(parent, try_lock)? {
            // The lock's name without its ending.
            Locked::Held(file, path) => (path.with_extension(""), Some((file, path))),
            Locked::Unsupported(random) => {
                (parent.join(format!("{UNLOCKED_PREFIX}{random}")), None)
            }
        };
        if let Err(error) = Os::create_run_dir(&held, &path) {
            if let Some((_, lock_path)) = &lock {
                let _ = fs::remove_file(lock_path);
            }
            return Err(error);
        }
        Ok(Self {
            path,
            lock,
            _parent: held,
        })
    }

    pub(super) fn is_locked(&self) -> bool {
        self.lock.is_some()
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        // Its own commands can plant in it too.
        let removed = {
            let mut allowed = MAX_LEFT_COMMAND_FILES;
            let until = Instant::now() + CLEAN_UP_LIMIT;
            remove_dir(&self.path, until, &mut allowed, Os::owned_by_user)
        }
        .and_then(|()| match &self.lock {
            Some((_, lock_path)) => fs::remove_file(lock_path).map_err(Stays::from),
            None => Ok(()),
        });
        if removed.is_err() {
            tracing::warn!("the directory of the command files could not be removed");
        }
    }
}

enum Locked {
    Held(File, PathBuf),
    /// The file system cannot lock. Holds a name nobody else has drawn.
    Unsupported(String),
}

/// A new lock file in `parent`, locked. What was made is removed again where
/// there is no lock to show for it.
fn lock_in(parent: &Path, try_lock: TryLock) -> io::Result<Locked> {
    let mut refused = None;
    for _ in 0..CREATE_ATTEMPTS {
        let made = tempfile::Builder::new()
            .prefix(PREFIX)
            .suffix(LOCK_SUFFIX)
            .rand_bytes(RANDOM_LEN)
            .tempfile_in(parent)?;
        // Windows keeps the new file in a step of its own, which fails where a
        // host that is clearing away has it already: another name then. Seen
        // only there, by the tests that start many runners at once.
        let (file, path) = match made.keep() {
            Ok(kept) => kept,
            Err(error) => {
                refused = Some(error.error);
                continue;
            }
        };
        // A host that is just looking at it holds it for a moment, or for long
        // if it gets no processor time meanwhile: another name then.
        let mut answer = try_lock(&file);
        for _ in 1..LOCK_ATTEMPTS {
            if !matches!(answer, Err(TryLockError::WouldBlock)) {
                break;
            }
            thread::sleep(CLEAR_PAUSE);
            answer = try_lock(&file);
        }
        match answer {
            // Which may have removed it.
            Ok(()) if fs::symlink_metadata(&path).is_ok() => {
                return Ok(Locked::Held(file, path));
            }
            Ok(()) => {}
            Err(error) => {
                drop(file);
                let _ = fs::remove_file(&path);
                return match error {
                    TryLockError::WouldBlock => {
                        refused = Some(io::Error::other(
                            "the lock for command files is held by another program",
                        ));
                        continue;
                    }
                    TryLockError::Error(error) if !never_locks(&error) => Err(io::Error::new(
                        error.kind(),
                        format!("the lock for command files cannot be taken: {error}"),
                    )),
                    TryLockError::Error(_) => {
                        let name = path.file_stem().and_then(OsStr::to_str);
                        let random = name.and_then(|name| name.strip_prefix(PREFIX));
                        random
                            .map(|random| Locked::Unsupported(random.to_owned()))
                            .ok_or_else(|| io::Error::other("a lock file without a name"))
                    }
                };
            }
        }
    }
    Err(refused.unwrap_or_else(|| io::Error::other("no lock for command files can be made")))
}

/// Whether the error says that this file system has no locks at all.
fn never_locks(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported || Os::has_no_locks(error)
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

/// Something of an earlier host that is still there after the clean-up.
#[derive(Debug)]
pub struct Leftover {
    /// The file or run directory that could not be removed; else the entry of
    /// the parent, or the parent if that cannot be read.
    pub path: PathBuf,
    /// What was in the way, with the error of the system if there was one.
    pub reason: String,
    /// How long the clean-up had gone on when it was given up.
    pub after: Duration,
}

/// Why a run directory, or its lock, is still there.
#[derive(Debug)]
enum Stays {
    /// It holds more than a run directory ever does, or there was no time left.
    /// Another look would not help.
    Left(&'static str),
    /// Removing failed, which may be passing.
    Failed(Failed),
}

impl Stays {
    /// Names `dir` as what a failure was about, unless it names a file in it.
    fn of(self, dir: &Path) -> Self {
        match self {
            Self::Failed(failed) => Self::Failed(failed.at(dir)),
            left @ Self::Left(_) => left,
        }
    }
}

/// An error of the system and what it was about.
#[derive(Debug)]
struct Failed {
    error: io::Error,
    /// What could not be removed, where that is not the entry that was looked
    /// at.
    at: Option<PathBuf>,
}

impl Failed {
    /// The same failure about `path`, unless it already names something.
    fn at(self, path: &Path) -> Self {
        Self {
            at: self.at.or_else(|| Some(path.to_owned())),
            ..self
        }
    }

    /// What is reported: its path and the reason. `entry` is what was looked at.
    fn report(self, entry: PathBuf) -> (PathBuf, String) {
        (self.at.unwrap_or(entry), self.error.to_string())
    }
}

impl From<io::Error> for Failed {
    fn from(error: io::Error) -> Self {
        Self { error, at: None }
    }
}

const OUT_OF_TIME: &str = "the time for the clean-up was over";

impl From<io::Error> for Stays {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.into())
    }
}

/// What became of one entry of the parent.
enum Look {
    /// Gone, or not to be cleared away.
    Done,
    /// Stays, for this reason.
    Left(&'static str),
    /// Failed, which may be passing.
    Again(Failed),
}

/// Calls `settled` for each of `left` until it says yes, again and again and for
/// none past `deadline`. Returns those it never did for.
fn settle<T>(
    mut left: Vec<T>,
    deadline: Instant,
    mut settled: impl FnMut(&mut T) -> bool,
) -> Vec<T> {
    loop {
        left.retain_mut(|item| Instant::now() >= deadline || !settled(item));
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        thread::sleep(CLEAR_PAUSE);
    }
}

/// Removes every left-behind run directory in `parent`. The error is the first
/// thing found that should have gone and is still there.
///
/// Another host may be removing its own directory at the same moment, which a
/// system can answer with an error instead of "not found". Windows refuses all
/// access to a file from the moment it is marked for removal until the handle
/// that did so is closed, and a host that gets no processor time between the two
/// can take long. So such an entry is looked at again until `deadline`, and not
/// a number of times.
pub(super) fn clear_left_behind(
    parent: &Path,
    deadline: Instant,
    owned: Owned,
) -> Result<(), Leftover> {
    let begun = Instant::now();
    let leftover = |path: PathBuf, reason: String| Leftover {
        path,
        reason,
        after: begun.elapsed(),
    };
    let entries =
        fs::read_dir(parent).map_err(|error| leftover(parent.to_owned(), error.to_string()))?;
    let mut first = None;
    let mut again = Vec::new();
    // One at a time: a command may have planted any number of entries.
    for entry in entries {
        if Instant::now() >= deadline {
            return Err(leftover(parent.to_owned(), OUT_OF_TIME.to_owned()));
        }
        match entry {
            Ok(entry) => {
                let name = entry.file_name();
                // What may still be removed from one directory in this start.
                let mut allowed = MAX_LEFT_COMMAND_FILES;
                match clear_entry(parent, &name, deadline, &mut allowed, owned) {
                    Look::Done => {}
                    // The bound keeps a parent full of failing entries from
                    // being collected in memory. No test: past the bound the
                    // entry counts as not cleared, as it would after failing
                    // again, so nothing observable differs but the memory.
                    Look::Again(error) if again.len() < MAX_LEFT_COMMAND_FILES => {
                        again.push((name, allowed, error));
                    }
                    Look::Again(failed) => {
                        first.get_or_insert_with(|| {
                            let (path, reason) = failed.report(parent.join(name));
                            leftover(path, reason)
                        });
                    }
                    Look::Left(reason) => {
                        first.get_or_insert_with(|| leftover(parent.join(name), reason.to_owned()));
                    }
                }
            }
            // The parent went while it was listed. No test: a listing cannot be
            // made to fail once it has begun.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                first.get_or_insert_with(|| leftover(parent.to_owned(), error.to_string()));
            }
        }
    }
    let stuck = settle(again, deadline, |(name, allowed, last)| {
        match clear_entry(parent, name, deadline, allowed, owned) {
            Look::Done => true,
            // What failed before says more.
            Look::Left(OUT_OF_TIME) => false,
            Look::Left(reason) => {
                first.get_or_insert_with(|| leftover(parent.join(name), reason.to_owned()));
                true
            }
            Look::Again(error) => {
                *last = error;
                false
            }
        }
    });
    if let Some((name, _, failed)) = stuck.into_iter().next() {
        first.get_or_insert_with(|| {
            let (path, reason) = failed.report(parent.join(name));
            leftover(path, reason)
        });
    }
    first.map_or(Ok(()), Err)
}

/// Removes what the entry `name` of `parent` belongs to, if it is this user's to
/// clear away and nobody holds it.
fn clear_entry(
    parent: &Path,
    name: &OsStr,
    deadline: Instant,
    allowed: &mut usize,
    owned: Owned,
) -> Look {
    let gone = |path: &Path| {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    // Says what the entry is, not what a link leads to.
    let found = match fs::symlink_metadata(parent.join(name)) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Look::Done,
        Err(error) => return Look::Again(error.into()),
    };
    let own = owned(&found);
    let run = name
        .to_str()
        .and_then(|name| run_name(name, found.is_dir(), found.is_file(), own));
    let Some(run) = run else {
        return Look::Done;
    };
    let dir = parent.join(run);
    let lock = parent.join(format!("{run}{LOCK_SUFFIX}"));
    // A directory with a lock is seen to where the lock is listed: once.
    if found.is_dir()
        && let Some(look) = at_lock(fs::symlink_metadata(&lock), owned)
    {
        return look;
    }
    match clear(&dir, &lock, deadline, allowed, owned) {
        Ok(()) => Look::Done,
        // Another host may have removed it meanwhile. No test hits this every
        // time: it takes a removal between two of the calls above. Tried: the
        // tests that start many runners at once; on Unix they stay green
        // without it.
        Err(_) if gone(&dir) && gone(&lock) => Look::Done,
        Err(Stays::Left(reason)) => Look::Left(reason),
        Err(Stays::Failed(failed)) => Look::Again(failed),
    }
}

/// What becomes of a run directory given what a look at its lock said. It has
/// one allowance, so it is removed where one of the two is listed: at the lock
/// if there is a usable one, and here only if there is surely none.
fn at_lock(lock: io::Result<Metadata>, owned: Owned) -> Option<Look> {
    match lock {
        Ok(lock) => usable(&lock, owned).then_some(Look::Done),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(Look::Again(error.into())),
    }
}

/// Whether what stands where a lock belongs may be opened, locked and removed:
/// a file, and this user's.
fn is_usable_lock(is_file: bool, own: bool) -> bool {
    is_file && own
}

fn usable(lock: &Metadata, owned: Owned) -> bool {
    is_usable_lock(lock.is_file(), owned(lock))
}

/// Does `work` under the lock of `file`, if nobody holds it.
///
/// The lock is given up, not left to the closing of the file: a child that this
/// process starts meanwhile has a copy of the open file until it runs its
/// program, and the lock would last as long as the copy.
fn while_locked<T>(file: &File, work: impl FnOnce() -> T) -> Result<T, TryLockError> {
    file.try_lock()?;
    let done = work();
    // If this fails the lock goes with the last copy of the file.
    let _ = file.unlock();
    Ok(done)
}

const NO_LOCK: &str = "the lock is not a file of this user";

/// Removes one run directory and its lock unless a living runner holds it.
fn clear(
    dir: &Path,
    lock: &Path,
    deadline: Instant,
    allowed: &mut usize,
    owned: Owned,
) -> Result<(), Stays> {
    match fs::symlink_metadata(lock) {
        Ok(found) if usable(&found, owned) => {
            // Something else can have that name by now, so the file that is
            // locked is judged once more, as the one it is. No test comes
            // here: the name would have to change between two lines.
            let file = Os::open_lock(lock)?;
            if !usable(&file.metadata()?, owned) {
                return Err(Stays::Left(NO_LOCK));
            }
            let cleared = while_locked(&file, || {
                remove_dir(dir, deadline, allowed, owned).map_err(|stays| stays.of(dir))?;
                Ok(fs::remove_file(lock)?)
            });
            match cleared {
                Ok(cleared) => cleared,
                Err(TryLockError::WouldBlock) => Ok(()),
                Err(TryLockError::Error(error)) => Err(error.into()),
            }
        }
        // Nobody is about to change that.
        Ok(_) => Err(Stays::Left(NO_LOCK)),
        // The lock is made first and removed last: nobody has this one.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            remove_dir(dir, deadline, allowed, owned)
        }
        Err(error) => Err(error.into()),
    }
}

/// Removes what is at `path` and is no directory: a file, or a link, which
/// Windows removes as it does a directory where it leads to one.
fn remove_entry(path: &Path, is_link: bool) -> io::Result<()> {
    fs::remove_file(path).or_else(|error| {
        if is_link {
            fs::remove_dir(path)
        } else {
            Err(error)
        }
    })
}

/// Removes a run directory with the files in it, no more of them than `allowed`
/// says, which counts down, and looks at no more entries than that. One that
/// cannot be removed is not counted, so that it can be looked at again for as
/// long as there is time. Follows no link, neither at `dir` nor inside, and goes
/// into no directory; what is not this user's directory stays.
fn remove_dir(
    dir: &Path,
    deadline: Instant,
    allowed: &mut usize,
    owned: Owned,
) -> Result<(), Stays> {
    let gone_is_fine = |removed: io::Result<()>| match removed {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    };
    match fs::symlink_metadata(dir) {
        Ok(found) if found.is_dir() && owned(&found) => {}
        Ok(_) => return Ok(()),
        Err(error) => return gone_is_fine(Err(error)),
    }
    let mut planted = false;
    let mut looks = *allowed;
    for entry in fs::read_dir(dir)? {
        if looks == 0 {
            return Err(Stays::Left("it holds more files than a run directory"));
        }
        if Instant::now() >= deadline {
            return Err(Stays::Left(OUT_OF_TIME));
        }
        looks -= 1;
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            planted = true;
        } else {
            let path = entry.path();
            gone_is_fine(remove_entry(&path, kind.is_symlink()))
                .map_err(|stays| stays.of(&path))?;
            *allowed = allowed.saturating_sub(1);
        }
    }
    if planted {
        return Err(Stays::Left("it holds a directory"));
    }
    gone_is_fine(fs::remove_dir(dir))
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;

    use super::*;

    /// Another user's directory cannot be made without root, so the decision is
    /// tested by itself.
    #[test]
    fn what_fails_only_while_another_host_removes_it_does_not_count() {
        let later = Instant::now() + Duration::from_secs(60);
        let mut calls = Vec::new();
        let left = settle(vec!["passing", "going"], later, |&mut item| {
            calls.push(item);
            item == "passing" || calls.len() > 3
        });
        assert!(left.is_empty());
        // What is settled is not looked at again.
        assert_eq!(calls, ["passing", "going", "going", "going"]);

        // Another host may need a while: it is waited for until the time is up.
        let mut looked = 0;
        let left = settle(vec!["slow"], later, |_| {
            looked += 1;
            looked == 30
        });
        assert!(left.is_empty(), "given up after {looked} looks");

        let soon = Instant::now() + Duration::from_millis(100);
        assert_eq!(settle(vec!["stuck"], soon, |_| false), ["stuck"]);
        assert!(Instant::now() >= soon);

        looked = 0;
        let left = settle(vec!["stuck"], Instant::now(), |_| {
            looked += 1;
            false
        });
        assert!(!left.is_empty());
        assert_eq!(looked, 0, "no time to look at all");
    }

    fn any_owner(_: &Metadata) -> bool {
        true
    }

    /// Between the look at a lock and its opening, a link can take its name.
    /// That moment cannot be made in a test, so the opening is tested by
    /// itself: it opens no link, and so locks and judges nothing but what has
    /// the name. Windows needs a privilege to make a link to a file.
    #[cfg(unix)]
    #[test]
    fn the_lock_is_opened_without_following_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let (file, link) = (dir.path().join("file"), dir.path().join("link"));
        fs::write(&file, "").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(Os::open_lock(&file).is_ok());
        let opened = Os::open_lock(&link);
        assert!(opened.is_err(), "a link was followed");
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("none"), &dangling).unwrap();
        assert!(Os::open_lock(&dangling).is_err());
        assert!(!dir.path().join("none").exists());
    }

    /// A left-behind run directory with a file in it, and its lock.
    fn left_behind(parent: &Path) -> (PathBuf, PathBuf) {
        let dir = parent.join(format!("{PREFIX}{}", "a".repeat(RANDOM_LEN)));
        fs::create_dir(&dir).expect("a directory");
        fs::write(dir.join("command"), "").expect("a file");
        let lock = parent.join(format!("{PREFIX}{}{LOCK_SUFFIX}", "a".repeat(RANDOM_LEN)));
        fs::write(&lock, "").expect("a lock");
        (dir, lock)
    }

    fn cleared_with(parent: &Path, owned: Owned) -> bool {
        clear_left_behind(parent, Instant::now() + Duration::from_secs(60), owned).is_ok()
    }

    /// Another user's entry is not this user's to clear away, and no failure.
    #[test]
    fn an_entry_of_another_user_is_passed_over() {
        let temp = tempfile::tempdir().expect("a directory");
        let (dir, lock) = left_behind(temp.path());
        fs::remove_dir_all(&dir).expect("removed");
        assert!(cleared_with(temp.path(), |_| false));
        assert!(lock.is_file());
    }

    /// Nothing is removed under a lock that another user made.
    #[test]
    fn a_lock_of_another_user_is_not_taken() {
        let temp = tempfile::tempdir().expect("a directory");
        let (dir, lock) = left_behind(temp.path());
        assert!(!cleared_with(temp.path(), Metadata::is_dir));
        assert!(dir.join("command").is_file() && lock.is_file());
    }

    /// The lock is this user's and the directory under its name is not: the
    /// directory stays as it is.
    #[test]
    fn a_directory_of_another_user_is_not_emptied() {
        let temp = tempfile::tempdir().expect("a directory");
        let (dir, _) = left_behind(temp.path());
        cleared_with(temp.path(), Metadata::is_file);
        assert!(dir.join("command").is_file());
    }

    /// An entry that cannot even be looked at is not one that has gone.
    #[cfg(unix)]
    #[test]
    fn an_entry_that_cannot_be_looked_at_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        // Root looks at everything.
        if Os::is_elevated() {
            return;
        }
        let temp = tempfile::tempdir().expect("a directory");
        left_behind(temp.path());
        let mode = |mode| {
            fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode)).expect("its mode");
        };
        // Its names can be read, and nothing else.
        mode(0o400);
        let soon = Instant::now() + Duration::from_secs(1);
        let cleared = clear_left_behind(temp.path(), soon, any_owner);
        mode(0o700);
        let left = cleared.expect_err("reported");
        // One of the entries and why, not that the time ran out.
        assert_eq!(left.path.parent(), Some(temp.path()));
        assert!(left.reason.contains("denied"), "{}", left.reason);
    }

    /// Only a lock that is not there says that nobody holds the directory.
    #[cfg(unix)]
    #[test]
    fn a_directory_whose_lock_cannot_be_looked_at_stays() {
        let temp = tempfile::tempdir().expect("a directory");
        let (dir, lock) = left_behind(temp.path());
        let later = Instant::now() + Duration::from_secs(60);
        let mut allowed = MAX_LEFT_COMMAND_FILES;
        // Nothing can be below a file.
        let cleared = clear(&dir, &lock.join("below"), later, &mut allowed, any_owner);
        assert!(matches!(cleared, Err(Stays::Failed(_))));
        assert!(dir.join("command").is_file());
    }

    /// A child that this process has just started has a copy of every open file
    /// until it runs its program (Unix). Such a copy must not keep the lock: the
    /// next look would take the directory for one whose runner lives.
    #[test]
    fn a_look_leaves_no_lock_behind_in_a_copy_of_the_file() {
        let temp = tempfile::tempdir().expect("a directory");
        let (_, lock) = left_behind(temp.path());
        let open = || {
            let mut options = OpenOptions::new();
            options.read(true).write(true).open(&lock).expect("open")
        };
        let file = open();
        let copy = file.try_clone().expect("a copy");
        while_locked(&file, || {
            assert!(matches!(open().try_lock(), Err(TryLockError::WouldBlock)));
        })
        .expect("nobody holds it");
        drop(file);
        open().try_lock().expect("nobody holds it any more");
        drop(copy);
    }

    /// A file in a run directory that cannot be removed for a while.
    mod stuck_file {
        use std::cell::RefCell;

        use super::*;

        /// The questions of far more looks than one directory may lose files: of
        /// each further look one is counted, the one of [`remove_dir`] about
        /// whose the directory is.
        const QUESTIONS: usize = 2 * (MAX_LEFT_COMMAND_FILES + 10);

        type Then = Option<Box<dyn FnOnce()>>;

        thread_local! {
            /// How many questions are still to come, and what happens then.
            static THEN: RefCell<(usize, Then)> = const {
                RefCell::new((0, None))
            };
        }

        /// Says yes, and does what [`THEN`] says at the last of its questions.
        fn counted(found: &Metadata) -> bool {
            if found.is_dir() {
                let then = THEN.with_borrow_mut(|(questions, then)| {
                    *questions = questions.saturating_sub(1);
                    if *questions == 0 { then.take() } else { None }
                });
                if let Some(then) = then {
                    then();
                }
            }
            true
        }

        /// Keeps the file from being removed until the result is dropped.
        #[cfg(unix)]
        fn hold(file: &Path) -> impl Drop + 'static {
            use std::os::unix::fs::PermissionsExt;
            struct Held(PathBuf);
            impl Drop for Held {
                fn drop(&mut self) {
                    let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
                }
            }
            let dir = file.parent().expect("a directory").to_owned();
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).expect("its mode");
            Held(dir)
        }

        #[cfg(windows)]
        fn hold(file: &Path) -> impl Drop + 'static {
            use std::os::windows::fs::OpenOptionsExt;
            struct Held(Option<File>);
            impl Drop for Held {
                fn drop(&mut self) {
                    self.0.take();
                }
            }
            // Shared for reading and writing, not for removing.
            let mut options = OpenOptions::new();
            Held(Some(
                options.read(true).share_mode(3).open(file).expect("open"),
            ))
        }

        /// Root removes from a directory whatever its mode.
        #[cfg(unix)]
        fn nothing_is_stuck() -> bool {
            rustix::process::geteuid().is_root()
        }

        #[cfg(windows)]
        fn nothing_is_stuck() -> bool {
            false
        }

        #[test]
        fn a_file_that_is_freed_late_is_removed() {
            if nothing_is_stuck() {
                return;
            }
            let temp = tempfile::tempdir().expect("a directory");
            let (dir, lock) = left_behind(temp.path());
            let held = hold(&dir.join("command"));
            THEN.set((QUESTIONS, Some(Box::new(move || drop(held)))));
            let later = Instant::now() + Duration::from_secs(60);
            let cleared = clear_left_behind(temp.path(), later, counted);
            assert!(cleared.is_ok(), "{cleared:?}");
            assert!(!dir.exists() && !lock.exists());
        }

        /// The time runs out in the middle of a look, which is not the reason
        /// that a person can do something about.
        #[test]
        fn a_file_that_stays_stuck_is_reported_with_the_reason() {
            if nothing_is_stuck() {
                return;
            }
            let temp = tempfile::tempdir().expect("a directory");
            let (dir, _) = left_behind(temp.path());
            let _held = hold(&dir.join("command"));
            let error = fs::remove_file(dir.join("command")).expect_err("it is stuck");
            let deadline = Instant::now() + Duration::from_secs(1);
            let wait = move || thread::sleep(deadline.saturating_duration_since(Instant::now()));
            // Halfway through the third look.
            THEN.set((4, Some(Box::new(wait))));
            let left = clear_left_behind(temp.path(), deadline, counted).expect_err("it stays");
            assert_eq!(left.reason, error.to_string());
            assert_eq!(left.path, dir.join("command"));
        }
    }

    #[cfg(unix)]
    mod second_look {
        use std::cell::RefCell;
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        thread_local! {
            /// Where [`top_up`] adds files, and how many it has added.
            static TOPPED: RefCell<(PathBuf, usize)> = RefCell::default();
        }

        /// Says yes, and adds files to the directory each time it is asked about
        /// one. It is asked twice in a look, so a look finds fewer files than
        /// the allowance, and two find more.
        fn top_up(found: &Metadata) -> bool {
            if found.is_dir() {
                TOPPED.with_borrow_mut(|(dir, added)| {
                    for _ in 0..MAX_LEFT_COMMAND_FILES / 3 {
                        fs::write(dir.join(format!("{added}")), "").expect("a file");
                        *added += 1;
                    }
                });
            }
            true
        }

        /// What cannot be removed is named, not the lock beside it.
        #[test]
        fn a_run_directory_that_cannot_be_removed_is_the_entry_reported() {
            // Root removes from a directory whatever its mode.
            if rustix::process::geteuid().is_root() {
                return;
            }
            let temp = tempfile::tempdir().expect("a directory");
            let (dir, _) = left_behind(temp.path());
            let mode = |mode| fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode));
            mode(0o500).expect("its mode");
            let later = Instant::now() + Duration::from_millis(100);
            let left = clear_left_behind(temp.path(), later, any_owner);
            mode(0o700).expect("its mode");
            assert_eq!(left.expect_err("it stays").path, dir);
        }

        /// A look that removes files and then fails is followed by another,
        /// which has only what the first one left of the allowance.
        #[test]
        fn a_second_look_has_what_the_first_left_of_the_allowance() {
            // Root removes from a directory whatever its mode.
            if rustix::process::geteuid().is_root() {
                return;
            }
            let temp = tempfile::tempdir().expect("a directory");
            let (dir, lock) = left_behind(temp.path());
            fs::remove_file(lock).expect("removed");
            fs::remove_file(dir.join("command")).expect("removed");
            TOPPED.set((dir.clone(), 0));
            // Its files can be removed, the directory itself cannot.
            let mode = |mode| fs::set_permissions(temp.path(), fs::Permissions::from_mode(mode));
            mode(0o500).expect("its mode");
            let cleared = cleared_with(temp.path(), top_up);
            mode(0o700).expect("its mode");
            assert!(!cleared);
            let added = TOPPED.with_borrow(|(_, added)| *added);
            let left = fs::read_dir(&dir).expect("it is there").count();
            assert_eq!(added - left, MAX_LEFT_COMMAND_FILES);
        }
    }

    /// The directory and the lock of a run are two entries: only one of them
    /// removes it, so that it has one allowance.
    #[test]
    fn a_directory_whose_lock_cannot_be_looked_up_is_left_to_a_later_look() {
        let failed = Err(io::ErrorKind::PermissionDenied.into());
        assert!(matches!(at_lock(failed, any_owner), Some(Look::Again(_))));
        let none = Err(io::ErrorKind::NotFound.into());
        assert!(at_lock(none, any_owner).is_none());
        let temp = tempfile::tempdir().expect("a directory");
        let (_, lock) = left_behind(temp.path());
        let found = fs::symlink_metadata(lock);
        assert!(matches!(at_lock(found, any_owner), Some(Look::Done)));
    }

    /// The time is looked at before every entry, in the first pass as in the
    /// others.
    #[test]
    fn no_entry_is_looked_at_again_once_the_time_is_up() {
        let mut looked = Vec::new();
        let left = settle(vec!["one", "two"], Instant::now(), |item| {
            looked.push(*item);
            true
        });
        assert!(!left.is_empty());
        assert_eq!(looked, Vec::<&str>::new());

        let soon = Instant::now() + Duration::from_millis(50);
        let left = settle(vec!["one", "two"], soon, |item| {
            looked.push(*item);
            thread::sleep(Duration::from_millis(100));
            true
        });
        assert!(!left.is_empty());
        assert_eq!(looked, ["one"]);
    }

    /// Looking at a directory again does not give it its allowance again.
    #[test]
    fn a_directory_is_looked_into_no_further_the_second_time() {
        let temp = tempfile::tempdir().expect("a directory");
        for n in 0..5 {
            fs::write(temp.path().join(n.to_string()), "").expect("a file");
        }
        let left = || fs::read_dir(temp.path()).expect("it is there").count();
        let later = Instant::now() + Duration::from_secs(60);
        let mut allowed = 3;
        for _ in 0..2 {
            assert!(matches!(
                remove_dir(temp.path(), later, &mut allowed, any_owner),
                Err(Stays::Left(_))
            ));
            assert_eq!(left(), 2);
        }
    }

    /// The time bounds the removing of one directory too.
    #[test]
    fn no_file_is_removed_once_the_time_is_up() {
        let temp = tempfile::tempdir().expect("a directory");
        let file = temp.path().join("file");
        fs::write(&file, "").expect("a file");
        assert!(matches!(
            remove_dir(temp.path(), Instant::now(), &mut 8, any_owner),
            Err(Stays::Left(_))
        ));
        assert!(file.is_file());
    }

    #[test]
    fn nothing_is_cleared_once_the_time_is_up() {
        let parent = tempfile::tempdir().expect("a directory");
        let lock = parent.path().join("run-AbCd0123efgh4567.lock");
        fs::write(&lock, "").expect("a lock file");
        assert!(clear_left_behind(parent.path(), Instant::now(), any_owner).is_err());
        assert!(lock.exists());
    }

    /// Another user's file cannot be made without root, so the decision is
    /// tested by itself.
    #[test]
    fn only_a_file_of_this_user_is_used_as_a_lock() {
        assert!(is_usable_lock(true, true));
        assert!(!is_usable_lock(true, false), "someone else's");
        assert!(!is_usable_lock(false, true), "not a file");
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

#[cfg(test)]
mod lock_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::Runner;
    use super::*;

    const STALE: &str = "run-aaaaaaaaaaaaaaaa";

    fn parent() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().expect("a directory");
        let parent = temp.path().join("command_files");
        // By the name that the runner will use.
        let (parent, _) = Os::prepare_parent(&parent).expect("a parent");
        drop(Runner::in_directory(&parent).expect("a runner"));
        fs::create_dir(parent.join(STALE)).expect("a stale directory");
        fs::write(parent.join(format!("{STALE}.lock")), "").expect("its lock");
        (temp, parent)
    }

    fn names(parent: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(parent)
            .expect("the parent")
            .map(|entry| entry.expect("an entry").file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn unsupported(_: &File) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::ErrorKind::Unsupported.into()))
    }

    #[cfg(unix)]
    #[test]
    fn the_answers_of_a_file_system_without_locks_are_told_apart() {
        use rustix::io::Errno;

        let of = |errno: Errno| never_locks(&io::Error::from_raw_os_error(errno.raw_os_error()));
        assert!(of(Errno::NOTSUP) && of(Errno::OPNOTSUPP) && of(Errno::NOSYS));
        assert!(!of(Errno::NOLCK) && !of(Errno::INTR) && !of(Errno::IO));
    }

    /// Hosts that start at the same moment do not clear away each other's
    /// directory while it is being made, and none counts what another is just
    /// removing as left behind.
    ///
    /// They get far more time than [`CLEAN_UP_LIMIT`]. That limit is for the
    /// person who starts a host: whatever was planted holds the start up no longer
    /// than that. It says nothing about hosts beside each other, and where the file
    /// system is busy with other things one of eight can take longer over a listing,
    /// which then is reported as time that was over. Here only an entry that stays, or an
    /// error that does not pass, is a failure. That the time ends a clean-up is what
    /// `nothing_is_cleared_once_the_time_is_up` and the two beside it show.
    #[test]
    fn runners_that_start_together_all_start() {
        const ENOUGH: Duration = Duration::from_secs(60);
        let temp = tempfile::tempdir().expect("a directory");
        let parent = temp.path().join("command_files");
        drop(Runner::in_directory(&parent).expect("a runner"));
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..300 {
                        let runner = Runner::open_within(&parent, File::try_lock, ENOUGH);
                        let runner = runner.expect("it starts");
                        assert!(runner.leftover().is_none(), "{:?}", runner.leftover());
                        assert_eq!(runner.not_cleared(), None);
                    }
                });
            }
        });
        assert_eq!(names(&parent), Vec::<String>::new());
    }

    /// Without locks nobody can tell what is left behind, so nothing is removed.
    #[test]
    fn a_host_that_cannot_lock_starts_and_clears_nothing() {
        let (_temp, parent) = parent();
        let stale = names(&parent);
        let runner = Runner::open(&parent, unsupported).expect("it starts");
        assert!(runner.cannot_lock());
        assert_eq!(runner.not_cleared(), Some(parent.as_path()));
        let during = names(&parent);
        assert_eq!(during.len(), stale.len() + 1, "{during:?}");
        assert!(stale.iter().all(|name| during.contains(name)), "{during:?}");
        // One that can lock does not take the other's directory for left behind.
        let other = Runner::in_directory(&parent).expect("a runner");
        assert!(!other.cannot_lock());
        drop(other);
        assert_eq!(names(&parent).len(), 1, "only the unlocked runner's");
        drop(runner);
        assert_eq!(names(&parent), Vec::<String>::new());
    }

    /// Only a file system that cannot lock is run without locks. Anything else
    /// may be gone at the next start, and a directory made without a lock would
    /// stay for ever.
    #[test]
    fn a_lock_that_fails_for_another_reason_fails_the_start_and_leaves_nothing() {
        fn interrupted(_: &File) -> Result<(), TryLockError> {
            Err(TryLockError::Error(io::Error::other("the disk says no")))
        }
        let (_temp, parent) = parent();
        let before = names(&parent);
        let failed = Runner::open(&parent, interrupted).err().expect("no runner");
        assert!(failed.to_string().contains("the disk says no"), "{failed}");
        assert_eq!(names(&parent), before);
    }

    #[test]
    fn a_lock_held_for_a_moment_is_waited_for() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn busy_twice(file: &File) -> Result<(), TryLockError> {
            if CALLS.fetch_add(1, Ordering::SeqCst) < 2 {
                return Err(TryLockError::WouldBlock);
            }
            file.try_lock()
        }
        let (_temp, parent) = parent();
        let runner = Runner::open(&parent, busy_twice).expect("it starts");
        assert!(!runner.cannot_lock());
        assert_eq!(CALLS.load(Ordering::SeqCst), 3);
    }

    /// Another host that is clearing away can hold the lock for longer than is
    /// waited for, if it gets no processor time meanwhile. Under another name
    /// the start goes on.
    #[test]
    fn a_lock_held_for_longer_is_left_for_another() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn busy_for_long(file: &File) -> Result<(), TryLockError> {
            if CALLS.fetch_add(1, Ordering::SeqCst) < LOCK_ATTEMPTS as usize {
                return Err(TryLockError::WouldBlock);
            }
            file.try_lock()
        }
        let (_temp, parent) = parent();
        let runner = Runner::open(&parent, busy_for_long).expect("it starts");
        assert!(!runner.cannot_lock());
        // The stale directory was cleared, the first lock is gone: one of each.
        assert_eq!(names(&parent).len(), 2, "{:?}", names(&parent));
    }

    #[test]
    fn a_lock_that_stays_held_fails_the_start_and_leaves_nothing() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn busy(_: &File) -> Result<(), TryLockError> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Err(TryLockError::WouldBlock)
        }
        let (_temp, parent) = parent();
        let before = names(&parent);
        assert!(Runner::open(&parent, busy).is_err());
        assert_eq!(names(&parent), before);
        // Given up after a bounded number of tries.
        let tries = CREATE_ATTEMPTS * LOCK_ATTEMPTS;
        assert_eq!(CALLS.load(Ordering::SeqCst), tries as usize);
    }
}
