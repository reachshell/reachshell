//! Stands in for the app's settings: the relay comes from the file beside the
//! program and from nowhere else, read once at start. The store of `reach-app`
//! takes its place later in milestone 3.
//!
//! The file can hold an access token. Nothing here says what is in it: every
//! problem is one of the app's sentences.

use std::io::{self, Read};
use std::path::Path;

use reach_app::{SetupAtStart, Source, Text, relay_of};
use reach_proto::setup::{RelaySetup, SetupError};
use zeroize::Zeroizing;

use crate::platform;

/// How the file is called.
const NAME: &str = "reachshell-setup.txt";

/// The most that is read of it, in bytes.
const MAX_SETTING_FILE_LEN: usize = 4096;

/// What the file beside this program says: for the app, and for its driver.
pub(crate) fn beside_the_program() -> (SetupAtStart, Option<RelaySetup>) {
    let program = std::env::current_exe().ok();
    match program.as_deref().and_then(platform::folder_of) {
        Some(folder) => in_folder(folder),
        None => (SetupAtStart::Missing, None),
    }
}

fn in_folder(folder: &Path) -> (SetupAtStart, Option<RelaySetup>) {
    match read(&folder.join(NAME)) {
        Ok(Some(setup)) => {
            let relay = relay_of(&setup, Source::BesideProgram);
            (SetupAtStart::Ready(relay), Some(setup))
        }
        Ok(None) => (SetupAtStart::Missing, None),
        Err(sentence) => {
            let rows = Vec::new();
            (SetupAtStart::Problem { sentence, rows }, None)
        }
    }
}

/// None if there is no such file. That one is there and cannot be used is never
/// passed over in silence.
fn read(path: &Path) -> Result<Option<RelaySetup>, Text> {
    let file = match platform::open_no_link(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Text::SetupNotOne),
    };
    setup_in(file).map(Some)
}

fn setup_in(content: impl Read) -> Result<RelaySetup, Text> {
    // As large as it can get, so that no copy of a token stays behind when it grows.
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_SETTING_FILE_LEN + 1));
    let mut limited = content.take(MAX_SETTING_FILE_LEN as u64 + 1);
    if limited.read_to_end(&mut bytes).is_err() {
        return Err(Text::SetupNotOne);
    }
    if bytes.len() > MAX_SETTING_FILE_LEN {
        return Err(Text::SetupTooLong);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Text::SetupNotOne)?;
    RelaySetup::decode(text).map_err(sentence)
}

fn sentence(error: SetupError) -> Text {
    match error {
        SetupError::AnInvite => Text::SetupAnInvite,
        SetupError::NotASetupText => Text::SetupNotOne,
        SetupError::Damaged => Text::SetupDamaged,
        SetupError::UnsupportedVersion(_) => Text::SetupNewer,
        SetupError::TooLong => Text::SetupTooLong,
        SetupError::BadRelay(_) => Text::SetupBadRelay,
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::ids::{AccessToken, RelayUrl};

    use super::*;

    const TOKEN: &str = "a-token-of-a-test";

    fn text() -> String {
        let setup = RelaySetup {
            relay: RelayUrl::parse("wss://relay.example/path").unwrap(),
            access_token: Some(AccessToken::parse(TOKEN).unwrap()),
        };
        setup.encode().to_string()
    }

    /// The folder with this file in it.
    fn with(content: &[u8]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(NAME), content).unwrap();
        folder
    }

    fn problem(folder: &Path) -> Text {
        match in_folder(folder) {
            (SetupAtStart::Problem { sentence, rows }, None) => {
                assert!(rows.is_empty());
                sentence
            }
            (other, _) => panic!("no problem: {other:?}"),
        }
    }

    #[test]
    fn a_setup_text_beside_the_program_names_the_relay() {
        let folder = with(format!("{}\r\n", text()).as_bytes());
        let (at_start, setup) = in_folder(folder.path());
        assert!(!format!("{at_start:?}").contains(TOKEN));
        let SetupAtStart::Ready(relay) = at_start else {
            panic!("not ready");
        };
        assert_eq!(relay.host_and_port.as_str(), "relay.example");
        assert!(relay.has_token);
        assert_eq!(relay.source, Source::BesideProgram);
        let setup = setup.unwrap();
        assert_eq!(setup.relay.as_str(), "wss://relay.example/path");
        assert!(setup.access_token.unwrap().expose() == TOKEN);
    }

    #[test]
    fn without_the_file_there_is_no_relay_and_no_problem() {
        let folder = tempfile::tempdir().unwrap();
        assert!(matches!(
            in_folder(folder.path()),
            (SetupAtStart::Missing, None)
        ));
    }

    #[test]
    fn a_file_that_cannot_be_used_is_said_and_gives_no_relay() {
        let mut cut = text();
        cut.pop();
        let bad_relay = "rss9.AAAA";
        for (content, says) in [
            (cut.as_bytes(), Text::SetupDamaged),
            (b"rs1.AAAA", Text::SetupAnInvite),
            (bad_relay.as_bytes(), Text::SetupNewer),
            (b"", Text::SetupNotOne),
            (b"hello", Text::SetupNotOne),
            (b"\xff\xfer\0s\0s\0", Text::SetupNotOne),
        ] {
            assert_eq!(problem(with(content).path()), says);
        }
    }

    /// A file can grow while it is read, or say that it is shorter than it is.
    #[test]
    fn no_more_than_4_kib_are_read_however_much_there_is() {
        struct Endless(usize);
        impl Read for Endless {
            fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
                to.fill(b' ');
                self.0 += to.len();
                assert!(self.0 <= 4097, "read on");
                Ok(to.len())
            }
        }
        assert_eq!(setup_in(Endless(0)).unwrap_err(), Text::SetupTooLong);
    }

    /// A setup text can be followed by any number of blanks, which the parser
    /// ignores.
    #[test]
    fn a_file_of_more_than_4_kib_is_refused() {
        let filled_to = |length: usize| {
            let mut content = text();
            content.extend(std::iter::repeat_n(' ', length - content.len()));
            with(content.as_bytes())
        };
        let (at_start, _) = in_folder(filled_to(4096).path());
        assert!(matches!(at_start, SetupAtStart::Ready(_)));
        assert_eq!(problem(filled_to(4097).path()), Text::SetupTooLong);
    }

    #[test]
    fn what_is_no_file_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(NAME)).unwrap();
        assert_eq!(problem(folder.path()), Text::SetupNotOne);
    }

    /// Windows lets not everybody make a link; there its flag is that of the other
    /// files the program reads.
    #[test]
    fn a_link_is_not_followed() {
        let real = with(text().as_bytes());
        let folder = tempfile::tempdir().unwrap();
        let link = folder.path().join(NAME);
        if platform::testing::link(&real.path().join(NAME), &link).is_err() {
            if cfg!(windows) {
                return;
            }
            panic!("no link could be made");
        }
        assert_eq!(problem(folder.path()), Text::SetupNotOne);
        // Nor one that leads nowhere taken for no file.
        drop(real);
        assert_eq!(problem(folder.path()), Text::SetupNotOne);
    }
}
