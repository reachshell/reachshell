//! Unix: a log is made inside a directory that is held open and has been looked
//! at while open, so that nobody can swap it in between.
//!
//! Not guaranteed: anything about the directories above it. Whoever can write in
//! one of those can give the name to another directory, which has to pass the
//! same look, and a log that is being written notices.

use std::fs::{self, DirBuilder, File};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags, fstat, open, openat};
use rustix::io::Errno;

fn effective_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Fails, saying whose it is, unless `owner` is `user`.
fn belongs_to(owner: u32, user: u32) -> io::Result<()> {
    if owner == user {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "it belongs to user {owner}, and this program runs as user {user}"
        )))
    }
}

/// Opens a directory of `user` that nobody else can write in, and no link to
/// one. Others may be able to read it. The error says what is wrong with it.
///
/// `refusal` in the Unix module of `reach-host` says the same of the directories
/// of a host, about a link, a type and an owner in the same words: change both.
/// Its words for the mode are others, because most of those directories have to
/// be closed to others altogether.
///
/// `directory` has no separator at its end: with one, a link would be followed.
fn open_directory(directory: &Path, user: u32) -> io::Result<OwnedFd> {
    // The system refuses a link and what is no directory.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = open(directory, flags, Mode::empty())
        .map_err(|error| reason(directory).unwrap_or_else(|| error.into()))?;
    let found = fstat(&opened)?;
    belongs_to(found.st_uid, user)?;
    let mode = Mode::from_raw_mode(found.st_mode);
    // The sticky bit helps nothing: anyone may still make a file there.
    if mode.intersects(Mode::WGRP | Mode::WOTH) {
        return Err(io::Error::other(format!(
            "others can write in it (mode {:o})",
            mode.as_raw_mode() & 0o777
        )));
    }
    Ok(opened)
}

/// Why something that could not be opened is no directory, for the message
/// only: each system has another error for it.
fn reason(directory: &Path) -> Option<io::Error> {
    let found = fs::symlink_metadata(directory).ok()?;
    if found.is_symlink() {
        Some(io::Error::other("it is a link"))
    } else if !found.is_dir() {
        Some(io::Error::other("it is not a directory"))
    } else {
        None
    }
}

/// Creates the directory, and any parent that is missing, for this user only.
/// Fails, also for one that exists, unless [`open_directory`] takes it.
pub(crate) fn prepare_directory(directory: &Path) -> io::Result<()> {
    // Which leaves out a separator at the end.
    let directory: PathBuf = directory.components().collect();
    // What is there already is judged by the look, not by this.
    let made = DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory);
    match open_directory(&directory, effective_user()) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(made.err().unwrap_or(error)),
        Err(error) => Err(error),
    }
}

/// What `fsync` answers for a directory on a file system that cannot do it;
/// `INVAL` is the word its manual has for that.
const CANNOT_SYNC: [Errno; 4] = [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS];

/// Creates a log, readable and writable by its owner only, in a directory that
/// [`open_directory`] takes.
pub(crate) fn create_log(path: &Path) -> io::Result<File> {
    // No test shows that this is the call of the system: it takes a power
    // failure to lose a name.
    create_log_with(path, |directory| rustix::fs::fsync(directory))
}

/// [`create_log`] with the step that makes the name durable, which a test lets
/// fail.
fn create_log_with(
    path: &Path,
    sync: impl FnOnce(&OwnedFd) -> rustix::io::Result<()>,
) -> io::Result<File> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    // It has no separator at its end, however the path was put together.
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let directory = open_directory(directory, effective_user())?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
    let file = openat(&directory, name, flags, Mode::RUSR | Mode::WUSR)?;
    // The records are synced with the file, its name with the directory. Not every
    // file system can do that, and a log on one that cannot is better than none.
    // Any other failure says that the name may not last, and with it the log. The
    // file, empty, then stays: to remove it by its name could hit another one.
    match sync(&directory) {
        Err(error) if !CANNOT_SYNC.contains(&error) => Err(error.into()),
        _ => Ok(file.into()),
    }
}

/// Opens a log to read: a regular file of this user's, and no link to one.
pub(crate) fn open_log(path: &Path) -> io::Result<File> {
    open_log_of(path, effective_user())
}

fn open_log_of(path: &Path, user: u32) -> io::Result<File> {
    // `NONBLOCK`: a pipe with this name would otherwise be waited for. It changes
    // nothing for a regular file.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(open(path, flags, Mode::empty())?);
    let found = file.metadata()?;
    if !found.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    belongs_to(found.uid(), user)?;
    Ok(file)
}

/// Fails unless `path` still names the open `file`. Nothing keeps a Unix file
/// in its place: it can be removed or replaced while it is open, and what is
/// appended to it then is never found. A link at `path` is another file.
pub(crate) fn still_named(file: &File, path: &Path) -> io::Result<()> {
    let open = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    if open.dev() == named.dev() && open.ino() == named.ino() {
        Ok(())
    } else {
        Err(io::Error::other(
            "another file has the name of the audit log",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    fn mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A directory of this user's, closed to others, in one that is removed.
    fn private() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().join("audit");
        fs::create_dir(&directory).unwrap();
        mode(&directory, 0o700);
        (temp, directory)
    }

    /// What is said of `directory` when it is made ready, and again when a log
    /// is made in it, which is what counts: it can change in between.
    fn refused(directory: &Path) -> String {
        let said = prepare_directory(directory).unwrap_err().to_string();
        let log = create_log(&directory.join("log")).unwrap_err();
        assert_eq!(log.to_string(), said);
        assert!(!directory.join("log").exists());
        said
    }

    #[test]
    fn an_audit_directory_others_can_write_in_is_refused_for_a_user_too() {
        let (_temp, directory) = private();
        for open in [0o720, 0o702, 0o775, 0o777, 0o1777] {
            mode(&directory, open);
            let shown = format!("(mode {:o})", open & 0o777);
            let said = refused(&directory);
            assert_eq!(said, format!("others can write in it {shown}"));
        }
    }

    #[test]
    fn the_name_of_a_log_is_made_durable_where_that_can_be_done() {
        let (_temp, directory) = private();
        let looked_at = fs::metadata(&directory).unwrap().ino();
        let made = |name: &str, answer: rustix::io::Result<()>| {
            let mut synced = None;
            let log = create_log_with(&directory.join(name), |open| {
                synced = Some(rustix::fs::fstat(open).unwrap().st_ino);
                answer
            });
            assert_eq!(synced, Some(looked_at), "not the directory of the log");
            log.map(drop)
        };
        made("synced", Ok(())).unwrap();
        for (name, lacking) in [
            ("a", Errno::INVAL),
            ("b", Errno::NOTSUP),
            ("c", Errno::OPNOTSUPP),
            ("d", Errno::NOSYS),
        ] {
            made(name, Err(lacking)).unwrap();
        }
        for (name, broken) in [("e", Errno::IO), ("f", Errno::NOSPC), ("g", Errno::ROFS)] {
            let error = made(name, Err(broken)).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(broken.raw_os_error()));
        }
    }

    /// Another user cannot be had in a test, so the look is asked for one.
    #[test]
    fn one_of_another_owner_or_a_link_is_refused() {
        let (temp, directory) = private();
        let me = effective_user();
        let said = open_directory(&directory, me + 1).unwrap_err().to_string();
        let owner = format!(
            "it belongs to user {me}, and this program runs as user {}",
            me + 1
        );
        assert_eq!(said, owner);

        let link = temp.path().join("link");
        symlink(&directory, &link).unwrap();
        assert_eq!(refused(&link), "it is a link");
        // With a separator the system itself would follow it.
        for followed in ["link/", "link//", "link/."] {
            assert_eq!(refused(&temp.path().join(followed)), "it is a link");
            let log = format!("{}/{followed}/log", temp.path().display());
            assert!(create_log(Path::new(&log)).is_err(), "{log}");
        }
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);

        let dangling = temp.path().join("dangling");
        symlink(temp.path().join("nothing"), &dangling).unwrap();
        assert_eq!(refused(&dangling), "it is a link");
        assert_eq!(refused(&temp.path().join("dangling/")), "it is a link");
        assert!(!temp.path().join("nothing").exists());

        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        assert_eq!(refused(&file), "it is not a directory");
    }

    #[test]
    fn a_private_one_is_used() {
        let (temp, directory) = private();
        // Others may read: the log in it is closed to them all the same.
        for readable in [0o700, 0o750, 0o755] {
            mode(&directory, readable);
            prepare_directory(&directory).unwrap();
            let log = directory.join(format!("{readable:o}"));
            let made = create_log(&log).unwrap().metadata().unwrap();
            assert_eq!(made.mode() & 0o777, 0o600);
            assert_eq!(made.ino(), fs::metadata(&log).unwrap().ino());
        }
        // One that is missing is made, with what is above it.
        let missing = temp.path().join("state/reachshell/audit");
        prepare_directory(&missing).unwrap();
        for made in missing.ancestors().take(3) {
            let made = fs::metadata(made).unwrap();
            assert_eq!(made.mode() & 0o777, 0o700);
        }
        create_log(&missing.join("log")).unwrap();
    }

    /// The reason is that of the step that failed, not that nothing is there.
    #[test]
    fn one_that_cannot_be_made_is_refused_with_the_reason() {
        let (temp, _) = private();
        fs::write(temp.path().join("file"), "").unwrap();
        let below = prepare_directory(&temp.path().join("file/audit")).unwrap_err();
        assert_eq!(below.kind(), io::ErrorKind::NotADirectory);
        if effective_user() != 0 {
            let error = prepare_directory(Path::new("/reachshell-test/audit")).unwrap_err();
            assert_ne!(error.kind(), io::ErrorKind::NotFound, "{error}");
        }
    }

    /// A path that is only a name is in the working directory. The file taken for
    /// it is there, so that none is made in the source of this crate.
    #[test]
    fn a_name_alone_is_looked_for_in_the_working_directory() {
        let error = create_log(Path::new("Cargo.toml")).expect_err("it is there");
        // Whatever is wrong with that directory, it is there.
        assert_ne!(error.kind(), io::ErrorKind::NotFound, "{error}");
    }

    /// Whoever can write above the directory of the logs could put any of these in
    /// the place of one.
    #[test]
    fn only_a_regular_file_of_this_user_is_opened_to_be_read() {
        let (temp, directory) = private();
        let log = directory.join("log");
        drop(create_log(&log).unwrap());
        open_log(&log).unwrap();

        let me = effective_user();
        let said = open_log_of(&log, me + 1).unwrap_err().to_string();
        let owner = format!(
            "it belongs to user {me}, and this program runs as user {}",
            me + 1
        );
        assert_eq!(said, owner);

        let link = temp.path().join("link");
        symlink(&log, &link).unwrap();
        let followed = open_log(&link).unwrap_err();
        assert_eq!(followed.raw_os_error(), Some(Errno::LOOP.raw_os_error()));

        // Nobody writes to this one, and it must not be waited for.
        let pipe = temp.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let said = open_log(&pipe).map(drop).map_err(|error| error.to_string());
            let _ = tell.send(said);
        });
        let patience = std::time::Duration::from_secs(60);
        let not_regular = Err("it is not a regular file".to_owned());
        assert_eq!(told.recv_timeout(patience).expect("it waits"), not_regular);

        let said = open_log(&directory).unwrap_err().to_string();
        assert_eq!(said, "it is not a regular file");
    }
}
