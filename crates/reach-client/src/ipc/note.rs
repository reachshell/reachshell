//! The note a session process leaves when it ends for another reason than
//! `disconnect`: the next command that names the session says why it is over.
//!
//! A note is the file `<name>.ended` in the directory of the sessions (on
//! Windows, where that is no directory, in the one the caller names). What it
//! holds was written by this program, but anything that runs as the user could
//! have written it: it is read with a bound and strictly, and whoever shows it
//! treats it as foreign text.
//!
//! [`take_note`](LocalSockets::take_note) tells a note once.
//! [`read_note`](LocalSockets::read_note) reads it and changes nothing.
//!
//! A session of the same name can end, and leave its note, at any moment. So a
//! note is never removed under its name: whoever takes it, throws away what is
//! none or clears an old one first renames it to a name nobody else uses, and
//! what it then holds is the file it removes. If that turns out to be a note
//! which is not the one it meant, it is put back.
//!
//! What is no file is removed only if that takes nothing else with it: an empty
//! directory, and on Windows a junction or a link to a directory, never what it
//! leads to. A directory that holds something keeps its name, and no note can be
//! left there: [`in_place_of_note`](LocalSockets::in_place_of_note) says so.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use data_encoding::HEXLOWER;
use reach_proto::limits::MAX_ENDED_NOTE_LEN;
use serde::{Deserialize, Serialize};

use super::frame::ErrorKind;
use super::{IpcError, LocalSockets, validate_name};
use crate::entropy::random;
use crate::platform;

const SUFFIX: &str = ".ended";
/// How the name of the file a note is written in begins and ends. No socket,
/// lock or note is named so.
const BESIDE_PREFIX: &str = ".note-";
const BESIDE_SUFFIX: &str = ".ended-tmp";
/// How often a note is moved into place, and the pause in between: what has the
/// old one open and lets nobody replace it is waited for, for less than half a
/// second.
const MOVES: u32 = 10;
const BETWEEN_MOVES: Duration = Duration::from_millis(50);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    kind: ErrorKind,
    message: String,
}

impl Note {
    fn text(&self) -> io::Result<Vec<u8>> {
        let mut text = serde_json::to_vec(self)?;
        text.push(b'\n');
        Ok(text)
    }
}

impl LocalSockets {
    /// Writes the note of the session `name`, over an older one, readable by
    /// its owner only. A link in its place is replaced, not followed. An older one
    /// that is open is replaced too, and whoever reads it goes on with it; where
    /// that is refused, it is tried again for less than half a second.
    ///
    /// Blocking file I/O, as the others here are.
    ///
    /// # Errors
    ///
    /// If `name` is no session name, the directory is not private or the file
    /// cannot be written.
    pub fn leave_note(&self, name: &str, kind: ErrorKind, message: &str) -> io::Result<()> {
        #[cfg(test)]
        if let Some(hook) = &self.note_hook {
            hook.run(true);
        }
        let (directory, path) = self.note_path(name, true).map_err(io::Error::other)?;
        let note = Note {
            kind,
            message: message.to_owned(),
        };
        let text = note.text()?;
        // Written beside and moved into place: it is never there half written.
        // A temporary file is its owner's only from the start.
        let mut file = beside(&directory)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        // An open handle would count as somebody who has the new note open.
        let (file, written) = file.keep().map_err(|failed| failed.error)?;
        drop(file);
        // Over an old note that is open to be read, too. `persist` is refused there
        // on Windows; `rename` then asks for the replacement that is not.
        let moved = move_into_place(
            || fs::rename(&written, &path),
            platform::is_held_open,
            || std::thread::sleep(BETWEEN_MOVES),
        );
        if moved.is_err() {
            let _ = fs::remove_file(&written);
        }
        moved
    }

    /// The note of the session `name`, which is then gone. Of several that ask
    /// at once, one gets it. A file that is no note is removed and counts as
    /// none.
    pub fn take_note(&self, name: &str) -> Option<(ErrorKind, String)> {
        #[cfg(test)]
        if let Some(hook) = &self.note_hook {
            hook.run(false);
        }
        let (directory, path) = self.note_path(name, false).ok()?;
        let note = take(&directory, &path, read)?;
        Some((note.kind, note.message))
    }

    /// The note of the session `name`, read by the same checks as
    /// [`take_note`](Self::take_note) reads it. Nothing is removed or renamed, so
    /// whoever asks next finds it too; what is no note counts as none and stays as
    /// well.
    ///
    /// The text is foreign, as that of every note.
    pub fn read_note(&self, name: &str) -> Option<(ErrorKind, String)> {
        let (_, path) = self.note_path(name, false).ok()?;
        let note = read(&path).ok()?;
        Some((note.kind, note.message))
    }

    /// The notes that are there, sorted by name. They stay; what is no note is
    /// removed.
    pub fn notes(&self) -> Vec<(String, ErrorKind, String)> {
        let mut notes: Vec<_> = self
            .files()
            .filter_map(|(file, path)| {
                let name = note_name(&file)?;
                let directory = path.parent()?;
                let note = read_or_discard(directory, &path, read)?;
                Some((name.to_owned(), note.kind, note.message))
            })
            .collect();
        notes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        notes
    }

    /// What stands where the note of the session `name` would go and is not
    /// removed, with the reason: a directory that is not empty. While it is there
    /// that session can leave no note.
    pub fn in_place_of_note(&self, name: &str) -> Option<(PathBuf, io::Error)> {
        let (_, path) = self.note_path(name, false).ok()?;
        if !fs::symlink_metadata(&path).ok()?.is_dir() {
            return None;
        }
        let why = fs::remove_dir(&path).err()?;
        Some((path, why))
    }

    /// Removes the notes written longer than `older_than` ago, and the files
    /// that old which a process left that was killed while it wrote one.
    pub fn clear_old_notes(&self, older_than: Duration) {
        self.clear_old(older_than, |_| ());
    }

    /// [`clear_old_notes`](Self::clear_old_notes), with `looked` called for
    /// each note that is found old, before anything is done to it.
    fn clear_old(&self, older_than: Duration, looked: impl Fn(&Path)) {
        for (file, path) in self.files() {
            // Of the file itself, never of what a link leads to.
            let Ok(found) = fs::symlink_metadata(&path) else {
                continue;
            };
            let beside = file.starts_with(BESIDE_PREFIX) && file.ends_with(BESIDE_SUFFIX);
            let old = |found: &fs::Metadata| {
                let age = found.modified().ok().and_then(|at| at.elapsed().ok());
                age.is_some_and(|age| age > older_than)
            };
            if !old(&found) {
                continue;
            }
            if beside {
                // Nobody else gives a file this name.
                let _ = if found.is_file() {
                    fs::remove_file(path)
                } else {
                    // Of a link on Unix this removes nothing.
                    fs::remove_dir(path)
                };
            } else if note_name(&file).is_some() {
                looked(&path);
                let Some(directory) = path.parent() else {
                    continue;
                };
                // The name may hold a newer note than the one that was looked at.
                if let Ok(claimed) = Claimed::take(directory, &path)
                    && fs::symlink_metadata(&claimed.path).is_ok_and(|found| !old(&found))
                {
                    claimed.put_back();
                }
            }
        }
    }

    /// The directory of the notes and in it the file of `name`, which is
    /// checked first: it becomes part of the path.
    fn note_path(&self, name: &str, make: bool) -> Result<(PathBuf, PathBuf), IpcError> {
        validate_name(name)?;
        let directory = self.place.note_dir(make)?;
        let path = directory.join(format!("{name}{SUFFIX}"));
        Ok((directory, path))
    }

    /// The name and the path of everything in the directory of the notes.
    fn files(&self) -> impl Iterator<Item = (String, PathBuf)> {
        let directory = self.place.note_dir(false).ok();
        let entries = directory.and_then(|directory| fs::read_dir(directory).ok());
        entries.into_iter().flatten().filter_map(|entry| {
            let entry = entry.ok()?;
            Some((entry.file_name().into_string().ok()?, entry.path()))
        })
    }
}

/// The session whose note a file of this name is.
fn note_name(file: &str) -> Option<&str> {
    let name = file.strip_suffix(SUFFIX)?;
    validate_name(name).ok()?;
    Some(name)
}

/// The file a note is written in before it takes its name.
fn beside(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(BESIDE_PREFIX)
        .suffix(BESIDE_SUFFIX)
        .tempfile_in(directory)
}

/// Moves, and again after a pause if the refusal is one that `can_pass`. The last
/// refusal is what is returned.
fn move_into_place(
    mut moves: impl FnMut() -> io::Result<()>,
    can_pass: impl Fn(&io::Error) -> bool,
    mut pause: impl FnMut(),
) -> io::Result<()> {
    for _ in 1..MOVES {
        match moves() {
            Err(error) if can_pass(&error) => pause(),
            done => return done,
        }
    }
    moves()
}

/// The note at `path`, read by `reader`, which is then gone.
fn take(
    directory: &Path,
    path: &Path,
    reader: impl FnOnce(&Path) -> io::Result<Note>,
) -> Option<Note> {
    let claimed = Claimed::take(directory, path).ok()?;
    // Note or not, it goes with `claimed`: it has its name no more, so it is
    // told once.
    reader(&claimed.path).ok()
}

/// A file that was taken out of the name of a note, under a name nobody else
/// uses. It is removed when this is dropped. One that a killed process leaves is
/// named like a file a note is written in, and cleared like one.
struct Claimed {
    path: PathBuf,
    /// The name it had.
    was: PathBuf,
}

impl Claimed {
    /// Takes what is at `path`, whatever it is but a directory, without following
    /// a link.
    ///
    /// A directory is removed at once, if it is empty, and otherwise left alone:
    /// it could not be given its name back, because on Windows a directory that
    /// is renamed replaces a file.
    fn take(directory: &Path, path: &Path) -> io::Result<Self> {
        let found = fs::symlink_metadata(path)?;
        if !found.is_file() {
            match fs::remove_dir(path) {
                // Also a junction or a link to a directory on Windows. No test
                // tells this from going on, which finds nothing under the name
                // and says the same: it saves the steps in between.
                Ok(()) => return Err(io::ErrorKind::NotFound.into()),
                Err(error) if found.is_dir() => return Err(error),
                // A link on Unix, a pipe: taken and removed like a file.
                Err(_) => {}
            }
        }
        let random = random::<16>().map_err(|_| io::Error::other("no randomness"))?;
        let name = format!(
            "{BESIDE_PREFIX}{}{BESIDE_SUFFIX}",
            HEXLOWER.encode(random.as_slice())
        );
        let claimed = directory.join(name);
        fs::rename(path, &claimed)?;
        Ok(Self {
            path: claimed,
            was: path.to_owned(),
        })
    }

    /// Gives the file its name again, unless that has been taken since: then the
    /// newer one stays and this one goes.
    fn put_back(self) {
        self.put_back_with(|from, to| fs::hard_link(from, to));
    }

    /// [`put_back`](Self::put_back) with the step that gives a second name only
    /// where nothing has it, which a test lets fail.
    fn put_back_with(self, link: impl FnOnce(&Path, &Path) -> io::Result<()>) {
        match link(&self.path, &self.was) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            // A file system on which a file has only one name.
            Err(_) => {
                // Nobody is left to tell if it cannot be written.
                let _ = self.write_again();
            }
        }
    }

    /// Writes the note into a new file under its old name, if nothing has that.
    /// For a moment the file is there without all of its text. Whoever reads it
    /// just then and again after it took it, both before the text is whole, throws
    /// it away as no note: this note is then lost, never a newer one. Closing that
    /// takes a name given only if it is free, which is the link that has failed
    /// here; every other way could replace a newer note.
    fn write_again(&self) -> io::Result<()> {
        let note = read(&self.path)?;
        let (Some(directory), Some(name)) = (self.was.parent(), self.was.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        // Exactly this name; removed again if the text cannot be written.
        let mut file = tempfile::Builder::new()
            .prefix(name)
            .rand_bytes(0)
            .tempfile_in(directory)?;
        file.write_all(&note.text()?)?;
        file.as_file().sync_all()?;
        file.keep().map_err(|failed| failed.error)?;
        Ok(())
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The note that `reader` finds at `path`, which stays there. What is there
/// and is no note is removed; where nothing was, nothing is.
fn read_or_discard(
    directory: &Path,
    path: &Path,
    reader: impl FnOnce(&Path) -> io::Result<Note>,
) -> Option<Note> {
    match reader(path) {
        Ok(note) => Some(note),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => {
            // The name may hold a note by now.
            let claimed = Claimed::take(directory, path).ok()?;
            if read(&claimed.path).is_ok() {
                claimed.put_back();
            }
            None
        }
    }
}

/// The note in the file at `path`: a regular file of this user, no link to
/// one, of at most [`MAX_ENDED_NOTE_LEN`] bytes.
fn read(path: &Path) -> io::Result<Note> {
    let file = platform::open_own_file(path)?;
    let mut text = Vec::new();
    // One byte more than a note has, to see that there is more.
    let most = (MAX_ENDED_NOTE_LEN as u64).saturating_add(1);
    file.take(most).read_to_end(&mut text)?;
    parse(&text)
}

fn parse(text: &[u8]) -> io::Result<Note> {
    if text.len() > MAX_ENDED_NOTE_LEN {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(text)?)
}

/// What a file with this content says, if it is a note. For the fuzz target.
#[doc(hidden)]
pub fn parse_note(text: &[u8]) -> Option<(ErrorKind, String)> {
    parse(text).ok().map(|note| (note.kind, note.message))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::SystemTime;

    use super::*;

    /// Another process took the note and a new one was renamed into place,
    /// between the look that found nothing and what follows it.
    #[test]
    fn a_note_that_was_not_there_to_read_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("one.ended");
        fs::write(&path, "the new one").unwrap();
        let found = read_or_discard(dir.path(), &path, |_| Err(io::ErrorKind::NotFound.into()));
        assert!(found.is_none());
        assert!(path.exists());
    }

    fn left(sockets: &LocalSockets, message: &str) -> (PathBuf, PathBuf) {
        sockets.leave_note("one", ErrorKind::Lost, message).unwrap();
        sockets.note_path("one", false).unwrap()
    }

    fn taken(sockets: &LocalSockets) -> Option<String> {
        sockets.take_note("one").map(|(_, message)| message)
    }

    /// A session of the same name ended between the reading of the last one's
    /// note and its removal.
    #[test]
    fn a_note_that_arrives_while_the_last_one_is_read_stays() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        let found = take(&directory, &path, |at| {
            let note = read(at);
            left(&sockets, "new");
            note
        });
        assert_eq!(found.map(|note| note.message).as_deref(), Some("old"));
        assert_eq!(taken(&sockets).as_deref(), Some("new"));
    }

    #[test]
    fn a_note_that_arrives_while_what_is_none_is_thrown_away_stays() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        fs::write(&path, "no note").unwrap();
        let found = read_or_discard(&directory, &path, |at| {
            let note = read(at);
            left(&sockets, "new");
            note
        });
        assert!(found.is_none());
        assert_eq!(taken(&sockets).as_deref(), Some("new"));
    }

    /// The app reads notes without taking them, so a session of the same name can
    /// end while it has the last one open. On Windows that could keep the new note
    /// from its name, and the reason of that end would be lost without a word.
    #[test]
    fn a_note_that_is_open_to_be_read_gives_way_to_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (_, path) = left(&sockets, "old");
        let mut reader = platform::open_own_file(&path).unwrap();
        sockets
            .leave_note("one", ErrorKind::Lost, "new")
            .expect("the reader keeps the new note out");
        let (_, message) = sockets.read_note("one").unwrap();
        assert_eq!(message, "new");
        // Who reads the old one goes on with it.
        let mut text = Vec::new();
        reader.read_to_end(&mut text).unwrap();
        assert_eq!(parse(&text).unwrap().message, "old");
    }

    /// A refusal that can pass is waited for, and not for ever: what was refused
    /// last is told. One that cannot pass is told at once.
    #[test]
    fn a_note_that_is_kept_out_for_too_long_is_told_as_an_error() {
        const _: () = assert!(BETWEEN_MOVES.as_millis() * (MOVES as u128) <= 500);
        let held = |error: &io::Error| error.kind() == io::ErrorKind::PermissionDenied;
        let (mut moves, mut pauses) = (0, 0);
        let refused = move_into_place(
            || {
                moves += 1;
                Err(io::ErrorKind::PermissionDenied.into())
            },
            held,
            || pauses += 1,
        );
        assert!(held(&refused.unwrap_err()));
        assert_eq!((moves, pauses), (10, 9));

        let (mut moves, mut pauses) = (0, 0);
        let other = move_into_place(
            || {
                moves += 1;
                Err(io::ErrorKind::NotFound.into())
            },
            held,
            || pauses += 1,
        );
        assert_eq!(other.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!((moves, pauses), (1, 0));

        let mut moves = 0;
        let moved = move_into_place(
            || {
                moves += 1;
                if moves == 3 {
                    return Ok(());
                }
                Err(io::ErrorKind::PermissionDenied.into())
            },
            held,
            || {},
        );
        assert!(moved.is_ok());
        assert_eq!(moves, 3);
    }

    /// A program that lets nobody replace what it reads, as a virus scanner can.
    #[cfg(windows)]
    #[test]
    fn a_note_that_nobody_may_replace_is_waited_for_and_then_told() {
        use std::os::windows::fs::OpenOptionsExt;

        /// `FILE_SHARE_READ` alone: neither written nor renamed nor deleted.
        const READ_ONLY: u32 = 1;
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        let hold = || {
            let mut options = fs::File::options();
            options
                .read(true)
                .share_mode(READ_ONLY)
                .open(&path)
                .unwrap()
        };

        // Longer than it is tried.
        let held = hold();
        let refused = sockets.leave_note("one", ErrorKind::Lost, "new");
        assert!(platform::is_held_open(&refused.unwrap_err()));
        assert_eq!(names(&directory), ["one.ended"]);
        drop(held);
        assert_eq!(sockets.read_note("one").unwrap().1, "old");

        // For a moment.
        let held = hold();
        let lets_go = std::thread::spawn(move || {
            std::thread::sleep(2 * BETWEEN_MOVES);
            drop(held);
        });
        left(&sockets, "new");
        lets_go.join().unwrap();
        assert_eq!(taken(&sockets).as_deref(), Some("new"));
    }

    /// What is none is still removed, and is not put back.
    #[test]
    fn what_is_no_note_is_gone_after_one_look() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        fs::write(&path, "no note").unwrap();
        assert!(read_or_discard(&directory, &path, read).is_none());
        let rest: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(rest.is_empty(), "{rest:?}");
    }

    /// Two notes arrived, one after the other, while a file was looked at.
    #[test]
    fn a_note_is_not_put_back_over_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "older");
        let claimed = Claimed::take(&directory, &path).unwrap();
        left(&sockets, "newer");
        claimed.put_back();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        assert_eq!(taken(&sockets).as_deref(), Some("newer"));
    }

    #[test]
    fn a_note_that_arrives_while_old_ones_are_cleared_stays() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (_, path) = left(&sockets, "old");
        let day = Duration::from_secs(24 * 60 * 60);
        age(&path, 2 * day);
        sockets.clear_old(day, |_| drop(left(&sockets, "new")));
        assert_eq!(taken(&sockets).as_deref(), Some("new"));
        // And an old one goes, with nothing left of it.
        let (directory, path) = left(&sockets, "old");
        age(&path, 2 * day);
        sockets.clear_old_notes(day);
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
    }

    fn age(path: &Path, by: Duration) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - by)
            .unwrap();
    }

    /// What a session process that was killed while it wrote leaves.
    #[test]
    fn an_old_file_beside_a_note_is_cleared_and_nothing_else_is() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let sockets = LocalSockets::at(&run);
        sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
        let directory = sockets.note_path("one", false).unwrap().0;
        let day = Duration::from_secs(24 * 60 * 60);
        let left = |directory: &Path| beside(directory).unwrap().keep().unwrap().1;
        let (old, fresh) = (left(&directory), left(&directory));
        age(&old, 2 * day);
        // Not of this program's making.
        let others = [".note-x", "x.ended-tmp", ".probe-x", "one.lock"].map(|name| {
            let path = directory.join(name);
            fs::write(&path, "").unwrap();
            age(&path, 2 * day);
            path
        });
        sockets.clear_old_notes(day);
        assert!(!old.exists(), "{}", old.display());
        assert!(fresh.exists());
        for path in others {
            assert!(path.exists(), "{}", path.display());
        }
    }

    /// The names in a directory, sorted.
    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort_unstable();
        names
    }

    /// Each way of looking at a note, which comes upon what is none.
    fn each_look(sockets: &LocalSockets, before: impl Fn()) {
        before();
        assert!(sockets.notes().is_empty());
        before();
        assert!(taken(sockets).is_none());
        before();
        sockets.clear_old_notes(Duration::ZERO);
    }

    /// An empty directory is thrown away like any file that is no note. One that
    /// holds something stays as it is, under its own name, where somebody can see
    /// it, and `connect` can say what is in the way.
    #[test]
    fn a_directory_named_like_a_note_goes_if_it_is_empty_and_else_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        fs::remove_file(&path).unwrap();

        each_look(&sockets, || {
            assert_eq!(names(&directory), [""; 0]);
            fs::create_dir(&path).unwrap();
        });
        assert_eq!(names(&directory), [""; 0]);
        fs::create_dir(&path).unwrap();
        assert!(sockets.in_place_of_note("one").is_none());
        assert_eq!(names(&directory), [""; 0]);

        fs::create_dir(&path).unwrap();
        fs::write(path.join("kept"), "x").unwrap();
        each_look(&sockets, || assert_eq!(names(&directory), ["one.ended"]));
        assert_eq!(names(&directory), ["one.ended"]);
        assert_eq!(fs::read(path.join("kept")).unwrap(), b"x");
        let (there, _why) = sockets.in_place_of_note("one").unwrap();
        assert_eq!(there, path);
        assert!(sockets.in_place_of_note("two").is_none());
    }

    /// What is left where a directory took the place of a note in the moment in
    /// which that was taken.
    #[test]
    fn an_old_directory_named_like_a_file_beside_a_note_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, _) = left(&sockets, "x");
        fs::create_dir(directory.join(".note-abcdef.ended-tmp")).unwrap();
        sockets.clear_old_notes(Duration::from_secs(60));
        assert_eq!(names(&directory).len(), 2);
        sockets.clear_old_notes(Duration::ZERO);
        assert_eq!(names(&directory), [""; 0]);
    }

    /// The directory of the notes is on a file system without second names for a
    /// file.
    #[test]
    fn a_note_is_put_back_also_where_a_file_has_only_one_name() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let no_links = |_: &Path, _: &Path| Err(io::ErrorKind::Unsupported.into());

        let (directory, path) = left(&sockets, "found");
        let claimed = Claimed::take(&directory, &path).unwrap();
        claimed.put_back_with(no_links);
        assert_eq!(names(&directory), ["one.ended"]);
        assert_eq!(taken(&sockets).as_deref(), Some("found"));

        // Not over one that is newer still.
        let (directory, path) = left(&sockets, "older");
        let claimed = Claimed::take(&directory, &path).unwrap();
        left(&sockets, "newer");
        claimed.put_back_with(no_links);
        assert_eq!(names(&directory), ["one.ended"]);
        assert_eq!(taken(&sockets).as_deref(), Some("newer"));

        // What is no note is not written again.
        fs::write(&path, "no note").unwrap();
        let claimed = Claimed::take(&directory, &path).unwrap();
        claimed.put_back_with(no_links);
        assert_eq!(names(&directory), [""; 0]);
    }

    /// A junction is a link that needs no privilege and is no symbolic link.
    /// One that has the name of a note is read as nothing, and nothing is read,
    /// removed or changed behind it. The junction itself is removed.
    #[cfg(windows)]
    #[test]
    fn a_junction_named_like_a_note_is_no_note_and_what_it_leads_to_stays() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let (directory, path) = left(&sockets, "old");
        fs::remove_file(&path).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("kept"), "x").unwrap();
        let junction = |at: &Path| {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([at, &elsewhere])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        };

        each_look(&sockets, || {
            assert_eq!(names(&directory), [""; 0]);
            junction(&path);
            assert!(read(&path).is_err());
            assert!(sockets.read_note("one").is_none());
            assert_eq!(names(&directory), ["one.ended"]);
        });
        junction(&directory.join(".note-abcdef.ended-tmp"));
        sockets.clear_old_notes(Duration::ZERO);
        assert_eq!(names(&directory), [""; 0]);
        assert_eq!(fs::read(elsewhere.join("kept")).unwrap(), b"x");
    }

    #[test]
    fn reading_a_note_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        assert_eq!(sockets.read_note("one"), None);
        let (directory, _) = left(&sockets, "why");
        let note = Some((ErrorKind::Lost, "why".to_owned()));
        assert_eq!(sockets.read_note("one"), note);
        assert_eq!(sockets.read_note("one"), note);
        assert_eq!(names(&directory), ["one.ended"]);
        assert_eq!(sockets.take_note("one"), note);
        assert_eq!(sockets.read_note("one"), None);
    }

    /// The same checks, and what fails them is left where it is, since whoever
    /// only reads removes nothing. That a file of another user is refused is
    /// shown beside `platform::open_own_file`: a test cannot make one.
    #[test]
    fn read_note_reads_what_take_note_reads_and_no_more() {
        let dir = tempfile::tempdir().unwrap();
        let sockets = LocalSockets::at(&dir.path().join("run"));
        let good = r#"{"kind":"lost","message":"why"}"#;
        let (directory, path) = left(&sockets, "old");
        let refused = |what: &str| {
            assert_eq!(sockets.read_note("one"), None, "{what}");
            assert_eq!(names(&directory), ["one.ended"], "{what}");
            assert_eq!(taken(&sockets), None, "{what}");
        };

        // The longest that is read, and one byte more.
        fs::write(&path, format!("{good:<MAX_ENDED_NOTE_LEN$}")).unwrap();
        let note = Some((ErrorKind::Lost, "why".to_owned()));
        assert_eq!(sockets.read_note("one"), note);
        fs::write(
            &path,
            format!("{good:<width$}", width = MAX_ENDED_NOTE_LEN + 1),
        )
        .unwrap();
        refused("too long");

        left(&sockets, "old");
        fs::write(&path, r#"{"kind":"lost","message":"why","more":1}"#).unwrap();
        refused("an unknown field");

        fs::create_dir(&path).unwrap();
        refused("a directory");

        // A name that is none would lead out of the directory.
        left(&sockets, "old");
        fs::copy(&path, directory.join("../outside.ended")).unwrap();
        assert_eq!(sockets.read_note("../outside"), None);

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};

            let mode = |path: &Path, mode| {
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            };
            mode(&path, 0o640);
            refused("one that others can read");

            let elsewhere = dir.path().join("elsewhere");
            fs::write(&elsewhere, good).unwrap();
            mode(&elsewhere, 0o600);
            symlink(&elsewhere, &path).unwrap();
            refused("a link");
            assert_eq!(fs::read_to_string(&elsewhere).unwrap(), good);

            left(&sockets, "old");
            mode(&directory, 0o770);
            refused("a directory that is not private");
        }
    }

    /// Only a regular file is one of these.
    #[cfg(unix)]
    #[test]
    fn a_link_that_is_named_like_a_file_beside_a_note_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        let sockets = LocalSockets::at(&run);
        sockets.leave_note("one", ErrorKind::Lost, "x").unwrap();
        let target = dir.path().join("target");
        fs::write(&target, "kept").unwrap();
        let link = run.join(".note-abcdef.ended-tmp");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        sockets.clear_old_notes(Duration::ZERO);
        assert!(fs::symlink_metadata(&link).is_ok());
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept");
    }
}
