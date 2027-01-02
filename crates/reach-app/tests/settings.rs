//! Where the app keeps its setup text and its language, on a real disk in a
//! directory of the test.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::disallowed_methods
)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reach_app::{
    Beside, Found, Language, MAX_SETTING_FILE_LEN, Problem, SettingsFile, SetupAtStart, Shown,
    Source, Store, Text, Unusable,
};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_proto::setup::{RelaySetup, SetupError};
use tempfile::TempDir;

const TOKEN: &str = "a-token-of-a-test";
const STORED: &str = "stored.example";
const BESIDE: &str = "beside.example";

fn text(host: &str) -> String {
    let setup = RelaySetup {
        relay: RelayUrl::parse(&format!("wss://{host}/path")).unwrap(),
        access_token: Some(AccessToken::parse(TOKEN).unwrap()),
    };
    setup.encode().to_string()
}

/// A configuration directory and a folder with a program in it.
struct Places {
    config: TempDir,
    program: TempDir,
}

impl Places {
    fn new() -> Self {
        Self {
            config: tempfile::tempdir().unwrap(),
            program: tempfile::tempdir().unwrap(),
        }
    }

    fn store(&self) -> Store {
        let program = self.program.path().to_owned();
        Store::new(Some(self.config.path().to_owned()), Some(program))
    }

    fn folder(&self) -> PathBuf {
        self.config.path().join("reachshell")
    }

    fn stored(&self) -> PathBuf {
        self.folder().join("relay_setup")
    }

    fn language(&self) -> PathBuf {
        self.folder().join("language")
    }

    fn helper_name(&self) -> PathBuf {
        self.folder().join("helper_name")
    }

    fn beside(&self) -> PathBuf {
        self.program.path().join("reachshell-setup.txt")
    }

    /// Puts this in the place of the stored file, as the app leaves one.
    fn put_stored(&self, content: impl AsRef<[u8]>) {
        fs::create_dir_all(self.folder()).unwrap();
        fs::write(self.stored(), content).unwrap();
        allow(&self.stored(), 0o600);
    }

    /// Puts this beside the program, readable by its owner alone.
    fn put_beside(&self, content: impl AsRef<[u8]>) {
        fs::write(self.beside(), content).unwrap();
        allow(&self.beside(), 0o600);
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.folder()).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

/// Sets the mode bits, where there are any.
fn allow(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    let _ = (path, mode);
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

/// Makes a link. Windows lets not everybody make one, and then there is nothing to
/// test: false.
fn link(to: &Path, at: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(to, at);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(to, at);
    assert!(made.is_ok() || cfg!(windows), "{made:?}");
    made.is_ok()
}

/// A problem as it stands on a screen: whether it is of the file beside the
/// program, the path of any other, the sentence, and the rows below it.
fn said(problem: &Problem) -> (bool, String, Text, Vec<String>) {
    let (is_beside, path) = match &problem.of {
        Some(SettingsFile::Stored(path)) => (false, path.as_str().to_owned()),
        Some(SettingsFile::BesideProgram) => (true, String::new()),
        None => (false, String::new()),
    };
    let rows = problem.rows.iter().map(Shown::as_str).map(str::to_owned);
    (is_beside, path, problem.sentence, rows.collect())
}

/// The relay that was found, and where.
#[track_caller]
fn relay(found: Found) -> (String, Source, Beside) {
    match found {
        Found::Setup {
            setup,
            source,
            beside,
        } => (setup.relay.authority().to_owned(), source, beside),
        other => panic!("no setup: {other:?}"),
    }
}

#[track_caller]
fn stored_unusable(places: &Places) -> Unusable {
    match places.store().find() {
        Found::StoredUnusable { file, why } => {
            assert_eq!(file, places.stored());
            why
        }
        other => panic!("used or passed over: {other:?}"),
    }
}

#[track_caller]
fn beside_unusable(places: &Places) -> Unusable {
    match places.store().find() {
        Found::Nothing {
            beside: Beside::Unusable(why),
        } => why,
        other => panic!("used or passed over: {other:?}"),
    }
}

#[test]
fn without_a_file_there_is_nothing_and_no_problem() {
    let places = Places::new();
    let found = places.store().find();
    assert!(matches!(
        found,
        Found::Nothing {
            beside: Beside::Absent
        }
    ));
    let (setup, note) = found.at_start();
    assert!(matches!(setup, SetupAtStart::Missing));
    assert!(note.is_empty());
    assert!(found.into_setup().is_none());
    assert!(!places.folder().exists(), "a look makes nothing");
}

#[test]
fn a_text_that_is_stored_is_found_again() {
    let places = Places::new();
    // As a chat hands it on.
    let pasted = format!(" \u{201c}{}\u{201d}\r\n", text(STORED));
    let setup = places.store().store(&pasted).unwrap();
    assert_eq!(setup.relay.authority(), STORED);
    let written = fs::read_to_string(places.stored()).unwrap();
    assert!(written == format!("{}\n", text(STORED)), "something else");
    let found = places.store().find();
    let (setup, note) = found.at_start();
    let SetupAtStart::Ready(relay) = setup else {
        panic!("not ready: {setup:?}");
    };
    assert_eq!(relay.host_and_port.as_str(), STORED);
    assert!(relay.has_token);
    assert_eq!(relay.source, Source::Stored);
    assert!(note.is_empty());
    let setup = found.into_setup().unwrap();
    assert!(setup.access_token.unwrap().expose() == TOKEN);
    // Another one takes its place.
    places.store().store(&text("other.example")).unwrap();
    assert_eq!(relay_name(&places), "other.example");
    assert_eq!(places.names(), ["relay_setup"]);
}

fn relay_name(places: &Places) -> String {
    relay(places.store().find()).0
}

#[test]
fn what_is_no_setup_text_is_not_stored_and_not_quoted() {
    let places = Places::new();
    let mut cut = text(STORED);
    cut.pop();
    let error = places.store().store(&cut).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(!format!("{error:?} {error}").contains(&cut[5..20]));
    assert!(!places.folder().exists());
}

#[test]
fn a_setup_text_beside_the_program_names_the_relay() {
    let places = Places::new();
    places.put_beside(format!("{}\r\n", text(BESIDE)));
    let found = places.store().find();
    let (at_start, _) = found.at_start();
    assert!(matches!(
        at_start,
        SetupAtStart::Ready(relay) if relay.source == Source::BesideProgram && relay.has_token
    ));
    let expected = (BESIDE.to_owned(), Source::BesideProgram, Beside::Used);
    assert_eq!(relay(found), expected);
}

#[test]
fn the_stored_text_wins_over_the_file_beside() {
    let places = Places::new();
    places.put_stored(text(STORED));
    places.put_beside(text(BESIDE));
    let expected = (STORED.to_owned(), Source::Stored, Beside::NotUsed);
    assert_eq!(relay(places.store().find()), expected);
    // One that could not be used is said all the same.
    places.put_beside("hello");
    let found = places.store().find();
    let beside: Vec<_> = found.at_start().1.iter().map(said).collect();
    assert_eq!(beside, [(true, String::new(), Text::SetupNotOne, vec![])]);
    let why = Unusable::Setup(SetupError::NotASetupText);
    assert_eq!(relay(found).2, Beside::Unusable(why));
}

/// A relay that changes without a word is one that nobody chose.
#[test]
fn a_stored_file_that_cannot_be_used_stops_and_does_not_fall_through() {
    let places = Places::new();
    places.put_beside(text(BESIDE));
    let mut cut = text(STORED);
    cut.pop();
    for (content, expected) in [
        (cut.as_bytes(), Unusable::Setup(SetupError::Damaged)),
        (b"rs1.AAAA", Unusable::Setup(SetupError::AnInvite)),
        (b"", Unusable::Setup(SetupError::NotASetupText)),
        (b"\x80", Unusable::NotText),
        (b"\xff\xfer\0", Unusable::Utf16),
    ] {
        places.put_stored(content);
        assert_eq!(stored_unusable(&places), expected);
    }
    let found = places.store().find();
    assert!(matches!(found.at_start().0, SetupAtStart::Problem { .. }));
    assert!(found.into_setup().is_none());
    // Nor if there is no such directory, but something else with its name.
    fs::remove_dir_all(places.folder()).unwrap();
    fs::write(places.folder(), "").unwrap();
    if cfg!(unix) {
        assert_eq!(
            stored_unusable(&places),
            Unusable::Io(io::ErrorKind::NotADirectory)
        );
    }
}

#[test]
fn what_is_no_file_is_refused() {
    let places = Places::new();
    fs::create_dir(places.beside()).unwrap();
    assert_eq!(beside_unusable(&places), Unusable::NotAFile);
    fs::create_dir_all(places.stored()).unwrap();
    allow(&places.stored(), 0o700);
    assert_eq!(stored_unusable(&places), Unusable::NotAFile);
}

/// A pipe that nobody writes to would hold the start up for ever.
#[cfg(unix)]
#[test]
fn a_pipe_in_the_place_of_a_file_is_refused_at_once() {
    let places = Places::new();
    fs::create_dir(places.folder()).unwrap();
    for pipe in [
        places.beside(),
        places.stored(),
        places.language(),
        places.helper_name(),
    ] {
        let mut mkfifo = std::process::Command::new("mkfifo");
        let made = mkfifo.args(["-m", "600"]).arg(pipe).status().unwrap();
        assert!(made.success());
    }
    let (tell, told) = std::sync::mpsc::channel();
    let store = places.store();
    std::thread::spawn(move || {
        let _ = tell.send((store.find(), store.language(), store.helper_name()));
    });
    let patience = std::time::Duration::from_secs(60);
    let (found, language, helper_name) = told.recv_timeout(patience).expect("it waits");
    let why = Unusable::NotAFile;
    assert!(matches!(found, Found::StoredUnusable { why: found, .. } if found == why));
    assert_eq!(language, None);
    assert_eq!(helper_name, None);
    fs::remove_file(places.stored()).unwrap();
    assert_eq!(beside_unusable(&places), why);
}

#[cfg(unix)]
#[test]
fn a_stored_file_open_to_others_is_refused() {
    let places = Places::new();
    places.put_beside(text(BESIDE));
    places.put_stored(text(STORED));
    for open in [0o644, 0o640, 0o620, 0o604, 0o602, 0o610] {
        allow(&places.stored(), open);
        assert_eq!(stored_unusable(&places), Unusable::OpenToOthers, "{open:o}");
    }
    for closed in [0o600, 0o400] {
        allow(&places.stored(), closed);
        assert_eq!(relay_name(&places), STORED);
    }
}

#[test]
fn a_link_is_not_followed() {
    let real = Places::new();
    real.put_beside(text(BESIDE));
    let places = Places::new();
    if !link(&real.beside(), &places.beside()) {
        return;
    }
    assert_eq!(beside_unusable(&places), Unusable::NotAFile);
    fs::create_dir_all(places.folder()).unwrap();
    assert!(link(&real.beside(), &places.stored()));
    assert_eq!(stored_unusable(&places), Unusable::NotAFile);
    fs::write(real.beside(), "de").unwrap();
    assert!(link(&real.beside(), &places.language()));
    assert_eq!(places.store().language(), None);
    // Nor one that leads nowhere taken for no file.
    drop(real);
    assert_eq!(stored_unusable(&places), Unusable::NotAFile);
    fs::remove_file(places.stored()).unwrap();
    assert_eq!(beside_unusable(&places), Unusable::NotAFile);
}

#[test]
fn a_link_in_the_place_of_the_file_is_replaced_and_not_written_through() {
    let places = Places::new();
    fs::create_dir_all(places.folder()).unwrap();
    let elsewhere = places.config.path().join("elsewhere");
    fs::write(&elsewhere, "as it was").unwrap();
    if !link(&elsewhere, &places.stored()) {
        return;
    }
    places.store().store(&text(STORED)).unwrap();
    assert_eq!(fs::read(&elsewhere).unwrap(), b"as it was");
    assert_eq!(relay_name(&places), STORED);
    // Nor is what a link leads to removed.
    fs::remove_file(places.stored()).unwrap();
    assert!(link(&elsewhere, &places.stored()));
    places.store().forget().unwrap();
    assert!(elsewhere.exists());
    assert!(fs::symlink_metadata(places.stored()).is_err());
}

/// A setup text can be followed by any number of blanks, which the parser ignores.
#[test]
fn a_file_over_4_kib_is_refused() {
    let places = Places::new();
    let filled_to = |length: u64| {
        let mut content = text(STORED).into_bytes();
        content.resize(usize::try_from(length).unwrap(), b' ');
        content
    };
    assert_eq!(MAX_SETTING_FILE_LEN, 4096);
    places.put_beside(filled_to(MAX_SETTING_FILE_LEN));
    assert_eq!(relay(places.store().find()).1, Source::BesideProgram);
    places.put_beside(filled_to(MAX_SETTING_FILE_LEN + 1));
    assert_eq!(beside_unusable(&places), Unusable::TooLong);
    places.put_stored(filled_to(MAX_SETTING_FILE_LEN));
    assert_eq!(relay(places.store().find()).1, Source::Stored);
    places.put_stored(filled_to(MAX_SETTING_FILE_LEN + 1));
    assert_eq!(stored_unusable(&places), Unusable::TooLong);
}

/// What Windows PowerShell 5.1 writes for `> file`.
#[test]
fn a_file_in_utf_16_is_refused_with_its_own_reason() {
    let places = Places::new();
    let line = format!("{}\r\n", text(BESIDE));
    for (mark, big_endian) in [([0xff, 0xfe], false), ([0xfe, 0xff], true)] {
        let mut content = mark.to_vec();
        for unit in line.encode_utf16() {
            content.extend(if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            });
        }
        places.put_beside(content);
        assert_eq!(beside_unusable(&places), Unusable::Utf16);
    }
    // The mark of UTF-8, which other editors write, does no harm.
    places.put_beside(format!("\u{feff}{line}"));
    assert_eq!(relay_name(&places), BESIDE);
}

#[cfg(unix)]
#[test]
fn the_file_beside_is_read_whatever_its_rights_and_said_when_open() {
    let places = Places::new();
    places.put_beside(text(BESIDE));
    for (mode, read, write) in [
        (0o666, true, true),
        (0o644, true, false),
        (0o640, true, false),
        (0o622, false, true),
        (0o602, false, true),
    ] {
        allow(&places.beside(), mode);
        let open = Beside::OpenToOthers { read, write };
        let expected = (BESIDE.to_owned(), Source::BesideProgram, open);
        assert_eq!(relay(places.store().find()), expected, "{mode:o}");
    }
    // Also while the stored one is in force: it holds a token all the same.
    places.put_stored(text(STORED));
    allow(&places.beside(), 0o644);
    let (_, source, beside) = relay(places.store().find());
    assert_eq!(source, Source::Stored);
    let open = Beside::OpenToOthers {
        read: true,
        write: false,
    };
    assert_eq!(beside, open);
}

/// Somebody who looks all the time sees no other mode, and no part of a text under
/// the name that counts.
#[cfg(unix)]
#[test]
fn the_written_file_is_0600_from_creation() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let places = Places::new();
    places.store().store(&text(STORED)).unwrap();
    assert_eq!(
        mode(&places.folder()),
        0o700,
        "a directory that was missing"
    );
    // One that others can look into, or the mode of the directory hides it all.
    allow(&places.folder(), 0o777);
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let looks = scope.spawn(|| {
            use std::os::unix::fs::PermissionsExt as _;
            let mut beside_its_name = 0;
            while !over.load(Ordering::SeqCst) {
                for entry in fs::read_dir(places.folder()).unwrap() {
                    let entry = entry.unwrap();
                    // It can be gone by now.
                    let Ok(found) = entry.metadata() else {
                        continue;
                    };
                    let mode = found.permissions().mode() & 0o777;
                    assert_eq!(mode, 0o600, "{:?}", entry.file_name());
                    beside_its_name += usize::from(entry.file_name() != "relay_setup");
                }
                assert_eq!(relay_name(&places), STORED);
            }
            beside_its_name
        });
        for _ in 0..300 {
            places.store().store(&text(STORED)).unwrap();
        }
        over.store(true, Ordering::SeqCst);
        assert!(looks.join().unwrap() > 0, "it saw none that was new");
    });
    // One that was open is closed by the next that is stored.
    allow(&places.stored(), 0o666);
    places.store().store(&text(STORED)).unwrap();
    assert_eq!(mode(&places.stored()), 0o600);
}

/// Whoever is last has it, and it is whole. One can be told that it failed, since
/// the other takes away what looks like a leftover.
#[test]
fn two_that_store_at_once_leave_one_whole_text() {
    let places = Places::new();
    std::thread::scope(|scope| {
        for host in [STORED, BESIDE] {
            let store = places.store();
            scope.spawn(move || {
                for _ in 0..50 {
                    let _ = store.store(&text(host));
                }
            });
        }
    });
    let name = relay_name(&places);
    assert!([STORED, BESIDE].contains(&name.as_str()), "{name}");
    places.store().store(&text(STORED)).unwrap();
    assert_eq!(places.names(), ["relay_setup"]);
}

/// As a crash between the two steps leaves one.
#[test]
fn what_a_crash_left_goes_with_the_next_text_and_with_forget() {
    let places = Places::new();
    places.store().store(&text(STORED)).unwrap();
    places.store().set_language(Language::De).unwrap();
    let leaves = || {
        for name in ["relay_setup.aB3dE9.new", "relay_setup.000000.new"] {
            fs::write(places.folder().join(name), text(STORED)).unwrap();
        }
    };
    // What is somebody else's stays.
    let others = [
        "device_key",
        "language",
        "relay_setup.aB3.new",
        "relay_setup.aB3dE9.old",
        "relay_setup.aB-dE9.new",
        "relay_setup.new",
    ];
    for name in others {
        if name != "language" {
            fs::write(places.folder().join(name), "x").unwrap();
        }
    }
    let mut expected = others.map(str::to_owned).to_vec();
    expected.sort();
    leaves();
    places.store().forget().unwrap();
    assert_eq!(places.names(), expected);
    leaves();
    places.store().store(&text(STORED)).unwrap();
    expected.push("relay_setup".to_owned());
    expected.sort();
    assert_eq!(places.names(), expected);
}

/// A disk that is full, or a directory that takes nothing: what was there stays.
#[cfg(unix)]
#[test]
fn a_text_that_cannot_be_written_leaves_the_one_that_is_there() {
    let places = Places::new();
    places.store().store(&text(STORED)).unwrap();
    allow(&places.folder(), 0o500);
    let refused = places.store().store(&text(BESIDE)).unwrap_err();
    let kept = places.store().forget().unwrap_err();
    allow(&places.folder(), 0o700);
    for error in [refused, kept] {
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            !format!("{error:?}").contains("rss1."),
            "it quotes the text"
        );
    }
    assert_eq!(relay_name(&places), STORED);
    // A directory with its name cannot be replaced, and nothing is left beside it.
    fs::remove_file(places.stored()).unwrap();
    fs::create_dir(places.stored()).unwrap();
    assert!(places.store().store(&text(BESIDE)).is_err());
    assert_eq!(places.names(), ["relay_setup"]);
}

#[test]
fn forget_removes_it() {
    let places = Places::new();
    places.put_beside(text(BESIDE));
    places.store().forget().unwrap();
    places.store().store(&text(STORED)).unwrap();
    places.store().forget().unwrap();
    assert!(!places.stored().exists());
    assert!(places.beside().exists());
    // From the next start on the file beside counts again.
    assert_eq!(relay_name(&places), BESIDE);
    places.store().forget().unwrap();
}

/// Where the system names no directory nothing is kept, and nothing lands wherever
/// the app was started.
#[test]
fn without_a_configuration_directory_nothing_is_stored() {
    let places = Places::new();
    places.put_beside(text(BESIDE));
    let store = Store::new(None, Some(places.program.path().to_owned()));
    assert_eq!(relay(store.find()).1, Source::BesideProgram);
    assert!(store.store(&text(STORED)).is_err());
    assert!(store.set_language(Language::De).is_err());
    assert!(store.set_helper_name(Some("Anna")).is_err());
    assert!(store.set_helper_name(None).is_ok(), "there is none");
    assert_eq!(store.helper_name(), None);
    assert!(store.forget().is_ok(), "there is none");
    assert_eq!(store.language(), None);
    assert!(matches!(
        Store::new(None, None).find(),
        Found::Nothing {
            beside: Beside::Absent
        }
    ));
}

#[test]
fn the_language_file_is_read_strictly() {
    let places = Places::new();
    assert_eq!(places.store().language(), None);
    fs::create_dir_all(places.folder()).unwrap();
    let long = format!("de{}", "\n".repeat(5 * 1024));
    for (content, expected) in [
        (&b"de\n"[..], Some(Language::De)),
        (b"de", Some(Language::De)),
        (b"en\n", Some(Language::En)),
        (b"de ", None),
        (b"DE", None),
        (b"", None),
        (b"de\xff", None),
        (long.as_bytes(), None),
    ] {
        fs::write(places.language(), content).unwrap();
        let said = String::from_utf8_lossy(&content[..content.len().min(8)]);
        assert_eq!(places.store().language(), expected, "{said:?}");
    }
    for language in [Language::De, Language::En] {
        places.store().set_language(language).unwrap();
        assert_eq!(places.store().language(), Some(language));
    }
    assert_eq!(places.names(), ["language"]);
}

#[test]
fn the_helpers_name_is_there_after_a_restart_and_gone_after_it_was_emptied() {
    let places = Places::new();
    assert_eq!(places.store().helper_name(), None);
    places.store().set_helper_name(None).unwrap();
    assert!(!places.folder().exists(), "nothing to remove makes nothing");
    places.store().set_language(Language::De).unwrap();
    for name in ["Anna B.", "Jörg"] {
        places.store().set_helper_name(Some(name)).unwrap();
        // Each store is a start of its own.
        assert_eq!(places.store().helper_name().as_deref(), Some(name));
        let written = fs::read_to_string(places.helper_name()).unwrap();
        assert_eq!(written, format!("{name}\n"));
    }
    #[cfg(unix)]
    assert_eq!(mode(&places.helper_name()), 0o600);
    // As a crash between the two steps of a write leaves one.
    fs::write(places.folder().join("helper_name.aB3dE9.new"), "Ann").unwrap();
    places.store().set_helper_name(None).unwrap();
    assert_eq!(places.store().helper_name(), None);
    assert_eq!(places.names(), ["language"]);
    assert_eq!(places.store().language(), Some(Language::De));
}

#[test]
fn a_file_that_holds_no_one_line_is_no_helpers_name() {
    let places = Places::new();
    fs::create_dir_all(places.folder()).unwrap();
    let most = usize::try_from(MAX_SETTING_FILE_LEN).unwrap();
    let longest = "a".repeat(most);
    let too_long = "a".repeat(most + 1);
    for (content, expected) in [
        (&b"Anna\n"[..], Some("Anna")),
        (b"Anna", Some("Anna")),
        (longest.as_bytes(), Some(longest.as_str())),
        (too_long.as_bytes(), None),
        (b"", None),
        (b"\n", None),
        (b"Anna\nBen\n", None),
        (b"Anna\n\n", None),
        (b"Anna\r\n", None),
        (b"An\0na", None),
        (b"An\x1b[2Jna", None),
        (b"Anna\xff", None),
    ] {
        fs::write(places.helper_name(), content).unwrap();
        allow(&places.helper_name(), 0o600);
        let said = String::from_utf8_lossy(&content[..content.len().min(12)]);
        let found = places.store().helper_name();
        assert!(found.as_deref() == expected, "{said:?}");
    }
}

/// What would not be read back is not written, and the one before stays.
#[test]
fn what_is_no_one_line_is_not_stored_as_the_helpers_name() {
    let places = Places::new();
    places.store().set_helper_name(Some("Anna")).unwrap();
    let most = usize::try_from(MAX_SETTING_FILE_LEN).unwrap();
    for bad in ["", "Anna\nBen", "Anna\r", "An\0na", &"a".repeat(most)] {
        let refused = places.store().set_helper_name(Some(bad)).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(places.store().helper_name().as_deref(), Some("Anna"));
    }
    let longest = "a".repeat(most - 1);
    places.store().set_helper_name(Some(&longest)).unwrap();
    assert!(places.store().helper_name() == Some(longest));
}

#[cfg(unix)]
#[test]
fn a_helpers_name_that_is_a_link_or_open_to_others_counts_as_none() {
    let places = Places::new();
    places.store().set_helper_name(Some("Anna")).unwrap();
    for open in [0o644, 0o640, 0o620, 0o604, 0o602, 0o610] {
        allow(&places.helper_name(), open);
        assert_eq!(places.store().helper_name(), None, "{open:o}");
    }
    allow(&places.helper_name(), 0o600);
    assert_eq!(places.store().helper_name().as_deref(), Some("Anna"));
    // The same file, by a link.
    let elsewhere = places.config.path().join("elsewhere");
    fs::rename(places.helper_name(), &elsewhere).unwrap();
    assert!(link(&elsewhere, &places.helper_name()));
    assert_eq!(places.store().helper_name(), None);
    // It is replaced and not written through, and removed and not what it leads to.
    places.store().set_helper_name(Some("Ben")).unwrap();
    assert_eq!(fs::read(&elsewhere).unwrap(), b"Anna\n");
    assert_eq!(places.store().helper_name().as_deref(), Some("Ben"));
    fs::remove_file(places.helper_name()).unwrap();
    assert!(link(&elsewhere, &places.helper_name()));
    places.store().set_helper_name(None).unwrap();
    assert!(elsewhere.exists());
    assert!(fs::symlink_metadata(places.helper_name()).is_err());
}

#[test]
fn a_helpers_name_that_cannot_be_stored_is_an_error_and_nothing_else_changes() {
    // A file where the directory should be.
    let places = Places::new();
    fs::write(places.folder(), "as it was").unwrap();
    assert!(places.store().set_helper_name(Some("Anna")).is_err());
    assert_eq!(fs::read(places.folder()).unwrap(), b"as it was");
    assert_eq!(places.store().helper_name(), None);
    // A directory where the file should be: it cannot be replaced or removed.
    let places = Places::new();
    places.store().set_language(Language::De).unwrap();
    fs::create_dir(places.helper_name()).unwrap();
    assert!(places.store().set_helper_name(Some("Anna")).is_err());
    assert!(places.store().set_helper_name(None).is_err());
    assert_eq!(places.store().helper_name(), None);
    assert_eq!(places.names(), ["helper_name", "language"]);
    assert_eq!(places.store().language(), Some(Language::De));
}

#[test]
fn nothing_that_was_found_shows_the_token_or_the_text() {
    let places = Places::new();
    places.put_stored(text(STORED));
    let found = places.store().find();
    let said = format!("{found:?} {:?}", found.at_start());
    assert!(said.contains(STORED));
    let speaks = said.contains(TOKEN) || said.contains("rss1.");
    assert!(!speaks, "the text or its token is said");
}

/// The file above, why in a sentence of the program, and what the system said below
/// it: there only where the sentence announces it.
#[test]
fn an_unusable_file_is_named_with_its_reason() {
    let shown = "/config/a\u{fffd}b/relay_setup".to_owned();
    let denied = Unusable::Io(io::ErrorKind::PermissionDenied);
    let setup = Unusable::Setup;
    for (why, sentence, words) in [
        (Unusable::NotYours, Text::SettingNotYours, None),
        (Unusable::OpenToOthers, Text::SettingOpenToOthers, None),
        (Unusable::NotAFile, Text::SettingNotAFile, None),
        (Unusable::TooLong, Text::SetupTooLong, None),
        (Unusable::Utf16, Text::SettingUtf16, None),
        (Unusable::NotText, Text::SettingNotText, None),
        (denied, Text::SettingNotRead, Some("permission denied")),
        (setup(SetupError::AnInvite), Text::SetupAnInvite, None),
        (setup(SetupError::NotASetupText), Text::SetupNotOne, None),
        (setup(SetupError::Damaged), Text::SetupDamaged, None),
        (
            setup(SetupError::UnsupportedVersion(9)),
            Text::SetupNewer,
            None,
        ),
        (setup(SetupError::TooLong), Text::SetupTooLong, None),
    ] {
        let words: Vec<_> = words.into_iter().map(str::to_owned).collect();
        let announces = sentence.in_language(Language::En).ends_with("reason:");
        assert_eq!(announces, !words.is_empty(), "{sentence:?}");
        let found = Found::StoredUnusable {
            file: PathBuf::from("/config/a\nb/relay_setup"),
            why,
        };
        let (SetupAtStart::Problem(problem), beside) = found.at_start() else {
            panic!("no problem: {found:?}");
        };
        let expected = (false, shown.clone(), sentence, words.clone());
        assert_eq!(said(&problem), expected);
        assert!(beside.is_empty(), "nobody looked there");
        let Found::StoredUnusable { why, .. } = found else {
            unreachable!();
        };
        let found = Found::Nothing {
            beside: Beside::Unusable(why),
        };
        let (SetupAtStart::Problem(problem), beside) = found.at_start() else {
            panic!("no problem: {found:?}");
        };
        let expected = (true, String::new(), sentence, words);
        assert_eq!(said(&problem), expected);
        assert_eq!(beside.iter().map(said).collect::<Vec<_>>(), [expected]);
    }
}

#[test]
fn what_others_can_do_with_the_file_beside_is_said() {
    let read = Text::BesideCanBeRead;
    let change = Text::BesideCanBeChanged;
    for (read_it, write_it, in_force, while_stored) in [
        (true, false, &[read][..], &[read][..]),
        // They choose no relay as long as another text is in force.
        (false, true, &[change], &[]),
        (true, true, &[read, change], &[read]),
    ] {
        for (source, expected) in [
            (Source::BesideProgram, in_force),
            (Source::Stored, while_stored),
        ] {
            let places = Places::new();
            places.put_stored(text(STORED));
            let Found::Setup { setup, .. } = places.store().find() else {
                panic!("no setup");
            };
            let found = Found::Setup {
                setup,
                source,
                beside: Beside::OpenToOthers {
                    read: read_it,
                    write: write_it,
                },
            };
            let sentences: Vec<_> = found.at_start().1.iter().map(said).collect();
            let of_none = |text: &Text| (false, String::new(), *text, vec![]);
            let expected: Vec<_> = expected.iter().map(of_none).collect();
            assert_eq!(sentences, expected, "{source:?}");
        }
    }
}

/// The stored text goes whatever becomes of the rest of it: that is the one the next
/// start would use, with its access token.
#[cfg(unix)]
#[test]
fn forget_removes_the_stored_text_even_if_a_leftover_stays() {
    let places = Places::new();
    places.store().store(&text(STORED)).unwrap();
    // The directory can be written, but not listed: a leftover cannot be found.
    allow(&places.folder(), 0o300);
    let failed = places.store().forget();
    allow(&places.folder(), 0o700);
    assert!(!places.stored().exists());
    // Root can list any.
    assert!(
        failed.is_err() || rustix::process::geteuid().is_root(),
        "it said nothing"
    );
}
