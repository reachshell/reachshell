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
        let (directory, path) = self.note_path(name).map_err(io::Error::other)?;
        let note = Note {
            kind,
            message: message.to_owned(),
        };
        let mut text = serde_json::to_vec(&note)?;
        text.push(b'\n');
        // Written beside and moved into place: it is never there half written.
        // A temporary file is its owner's only from the start.
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        file.write_all(&text)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|failed| failed.error)?;
        Ok(())
    }

    /// The note of the session `name`, which is then gone. Of several that ask
    /// at once, one gets it. A file that is no note is removed and counts as
    /// none.
    pub fn take_note(&self, name: &str) -> Option<(ErrorKind, String)> {
        let (_, path) = self.note_path(name).ok()?;
        let note = match read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            note => note,
        };
        let removed = fs::remove_file(&path).is_ok();
        note.ok()
            .filter(|_| removed)
            .map(|note| (note.kind, note.message))
    }

    /// The notes that are there, sorted by name. They stay; what is no note is
    /// removed.
    pub fn notes(&self) -> Vec<(String, ErrorKind, String)> {
        let mut notes: Vec<_> = self
            .note_files()
            .filter_map(|(name, path)| match read(&path) {
                Ok(note) => Some((name, note.kind, note.message)),
                Err(_) => {
                    let _ = fs::remove_file(path);
                    None
                }
            })
            .collect();
        notes.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        notes
    }

    /// Removes the notes written longer than `older_than` ago.
    pub fn clear_old_notes(&self, older_than: Duration) {
        for (_, path) in self.note_files() {
            let age = fs::symlink_metadata(&path)
                .and_then(|file| file.modified())
                .ok()
                .and_then(|written| written.elapsed().ok());
            if age.is_some_and(|age| age > older_than) {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// The directory of the notes and in it the file of `name`, which is
    /// checked first: it becomes part of the path.
    fn note_path(&self, name: &str) -> Result<(PathBuf, PathBuf), IpcError> {
        validate_name(name)?;
        let directory = self.place.note_dir()?;
        let path = directory.join(format!("{name}{SUFFIX}"));
        Ok((directory, path))
    }

    /// The name and the path of every file that is named as a note is.
    fn note_files(&self) -> impl Iterator<Item = (String, PathBuf)> {
        let directory = self.place.note_dir().ok();
        let entries = directory.and_then(|directory| fs::read_dir(directory).ok());
        entries.into_iter().flatten().filter_map(|entry| {
            let entry = entry.ok()?;
            let file = entry.file_name().into_string().ok()?;
            let name = file.strip_suffix(SUFFIX)?;
            validate_name(name).ok()?;
            Some((name.to_owned(), entry.path()))
        })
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
