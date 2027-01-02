//! Where the app keeps what a person set: the setup text, the language and the
//! helper's own name.
//!
//! The setup text can hold the relay's access token. So nothing here quotes a
//! file, every buffer that held one is wiped, and what is said of a problem is one
//! of the app's sentences with the name of the file.
//!
//! Everything here waits for the disk: it is not for the window's thread once the
//! window is there.

use std::fs;
use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};

use reach_proto::setup::{RelaySetup, SetupError};
use reach_text::shown_line;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::model::path;
use crate::platform::{self, Opened};
use crate::{Language, Problem, SettingsFile, SetupAtStart, Source, Text, relay_of};

/// The most that is read of a file, in bytes.
pub const MAX_SETTING_FILE_LEN: u64 = 4096;

/// The directory of all that reachshell keeps for this user.
const DIRECTORY: &str = "reachshell";
const RELAY_SETUP: &str = "relay_setup";
const LANGUAGE: &str = "language";
const HELPER_NAME_FILE: &str = "helper_name";
/// The settings file beside the program, for prepared installations.
const BESIDE_PROGRAM: &str = "reachshell-setup.txt";

/// A file that is being written is called as it will be, with this many characters
/// and an end behind that: `relay_setup.aB3dE9.new`.
const RANDOM: usize = 6;
const NEW: &str = ".new";

/// The settings of this user, and the settings file beside the program.
#[derive(Debug)]
pub struct Store {
    directory: Option<PathBuf>,
    program_dir: Option<PathBuf>,
}

/// What there is of a setup text.
#[derive(Debug)]
pub enum Found {
    /// One that can be used.
    Setup {
        /// What it says.
        setup: RelaySetup,
        /// Where it is.
        source: Source,
        /// The file beside the program.
        beside: Beside,
    },
    /// None that can be used, and none stored.
    Nothing {
        /// The file beside the program.
        beside: Beside,
    },
    /// The stored one cannot be used. The file beside the program is not looked
    /// at then: a relay must not change without a word.
    StoredUnusable {
        /// The stored file.
        file: PathBuf,
        /// Why.
        why: Unusable,
    },
}

/// What there is to say of the file beside the program.
#[derive(Debug, PartialEq, Eq)]
pub enum Beside {
    /// There is none.
    Absent,
    /// It names the relay.
    Used,
    /// It could, and the stored text wins.
    NotUsed,
    /// It is there and cannot be used.
    Unusable(Unusable),
    /// It can be used, and others than this user can do this with it. Whether it is
    /// used is where the setup came from.
    OpenToOthers {
        /// Read it, and the token that may be in it.
        read: bool,
        /// Write it, and so choose the relay.
        write: bool,
    },
}

/// Why a file is no setup text to use. Never quotes it.
#[derive(Debug, PartialEq, Eq)]
pub enum Unusable {
    /// It belongs to another user. Only of a stored one, on Unix.
    NotYours,
    /// Others have rights to it. Only of a stored one, on Unix.
    OpenToOthers,
    /// It is a link, a directory, a pipe or the like.
    NotAFile,
    /// It has more than [`MAX_SETTING_FILE_LEN`] bytes.
    TooLong,
    /// It is in UTF-16, as Windows PowerShell 5.1 writes `> file`.
    Utf16,
    /// It is no text in UTF-8.
    NotText,
    /// What is in it is no setup text for this program.
    Setup(SetupError),
    /// It could not be read.
    Io(io::ErrorKind),
}

impl From<io::Error> for Unusable {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl Unusable {
    /// Of this file. What the system said is there where the sentence announces it.
    fn problem(&self, of: SettingsFile) -> Problem {
        let sentence = match self {
            Self::NotYours => Text::SettingNotYours,
            Self::OpenToOthers => Text::SettingOpenToOthers,
            Self::NotAFile => Text::SettingNotAFile,
            Self::TooLong => Text::SetupTooLong,
            Self::Utf16 => Text::SettingUtf16,
            Self::NotText => Text::SettingNotText,
            Self::Setup(error) => sentence(error),
            Self::Io(_) => Text::SettingNotRead,
        };
        let rows = match self {
            Self::Io(kind) => vec![shown_line(&kind.to_string())],
            _ => Vec::new(),
        };
        Problem {
            of: Some(of),
            sentence,
            rows,
        }
    }
}

/// What the app says of a text that is no setup text for it.
pub(crate) fn sentence(error: &SetupError) -> Text {
    match error {
        SetupError::AnInvite => Text::SetupAnInvite,
        SetupError::NotASetupText => Text::SetupNotOne,
        SetupError::Damaged => Text::SetupDamaged,
        SetupError::UnsupportedVersion(_) => Text::SetupNewer,
        SetupError::TooLong => Text::SetupTooLong,
        SetupError::BadRelay(_) => Text::SetupBadRelay,
    }
}

impl Found {
    /// What the app goes on with: its setup, and what the settings say of the file
    /// beside the program.
    #[must_use]
    pub fn at_start(&self) -> (SetupAtStart, Vec<Problem>) {
        match self {
            Self::Setup {
                setup,
                source,
                beside,
            } => {
                let relay = relay_of(setup, *source);
                (SetupAtStart::Ready(relay), beside.problems(Some(*source)))
            }
            Self::Nothing { beside } => {
                let setup = match beside {
                    Beside::Unusable(why) => {
                        SetupAtStart::Problem(why.problem(SettingsFile::BesideProgram))
                    }
                    _ => SetupAtStart::Missing,
                };
                (setup, beside.problems(None))
            }
            Self::StoredUnusable { file, why } => {
                let problem = why.problem(SettingsFile::Stored(path(file)));
                (SetupAtStart::Problem(problem), Vec::new())
            }
        }
    }

    /// What the driver starts hosts with.
    #[must_use]
    pub fn into_setup(self) -> Option<RelaySetup> {
        match self {
            Self::Setup { setup, .. } => Some(setup),
            Self::Nothing { .. } | Self::StoredUnusable { .. } => None,
        }
    }
}

impl Beside {
    /// What the settings say of it, with the setup text from `in_force`.
    fn problems(&self, in_force: Option<Source>) -> Vec<Problem> {
        match self {
            Self::Unusable(why) => vec![why.problem(SettingsFile::BesideProgram)],
            Self::OpenToOthers { read, write } => {
                // Who can write it chooses the relay only if it names the one in force.
                let chooses = *write && in_force == Some(Source::BesideProgram);
                let sentences = [
                    read.then_some(Text::BesideCanBeRead),
                    chooses.then_some(Text::BesideCanBeChanged),
                ];
                let problem = |sentence| Problem {
                    of: None,
                    sentence,
                    rows: Vec::new(),
                };
                sentences.into_iter().flatten().map(problem).collect()
            }
            Self::Absent | Self::Used | Self::NotUsed => Vec::new(),
        }
    }
}

impl Store {
    /// The settings in the directory where this user's programs keep theirs, and
    /// the file in the [folder of the program](crate::folder_of). Without the
    /// first nothing is found and nothing can be stored.
    #[must_use]
    pub fn new(config_dir: Option<PathBuf>, program_dir: Option<PathBuf>) -> Self {
        Self {
            directory: config_dir.map(|dir| dir.join(DIRECTORY)),
            program_dir,
        }
    }

    /// Looks for a setup text: the stored one, and only if there is none the one
    /// beside the program. Changes nothing.
    #[must_use]
    pub fn find(&self) -> Found {
        let stored = self
            .directory
            .as_ref()
            .map(|dir| dir.join(RELAY_SETUP))
            .and_then(|file| Some((read_stored(&file).transpose()?, file)));
        let stored = match stored {
            Some((Err(why), file)) => return Found::StoredUnusable { file, why },
            Some((Ok(setup), _)) => Some(setup),
            None => None,
        };
        let beside = self
            .program_dir
            .as_ref()
            .and_then(|dir| read_beside(&dir.join(BESIDE_PROGRAM)).transpose());
        match (stored, beside) {
            (Some(setup), beside) => Found::Setup {
                setup,
                source: Source::Stored,
                beside: match beside {
                    None => Beside::Absent,
                    Some(Err(why)) => Beside::Unusable(why),
                    Some(Ok((_, open))) => open.unwrap_or(Beside::NotUsed),
                },
            },
            (None, Some(Ok((setup, open)))) => Found::Setup {
                setup,
                source: Source::BesideProgram,
                beside: open.unwrap_or(Beside::Used),
            },
            (None, Some(Err(why))) => Found::Nothing {
                beside: Beside::Unusable(why),
            },
            (None, None) => Found::Nothing {
                beside: Beside::Absent,
            },
        }
    }

    /// Keeps this setup text in place of the one before, and gives what it says.
    ///
    /// # Errors
    ///
    /// It is none, or it could not be written: then this changes nothing, and
    /// what another writer or "Forget" did meanwhile stands. The error does not
    /// quote the text.
    pub fn store(&self, text: &str) -> io::Result<RelaySetup> {
        let setup = RelaySetup::decode(text)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        self.write(RELAY_SETUP, &setup.encode())?;
        Ok(setup)
    }

    /// Removes the stored setup text, and what a crash may have left of one. There
    /// need not be any. It frees the place on the disk and does not overwrite it.
    ///
    /// # Errors
    ///
    /// Something of it can still be there: [`find`](Self::find) says whether it is the
    /// stored text itself. That one is removed whatever becomes of the rest, and the
    /// next text that is stored takes the rest with it.
    pub fn forget(&self) -> io::Result<()> {
        let Some(directory) = &self.directory else {
            return Ok(());
        };
        remove_stored(directory, RELAY_SETUP)
    }

    /// The language that was stored. None also if the file cannot be used: then the
    /// app starts as it would without one.
    #[must_use]
    pub fn language(&self) -> Option<Language> {
        let file = self.directory.as_ref()?.join(LANGUAGE);
        let bytes = bounded(platform::open(&file).ok()?.file).ok()?;
        Language::parse(std::str::from_utf8(&bytes).ok()?)
    }

    /// Keeps this language in place of the one before.
    ///
    /// # Errors
    ///
    /// It could not be written.
    pub fn set_language(&self, language: Language) -> io::Result<()> {
        self.write(LANGUAGE, language.code())
    }

    /// The name that the helper gave themselves, as it was stored. None also if the
    /// file cannot be used: it is no one line of text, a link, or on Unix another
    /// user's or open to others.
    ///
    /// The text is not cleaned: it can hold U+202E or a character that shows as
    /// nothing. It has to pass `own_label` (`helping/name.rs`) before it is shown or
    /// sent.
    #[must_use]
    pub fn helper_name(&self) -> Option<String> {
        let file = self.directory.as_ref()?.join(HELPER_NAME_FILE);
        let opened = platform::open(&file).ok()?;
        if opened.not_mine_alone().is_some() {
            return None;
        }
        let bytes = bounded(opened.file).ok()?;
        let text = std::str::from_utf8(&bytes).ok()?;
        let name = text.strip_suffix('\n').unwrap_or(text);
        is_one_line(name).then(|| name.to_owned())
    }

    /// Keeps this name in place of the one before, or with None removes the one that
    /// is stored.
    ///
    /// # Errors
    ///
    /// It could not be written or removed, or it is no one line that
    /// [`helper_name`](Self::helper_name) would read back.
    pub fn set_helper_name(&self, name: Option<&str>) -> io::Result<()> {
        match (name, &self.directory) {
            (Some(name), _) if is_one_line(name) && (name.len() as u64) < MAX_SETTING_FILE_LEN => {
                self.write(HELPER_NAME_FILE, name)
            }
            (Some(_), _) => Err(io::ErrorKind::InvalidInput.into()),
            (None, Some(directory)) => remove_stored(directory, HELPER_NAME_FILE),
            (None, None) => Ok(()),
        }
    }

    /// Writes one line to a new file beside this name, its owner's alone from the
    /// start, and gives it the name when it is whole. So whoever reads finds the
    /// one before or this one, and a link that has the name is replaced, not
    /// followed.
    fn write(&self, name: &str, line: &str) -> io::Result<()> {
        self.put_in_place(self.written_beside(name, line)?, name)
    }

    /// The first step: the whole file, beside its name.
    pub(crate) fn written_beside(&self, name: &str, line: &str) -> io::Result<NamedTempFile> {
        let directory = self.directory.as_ref().ok_or(io::ErrorKind::NotFound)?;
        platform::create_private_dir(directory)?;
        let mut file = tempfile::Builder::new()
            .prefix(&format!("{name}."))
            .suffix(NEW)
            .rand_bytes(RANDOM)
            .tempfile_in(directory)?;
        // Two writes make no copy of the line, and nobody sees the first alone.
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        Ok(file)
    }

    /// The second: it takes the name, or changes nothing and says why.
    pub(crate) fn put_in_place(&self, file: NamedTempFile, name: &str) -> io::Result<()> {
        let directory = self.directory.as_ref().ok_or(io::ErrorKind::NotFound)?;
        // What is not kept removes itself.
        file.persist(directory.join(name))
            .map_err(|error| error.error)?;
        // The new one counts, whether or not this can be done.
        let _ = remove_leftovers(directory, name);
        Ok(())
    }
}

/// None if there is no such file.
fn read_stored(file: &Path) -> Result<Option<RelaySetup>, Unusable> {
    let Some(opened) = open(file)? else {
        return Ok(None);
    };
    if let Some(why) = opened.not_mine_alone() {
        return Err(why);
    }
    setup_in(opened.file).map(Some)
}

/// The same for the file beside the program, with what others can do with it.
fn read_beside(file: &Path) -> Result<Option<(RelaySetup, Option<Beside>)>, Unusable> {
    let Some(opened) = open(file)? else {
        return Ok(None);
    };
    let (read, write) = opened.open_to_others();
    let open = (read || write).then_some(Beside::OpenToOthers { read, write });
    Ok(Some((setup_in(opened.file)?, open)))
}

fn open(file: &Path) -> Result<Option<Opened>, Unusable> {
    match platform::open(file) {
        // The one reason that counts as absent: all others are said.
        Err(Unusable::Io(io::ErrorKind::NotFound)) => Ok(None),
        opened => opened.map(Some),
    }
}

fn setup_in(content: impl Read) -> Result<RelaySetup, Unusable> {
    let bytes = bounded(content)?;
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return Err(Unusable::Utf16);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Unusable::NotText)?;
    RelaySetup::decode(text).map_err(Unusable::Setup)
}

/// Reads one byte more than is allowed at the most, whatever length a file says it
/// has.
fn bounded(content: impl Read) -> Result<Zeroizing<Vec<u8>>, Unusable> {
    const ROOM: usize = MAX_SETTING_FILE_LEN as usize + 1;
    // As large as it can get, so that no copy of a token stays behind when it grows.
    let mut bytes = Zeroizing::new(Vec::with_capacity(ROOM));
    content.take(ROOM as u64).read_to_end(&mut bytes)?;
    if bytes.len() == ROOM {
        return Err(Unusable::TooLong);
    }
    Ok(bytes)
}

/// Whether this is a line with something in it, and nothing but a line.
fn is_one_line(name: &str) -> bool {
    !name.is_empty() && !name.contains(char::is_control)
}

/// Removes what is stored under this name, and then what a crash may have left of it.
fn remove_stored(directory: &Path, name: &str) -> io::Result<()> {
    let stored = remove(&directory.join(name));
    stored.and(remove_leftovers(directory, name))
}

/// Removes a file, or a link and not what it leads to, if there is one.
fn remove(file: &Path) -> io::Result<()> {
    gone(fs::remove_file(file))
}

/// It counts as removed if there was nothing.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes what this app left when it ended between the two steps of a write. If
/// another one is between them at this moment, which takes a system that cannot
/// lock, that one has its write fail and says so, or has its file in place already:
/// on no system does this remove a file that has taken its name
/// ([`platform::remove_leftover`]).
fn remove_leftovers(directory: &Path, name: &str) -> io::Result<()> {
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let mut done = Ok(());
    for entry in entries {
        // A listing that failed may say so for ever: nothing more is asked of it.
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return done.and(Err(error)),
        };
        let is_one = entry
            .file_name()
            .to_str()
            .is_some_and(|found| is_leftover(found, name));
        if !is_one {
            continue;
        }
        let removed = match entry.file_type() {
            // This app makes no directory with such a name.
            Ok(kind) if kind.is_dir() => Ok(()),
            Ok(_) => gone(platform::remove_leftover(&entry.path())),
            Err(error) => Err(error),
        };
        done = done.and(removed);
    }
    done
}

fn is_leftover(found: &str, name: &str) -> bool {
    found
        .strip_prefix(name)
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_suffix(NEW))
        .is_some_and(|random| {
            random.len() == RANDOM && random.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file can grow while it is read, or say that it is shorter than it is.
    #[test]
    fn no_more_than_4_kib_are_read_however_much_there_is() {
        struct Endless(u64);
        impl Read for Endless {
            fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
                to.fill(b' ');
                self.0 += to.len() as u64;
                assert!(self.0 <= MAX_SETTING_FILE_LEN + 1, "read on");
                Ok(to.len())
            }
        }
        assert_eq!(setup_in(Endless(0)).unwrap_err(), Unusable::TooLong);
    }

    /// A buffer that grew would leave a part of the token where it was before.
    #[test]
    fn the_buffer_of_a_file_does_not_grow() {
        for length in [0, 1, 700, 4095, 4096] {
            let content = vec![b'x'; length];
            let bytes = bounded(&content[..]).unwrap();
            assert_eq!(bytes.len(), length);
            assert_eq!(bytes.capacity(), 4097);
        }
    }
}
