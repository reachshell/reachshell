//! `setup-text`: the text that tells a host person's app which relay to use.
//! It holds the access token of the relay, so it goes to standard output or
//! into the file asked for, and nowhere else.

use std::fs::{self, File};
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

use reach_proto::setup::RelaySetup;
use zeroize::Zeroizing;

use crate::cli::SetupTextArgs;
use crate::{output, platform};

const WHO_MAY_HAVE_IT: &str = "whoever gets this text can use the relay; it gives no access to \
any computer";

pub(crate) fn run(args: SetupTextArgs) -> ExitCode {
    let (relay, access_token) = match args.relay.resolve() {
        Ok(relay) => relay,
        Err(why) => return output::fail(why),
    };
    let warning = warning(access_token.is_some(), io::stdout().is_terminal());
    let text = RelaySetup {
        relay,
        access_token,
    }
    .encode();
    let written = match &args.output {
        Some(file) => write_new(file, &text),
        None => write_line(io::stdout().lock(), &text)
            .map_err(|error| format!("the setup text cannot be written: {error}")),
    };
    if let Err(why) = written {
        return output::fail(why);
    }
    if let Some(warning) = warning {
        output::complain(warning);
    }
    ExitCode::SUCCESS
}

/// What to say beside a text that has a token in it, to a person at a terminal.
fn warning(has_token: bool, on_a_terminal: bool) -> Option<&'static str> {
    (has_token && on_a_terminal).then_some(WHO_MAY_HAVE_IT)
}

/// `text` and one newline, in one write from a buffer that is wiped. A line
/// that ends in its newline passes the buffer of standard output by, which would
/// keep it.
fn write_line(mut to: impl Write, text: &str) -> io::Result<()> {
    let mut line = Zeroizing::new(String::with_capacity(text.len() + 1));
    line.push_str(text);
    line.push('\n');
    to.write_all(line.as_bytes())?;
    to.flush()
}

/// `text` as the one line of a file that was not there, on the disk before this
/// returns. A file that could not be filled is removed, or named to be.
fn write_new(file: &Path, text: &str) -> Result<(), String> {
    write_new_synced(file, text, |made| made.sync_all())
}

/// [`write_new`], with the step that brings the file to the disk, which a test
/// makes fail. It takes the file, so that it is closed before any removal.
fn write_new_synced(
    file: &Path,
    text: &str,
    sync: impl FnOnce(File) -> io::Result<()>,
) -> Result<(), String> {
    let shown = file.display();
    let made = platform::create_private(file)
        .map_err(|error| format!("the file {shown} cannot be made: {error}"))?;
    let filled = write_line(&made, text).and_then(|()| sync(made));
    filled.map_err(|error| {
        let left = match fs::remove_file(file) {
            Ok(()) => "",
            Err(_) => "; it may hold part of the text and cannot be removed: remove it by hand",
        };
        format!("the file {shown} cannot be written: {error}{left}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_may_have_it_is_said_of_a_token_on_a_terminal() {
        assert_eq!(warning(true, true), Some(WHO_MAY_HAVE_IT));
        for (has_token, on_a_terminal) in [(true, false), (false, true), (false, false)] {
            assert_eq!(warning(has_token, on_a_terminal), None);
        }
    }

    /// A full or a network file system may say only now that it kept nothing.
    #[test]
    fn a_file_that_does_not_reach_the_disk_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("file");
        let why =
            write_new_synced(&file, "the-text", |_| Err(io::Error::other("no room"))).unwrap_err();
        assert!(why.contains("cannot be written: no room"), "{why}");
        assert!(
            !why.contains("by hand") && !why.contains("the-text"),
            "{why}"
        );
        assert!(!file.exists());
    }

    #[test]
    fn a_file_that_cannot_be_removed_either_is_named_for_removal() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("file");
        let why = write_new_synced(&file, "the-text", |made| {
            // A directory in its place is what no removal of a file takes.
            drop(made);
            fs::remove_file(&file)?;
            fs::create_dir(&file)?;
            Err(io::Error::other("no room"))
        })
        .unwrap_err();
        assert!(why.contains("remove it by hand"), "{why}");
        assert!(!why.contains("the-text"), "{why}");
    }
}
