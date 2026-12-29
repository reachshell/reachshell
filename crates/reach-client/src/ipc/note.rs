//! The note a session process leaves when it ends for another reason than
//! `disconnect`: the next command that names the session says why it is over.
//!
//! A note is the file `<name>.ended` in the directory of the sessions (on
//! Windows, where that is no directory, in the one the caller names). What it
//! holds was written by this program, but anything that runs as the user could
//! have written it: it is read with a bound and strictly, and whoever shows it
//! treats it as foreign text.
//!
//! A session of the same name can end, and leave its note, at any moment. So a
//! note is never removed under its name: whoever takes it, throws away what is
//! none or clears an old one first renames it to a name nobody else uses, and
//! what it then holds is the file it removes. If that turns out to be a note
//! which is not the one it meant, it is put back.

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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    kind: ErrorKind,
    message: String,
}

impl LocalSockets {
    /// Writes the note of the session `name`, over an older one, readable by
    /// its owner only. A link in its place is replaced, not followed.
    ///
    /// Blocking file I/O, as the others here are.
    ///
    /// # Errors
    ///
    /// If `name` is no session name, the directory is not private or the file
    /// cannot be written.
    pub fn leave_note(&self, name: &str, kind: ErrorKind, message: &str) -> io::Result<()> {
        if let Some(hook) = &self.note_hook {
            hook.run(true);
        }
        let (directory, path) = self.note_path(name, true).map_err(io::Error::other)?;
        let note = Note {
            kind,
            message: message.to_owned(),
        };
        let mut text = serde_json::to_vec(&note)?;
        text.push(b'\n');
        // Written beside and moved into place: it is never there half written.
        // A temporary file is its owner's only from the start.
        let mut file = beside(&directory)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|failed| failed.error)?;
        Ok(())
    }

    /// The note of the session `name`, which is then gone. Of several that ask
    /// at once, one gets it. A file that is no note is removed and counts as
    /// none.
    pub fn take_note(&self, name: &str) -> Option<(ErrorKind, String)> {
        if let Some(hook) = &self.note_hook {
            hook.run(false);
        }
        let (directory, path) = self.note_path(name, false).ok()?;
        let note = take(&directory, &path, read)?;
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
            let beside =
                file.starts_with(BESIDE_PREFIX) && file.ends_with(BESIDE_SUFFIX) && found.is_file();
            let old = |found: &fs::Metadata| {
                let age = found.modified().ok().and_then(|at| at.elapsed().ok());
                age.is_some_and(|age| age > older_than)
            };
            if !old(&found) {
                continue;
            }
            if beside {
                // Nobody else gives a file this name.
                let _ = fs::remove_file(path);
            } else if note_name(&file).is_some() {
                looked(&path);
                let Some(directory) = path.parent() else {
                    continue;
                };
                // The name may hold a newer note than the one that was looked at.
                if let Ok(claimed) = Claimed::take(directory, &path)
                    && fs::symlink_metadata(&claimed.0).is_ok_and(|found| !old(&found))
                {
                    claimed.put_back(&path);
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

/// The note at `path`, read by `reader`, which is then gone.
fn take(
    directory: &Path,
    path: &Path,
    reader: impl FnOnce(&Path) -> io::Result<Note>,
) -> Option<Note> {
    let claimed = Claimed::take(directory, path).ok()?;
    // Note or not, it goes with `claimed`: it has its name no more, so it is
    // told once.
    reader(&claimed.0).ok()
}

/// A file that was taken out of the name of a note, under a name nobody else
/// uses. It is removed when this is dropped. One that a killed process leaves
/// is named like a file a note is written in, and cleared like one.
struct Claimed(PathBuf);

impl Claimed {
    /// Takes what is at `path`, whatever it is, without following a link.
    fn take(directory: &Path, path: &Path) -> io::Result<Self> {
        let random = random::<16>().map_err(|_| io::Error::other("no randomness"))?;
        let name = format!(
            "{BESIDE_PREFIX}{}{BESIDE_SUFFIX}",
            HEXLOWER.encode(random.as_slice())
        );
        let claimed = directory.join(name);
        fs::rename(path, &claimed)?;
        Ok(Self(claimed))
    }

    /// Gives the file the name `path` again, unless that has been taken since:
    /// then the newer one stays and this one goes.
    fn put_back(self, path: &Path) {
        // A hard link is made only where nothing is.
        let _ = fs::hard_link(&self.0, path);
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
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
            if read(&claimed.0).is_ok() {
                claimed.put_back(path);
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
        claimed.put_back(&path);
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

    /// A junction is a link that needs no privilege and is no symbolic link.
    /// One that has the name of a note is read as nothing, and nothing is read,
    /// removed or changed behind it. The junction itself loses the name of the
    /// note and stays under the one it was taken by: it is no file, so nothing
    /// here removes it.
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

        junction(&path);
        assert!(read(&path).is_err());
        assert!(sockets.notes().is_empty());
        assert!(!path.exists(), "what is no note loses the name");
        junction(&path);
        assert!(taken(&sockets).is_none());
        junction(&path);
        sockets.clear_old_notes(Duration::ZERO);

        assert_eq!(fs::read(elsewhere.join("kept")).unwrap(), b"x");
        let rest: Vec<_> = fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        assert_eq!(rest.len(), 3, "each junction stays, under another name");
        for entry in &rest {
            let name = entry.file_name().into_string().unwrap();
            assert!(name.starts_with(BESIDE_PREFIX), "{name}");
            assert!(!entry.metadata().unwrap().is_file(), "{name}");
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
