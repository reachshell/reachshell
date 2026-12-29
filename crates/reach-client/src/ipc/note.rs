//! The note a session process leaves when it ends for another reason than
//! `disconnect`: the next command that names the session says why it is over.
//!
//! A note is the file `<name>.ended` in the directory of the sessions (on
//! Windows, where that is no directory, in the one the caller names). What it
//! holds was written by this program, but anything that runs as the user could
//! have written it: it is read with a bound and strictly, and whoever shows it
//! treats it as foreign text.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reach_proto::limits::MAX_ENDED_NOTE_LEN;
use serde::{Deserialize, Serialize};

use super::frame::ErrorKind;
use super::{IpcError, LocalSockets, validate_name};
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
        let (_, path) = self.note_path(name, false).ok()?;
        let note = read_or_discard(&path, read)?;
        fs::remove_file(&path).ok()?;
        Some((note.kind, note.message))
    }

    /// The notes that are there, sorted by name. They stay; what is no note is
    /// removed.
    pub fn notes(&self) -> Vec<(String, ErrorKind, String)> {
        let mut notes: Vec<_> = self
            .files()
            .filter_map(|(file, path)| {
                let name = note_name(&file)?;
                let note = read_or_discard(&path, read)?;
                Some((name.to_owned(), note.kind, note.message))
            })
            .collect();
        notes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        notes
    }

    /// Removes the notes written longer than `older_than` ago, and the files
    /// that old which a process left that was killed while it wrote one.
    pub fn clear_old_notes(&self, older_than: Duration) {
        for (file, path) in self.files() {
            // Of the file itself, never of what a link leads to.
            let Ok(found) = fs::symlink_metadata(&path) else {
                continue;
            };
            let beside =
                file.starts_with(BESIDE_PREFIX) && file.ends_with(BESIDE_SUFFIX) && found.is_file();
            let age = found.modified().ok().and_then(|at| at.elapsed().ok());
            if (beside || note_name(&file).is_some()) && age.is_some_and(|age| age > older_than) {
                let _ = fs::remove_file(path);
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

/// The note that `reader` finds at `path`. What is there and is no note is
/// removed; where nothing was, nothing is: another may have been renamed into
/// place since.
fn read_or_discard(path: &Path, reader: impl FnOnce(&Path) -> io::Result<Note>) -> Option<Note> {
    match reader(path) {
        Ok(note) => Some(note),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => {
            let _ = fs::remove_file(path);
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
        let found = read_or_discard(&path, |_| Err(io::ErrorKind::NotFound.into()));
        assert!(found.is_none());
        assert!(path.exists());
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
