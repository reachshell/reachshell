//! What `reachshell` itself says. A stream that is closed is not an error here
//! and never a panic.

use std::fmt::Display;
use std::io::Write;
use std::process::ExitCode;

use reach_proto::limits::EXIT_REACHSHELL_ERROR;
use reach_term::in_line;

/// One line on standard output.
pub(crate) fn say(line: impl Display) {
    let mut to = std::io::stdout().lock();
    let _ = writeln!(to, "{line}").and_then(|()| to.flush());
}

/// One line on standard error, whatever the message holds: part of it may be
/// what a session process or a file said, and none of it steers the terminal.
pub(crate) fn complain(message: impl Display) {
    let message = in_line(&message.to_string().replace(['\r', '\n'], " "));
    let _ = writeln!(std::io::stderr().lock(), "reachshell: {message}");
}

/// A failure of `reachshell` itself: one line and exit code 125.
pub(crate) fn fail(message: impl Display) -> ExitCode {
    complain(message);
    ExitCode::from(EXIT_REACHSHELL_ERROR)
}
