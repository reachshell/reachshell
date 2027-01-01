//! "Set up command line": the `reachshell` that came with the app, put where the
//! person's terminal finds it, and taken away again. Nothing here asks the person.
//! That is done, with the paths, before any of it is called.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use reach_app::{CommandLine, Removed, SetUp};
use tempfile::{NamedTempFile, PersistError};

use crate::platform::{self, UserKey};

/// The two places, looked up once: so what is done is what the person was shown.
pub(crate) struct Places {
    /// None if the app may not touch them, or the system does not say where this user's
    /// files are.
    places: Option<(PathBuf, PathBuf)>,
    /// Whether something was at the target at the last look, which is what the person
    /// was told.
    is_known: bool,
    /// Where the search path of this user is.
    key: UserKey,
}

impl Places {
    /// None at all for an app that runs elevated: it would write with rights that this
    /// does not need, for a user that need not be the one at the computer.
    pub(crate) fn of(app_dir: Option<&Path>, elevated: bool) -> Self {
        let app_dir = app_dir.filter(|_| !elevated);
        let shipped = app_dir.map(platform::shipped_program);
        Self {
            places: shipped.zip(platform::command_line_target()),
            is_known: false,
            key: UserKey::ENVIRONMENT,
        }
    }

    /// For the tests.
    #[cfg(test)]
    pub(crate) fn nowhere() -> Self {
        Self::of(None, false)
    }

    /// These, with a search path of the test's own.
    #[cfg(test)]
    pub(crate) fn of_a_test(shipped: PathBuf, target: PathBuf, key: UserKey) -> Self {
        Self {
            places: Some((shipped, target)),
            is_known: false,
            key,
        }
    }

    /// What there is now. It reads no file, for it runs before there is a window.
    pub(crate) fn look(&mut self) -> CommandLine {
        let Some((shipped, target)) = &self.places else {
            return CommandLine::Elevated;
        };
        if !shipped.is_file() {
            return CommandLine::NotShipped;
        }
        let there = target.symlink_metadata().ok();
        let there = there.filter(|_| !is_itself(shipped, target));
        self.is_known = there.is_some();
        let length = |file: std::fs::Metadata| file.is_file().then_some(file.len());
        let ours = shipped.metadata().ok().and_then(length);
        let is_set_up = there.and_then(length).is_some_and(|it| Some(it) == ours);
        let is_found = || {
            let folder = target.parent();
            folder.is_some_and(|folder| platform::is_in_search_path(self.key, folder))
        };
        CommandLine::offered(shipped, target, self.is_known, is_set_up || is_found())
    }

    /// The copy, and then the search path, of which it is known by then that it can be
    /// changed: else nothing is written. If the system refuses it all the same, the copy
    /// is there, and this can be done again.
    pub(crate) fn set_up(&self) -> io::Result<SetUp> {
        let (shipped, target) = self.allowed()?;
        let folder = folder_of(target)?;
        platform::can_add_to_search_path(self.key, folder)?;
        let done = set_up(shipped, target, self.is_known)?;
        if done != SetUp::FileCame {
            platform::add_to_search_path(self.key, folder)?;
        }
        Ok(done)
    }

    /// The file, and then the entry. Where it cannot be told whether there is an entry,
    /// the file stays too.
    pub(crate) fn remove(&self, although_other: bool) -> io::Result<Removed> {
        let (shipped, target) = self.allowed()?;
        let folder = folder_of(target)?;
        platform::can_take_from_search_path(self.key, folder)?;
        let removed = remove(shipped, target, although_other)?;
        if removed == Removed::Gone {
            platform::take_from_search_path(self.key, folder)?;
        }
        Ok(removed)
    }

    fn allowed(&self) -> io::Result<(&Path, &Path)> {
        let places = self.places.as_ref();
        places
            .map(|(shipped, target)| (shipped.as_path(), target.as_path()))
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }
}

fn folder_of(target: &Path) -> io::Result<&Path> {
    target
        .parent()
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// Copies the program to its place. It is written beside that under another name and
/// renamed onto it when it is whole: so what was there is there until then, and a link
/// is replaced and not followed.
///
/// Only the content goes with it: not the mark of a download, nor rights or owner.
///
/// Unless `may_replace`, which is what the person was told, what is there stays, even if
/// it came a moment ago: the system looks and renames in one step.
pub(crate) fn set_up(shipped: &Path, target: &Path, may_replace: bool) -> io::Result<SetUp> {
    let mut from = program_at(shipped)?;
    if is_itself(shipped, target) {
        return Ok(SetUp::WasThere);
    }
    let folder = folder_of(target)?;
    platform::create_private_dir(folder)?;
    // A new file, for this user alone, and gone again if anything fails.
    let mut copy = tempfile::Builder::new()
        .prefix(".reachshell-")
        .tempfile_in(folder)?;
    io::copy(&mut from, &mut copy)?;
    platform::make_program(copy.as_file())?;
    copy.as_file().sync_all()?;
    if may_replace {
        copy.persist(target)?;
        return Ok(SetUp::Done);
    }
    place_new(copy, target, |copy, target| {
        copy.persist_noclobber(target).map(drop)
    })
}

/// Gives the copy its name, which nothing may have yet. `rename` is the system's way to
/// do that in one step.
fn place_new(
    copy: NamedTempFile,
    target: &Path,
    rename: impl FnOnce(NamedTempFile, &Path) -> Result<(), PersistError>,
) -> io::Result<SetUp> {
    let named = match rename(copy, target) {
        // A file system of macOS can lack it, and a second name for the file does not
        // replace anything either. The first one goes with `file`.
        Err(PersistError { error, file }) if error.kind() == io::ErrorKind::Unsupported => {
            std::fs::hard_link(file.path(), target)
        }
        named => named.map_err(|refused| refused.error),
    };
    match named {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(SetUp::FileCame),
        named => named.map(|()| SetUp::Done),
    }
}

/// Removes what is at the target, if it is the program that came with the app or the
/// person has said so of whatever it is. Never more than one file: of a link, the link.
pub(crate) fn remove(shipped: &Path, target: &Path, although_other: bool) -> io::Result<Removed> {
    let there = match target.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Removed::Gone),
        there => there?,
    };
    if is_itself(shipped, target) {
        // There is no second one to go on with.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if !although_other && !(there.is_file() && is_same(shipped, target)?) {
        return Ok(Removed::OtherContent);
    }
    std::fs::remove_file(target)?;
    Ok(Removed::Gone)
}

/// A regular file, or a link to one: how the app was installed is not its concern.
fn program_at(path: &Path) -> io::Result<File> {
    // Before it is opened, which would wait for the other end of a pipe.
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

/// Whether the two are one name in one folder: the app was unpacked there.
fn is_itself(shipped: &Path, target: &Path) -> bool {
    let place = |path: &Path| {
        let folder = path.parent()?.canonicalize().ok()?;
        Some(folder.join(path.file_name()?))
    };
    place(shipped).is_some_and(|one| place(target) == Some(one))
}

/// Whether the two files have the same content.
fn is_same(one: &Path, other: &Path) -> io::Result<bool> {
    let (one, other) = (program_at(one)?, program_at(other)?);
    if one.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut one, mut other) = (BufReader::new(one), BufReader::new(other));
    loop {
        let (left, right) = (one.fill_buf()?, other.fill_buf()?);
        let length = left.len().min(right.len());
        if length == 0 {
            return Ok(left.is_empty() && right.is_empty());
        }
        if left.get(..length) != right.get(..length) {
            return Ok(false);
        }
        one.consume(length);
        other.consume(length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::testing::OwnKey;

    struct Rig {
        places: Places,
        shipped: PathBuf,
        target: PathBuf,
        key: OwnKey,
        _all: tempfile::TempDir,
    }

    /// An app with the program beside it, for which nothing was set up.
    fn rig(name: &str) -> Rig {
        let all = tempfile::tempdir().unwrap();
        // As the system names it, or Windows gives a short form of it.
        let root = all.path().to_owned();
        let (shipped, target) = (root.join("reachshell"), root.join("bin").join("reachshell"));
        std::fs::write(&shipped, "ours").unwrap();
        let key = OwnKey::new(name);
        Rig {
            places: Places::of_a_test(shipped.clone(), target.clone(), key.0),
            shipped,
            target,
            key,
            _all: all,
        }
    }

    /// Whether something would be replaced, and whether it is set up.
    fn look(places: &mut Places) -> (bool, bool) {
        match places.look() {
            CommandLine::Offered {
                replaces,
                set_up_already,
                ..
            } => (replaces, set_up_already),
            other => panic!("not offered: {other:?}"),
        }
    }

    #[test]
    fn a_look_says_what_is_there() {
        let mut rig = rig("look");
        assert_eq!(look(&mut rig.places), (false, false));
        rig.places.set_up().unwrap();
        assert_eq!(look(&mut rig.places), (true, true));
        assert_eq!(rig.places.remove(false).unwrap(), Removed::Gone);
        assert_eq!(look(&mut rig.places), (false, false));
        std::fs::write(&rig.target, "another").unwrap();
        assert_eq!(look(&mut rig.places), (true, false));
        std::fs::remove_file(&rig.shipped).unwrap();
        assert!(matches!(rig.places.look(), CommandLine::NotShipped));
    }

    /// An entry that stayed when somebody deleted the copy can be taken out still.
    #[test]
    fn what_is_left_in_the_search_path_can_be_removed() {
        let mut rig = rig("entry");
        rig.places.set_up().unwrap();
        std::fs::remove_file(&rig.target).unwrap();
        // Only Windows has an entry of the app's.
        assert_eq!(look(&mut rig.places), (false, cfg!(windows)));
        let folder = rig.target.parent().unwrap();
        assert_eq!(rig.places.remove(false).unwrap(), Removed::Gone);
        assert!(!platform::is_in_search_path(rig.key.0, folder));
        assert_eq!(look(&mut rig.places), (false, false));
    }

    /// The panel said nothing of a file there. It came since.
    #[test]
    fn what_the_person_was_not_told_of_is_not_replaced() {
        let mut rig = rig("told");
        assert_eq!(look(&mut rig.places), (false, false));
        std::fs::create_dir(rig.target.parent().unwrap()).unwrap();
        std::fs::write(&rig.target, "another").unwrap();
        assert_eq!(rig.places.set_up().unwrap(), SetUp::FileCame);
        assert_eq!(std::fs::read_to_string(&rig.target).unwrap(), "another");
        let folder = rig.target.parent().unwrap();
        assert_eq!(folder.read_dir().unwrap().count(), 1, "the copy is left");
        assert!(!platform::is_in_search_path(rig.key.0, folder));
        // The next panel says so, and then it may be.
        assert_eq!(look(&mut rig.places), (true, false));
        rig.places.set_up().unwrap();
        assert_eq!(std::fs::read_to_string(&rig.target).unwrap(), "ours");
    }

    /// A disk image or a share of macOS can be such a one.
    #[test]
    fn where_nothing_is_renamed_without_replacing_the_copy_gets_there_all_the_same() {
        let rig = rig("link");
        let folder = rig.target.parent().unwrap();
        std::fs::create_dir(folder).unwrap();
        let set_up = || {
            let copy = NamedTempFile::new_in(folder).unwrap();
            std::fs::write(copy.path(), "ours").unwrap();
            place_new(copy, &rig.target, |file, _| {
                // As macOS says it.
                #[cfg(target_os = "macos")]
                let error = io::Error::from_raw_os_error(libc::ENOTSUP);
                #[cfg(not(target_os = "macos"))]
                let error = io::ErrorKind::Unsupported.into();
                Err(PersistError { error, file })
            })
        };
        let there = || std::fs::read_to_string(&rig.target).unwrap();
        let files = || folder.read_dir().unwrap().count();
        assert_eq!(set_up().unwrap(), SetUp::Done);
        assert_eq!((there(), files()), ("ours".to_owned(), 1));
        // What came since stays, here too.
        std::fs::write(&rig.target, "another").unwrap();
        assert_eq!(set_up().unwrap(), SetUp::FileCame);
        assert_eq!((there(), files()), ("another".to_owned(), 1));
    }

    /// That it fails, and has made neither the copy nor the folder for it.
    #[cfg(windows)]
    fn leaves_nothing(rig: &Rig, folder: &Path) {
        let (shipped, target) = (rig.shipped.clone(), folder.join("reachshell"));
        let places = Places::of_a_test(shipped, target, rig.key.0);
        let told = places.set_up();
        assert!(!folder.exists(), "{}: {told:?}", folder.display());
        told.unwrap_err();
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_that_no_entry_can_name_gets_no_copy() {
        let rig = rig("nocopy");
        for odd in ["50% of it", "a;b"] {
            leaves_nothing(&rig, &rig.shipped.parent().unwrap().join(odd));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_search_path_that_is_no_text_leaves_no_copy() {
        let rig = rig("notext");
        rig.key.has_no_text();
        leaves_nothing(&rig, rig.target.parent().unwrap());
    }

    /// It can be read, and is as long as it may be: there is no room for the entry.
    #[cfg(windows)]
    #[test]
    fn a_search_path_without_room_leaves_no_copy() {
        let rig = rig("noroom");
        rig.key.has_no_room();
        assert!(
            platform::can_take_from_search_path(rig.key.0, rig.target.parent().unwrap()).is_ok()
        );
        leaves_nothing(&rig, rig.target.parent().unwrap());
    }

    /// There can be no entry for it, so there is none to take out.
    #[cfg(windows)]
    #[test]
    fn a_copy_in_a_folder_that_no_entry_can_name_is_removed() {
        let rig = rig("noentry");
        for odd in ["50% of it", "a;b"] {
            let folder = rig.shipped.parent().unwrap().join(odd);
            let target = folder.join("reachshell");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(&target, "ours").unwrap();
            let places = Places::of_a_test(rig.shipped.clone(), target.clone(), rig.key.0);
            assert_eq!(places.remove(false).unwrap(), Removed::Gone);
            assert!(!target.exists());
        }
    }

    /// Whether there is an entry cannot be told. So "could not be removed" is true.
    #[cfg(windows)]
    #[test]
    fn a_search_path_that_cannot_be_read_keeps_the_copy() {
        let rig = rig("unread");
        rig.places.set_up().unwrap();
        rig.key.has_no_text();
        for although_other in [false, true] {
            rig.places.remove(although_other).unwrap_err();
            assert!(rig.target.exists());
        }
    }

    /// Not even if the model let it through.
    #[test]
    fn an_elevated_app_has_no_places() {
        let here = std::env::current_exe().unwrap();
        let mut places = Places::of(here.parent(), true);
        assert!(matches!(places.look(), CommandLine::Elevated));
        for refused in [places.set_up().err(), places.remove(true).err()] {
            let kind = refused.map(|error| error.kind());
            assert_eq!(kind, Some(io::ErrorKind::PermissionDenied));
        }
    }

    /// The app was unpacked where the copy would go.
    #[test]
    fn an_app_that_is_at_the_target_has_nothing_to_copy_or_remove() {
        let rig = rig("itself");
        let mut places = Places::of_a_test(rig.shipped.clone(), rig.shipped.clone(), rig.key.0);
        assert_eq!(look(&mut places), (false, false));
        assert_eq!(places.set_up().unwrap(), SetUp::WasThere);
        let folder = rig.shipped.parent().unwrap();
        let is_found = platform::is_in_search_path(rig.key.0, folder);
        assert_eq!(is_found, cfg!(windows), "its folder");
        assert_eq!(std::fs::read_to_string(&rig.shipped).unwrap(), "ours");
    }
}
