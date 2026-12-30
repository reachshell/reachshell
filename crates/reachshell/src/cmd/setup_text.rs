//! `setup-text`: the text that tells a host person's app which relay to use.
//! It holds the access token of the relay, so it goes to standard output or
//! into the file asked for, and nowhere else.

use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

use reach_proto::setup::RelaySetup;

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

fn write_line(mut to: impl Write, text: &str) -> io::Result<()> {
    to.write_all(text.as_bytes())?;
    to.write_all(b"\n")?;
    to.flush()
}

/// `text` as the one line of a file that was not there. A file that could not
/// be filled is removed.
fn write_new(file: &Path, text: &str) -> Result<(), String> {
    let shown = file.display();
    let made = platform::create_private(file)
        .map_err(|error| format!("the file {shown} cannot be made: {error}"))?;
    write_line(made, text).map_err(|error| {
        let _ = fs::remove_file(file);
        format!("the file {shown} cannot be written: {error}")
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
}
