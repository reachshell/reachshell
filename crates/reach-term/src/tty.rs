//! Terminal mode shows the live view and takes the disconnect control on the
//! terminal, so it runs only on one (security invariant 5).

use std::io::IsTerminal;

/// Standard input or standard output is not a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotInteractive;

/// Said by a host program that will not start.
const NOT_INTERACTIVE: &str = "reachshell shows you everything the helper does and lets you stop \
it. For that it must run in a terminal window, without input or output redirected.";

impl std::fmt::Display for NotInteractive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NOT_INTERACTIVE)
    }
}

impl std::error::Error for NotInteractive {}

/// Whether terminal mode may start.
///
/// # Errors
///
/// [`NotInteractive`] unless both are terminals.
pub fn require_interactive(stdin_is_tty: bool, stdout_is_tty: bool) -> Result<(), NotInteractive> {
    if stdin_is_tty && stdout_is_tty {
        Ok(())
    } else {
        Err(NotInteractive)
    }
}

/// [`require_interactive`] for the standard input and output of this process.
/// The executable calls this before it starts a host.
///
/// # Errors
///
/// As [`require_interactive`].
pub fn check_terminal() -> Result<(), NotInteractive> {
    require_interactive(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    )
}
