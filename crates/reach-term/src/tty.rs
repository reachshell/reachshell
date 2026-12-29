//! Terminal mode shows the live view and takes the disconnect control on the
//! terminal, so it runs only on one (security invariant 5).

use std::io::IsTerminal;

use crate::view::{NOT_INTERACTIVE, TOO_NARROW};

/// The narrowest terminal in which terminal mode starts. The live view wraps
/// its lines itself for this width; a narrower terminal would wrap them again,
/// and the rest of a long line of untrusted text would start without its
/// marker.
pub const MIN_COLUMNS: u16 = 80;

/// Standard input or standard output is not a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotInteractive;

impl std::fmt::Display for NotInteractive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NOT_INTERACTIVE)
    }
}

impl std::error::Error for NotInteractive {}

/// The terminal is narrower than [`MIN_COLUMNS`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooNarrow;

impl std::fmt::Display for TooNarrow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(TOO_NARROW)
    }
}

impl std::error::Error for TooNarrow {}

/// Whether a terminal of this many columns is wide enough. `None`, a terminal
/// that does not say, passes.
///
/// # Errors
///
/// [`TooNarrow`].
pub fn require_width(columns: Option<u16>) -> Result<(), TooNarrow> {
    match columns {
        Some(columns) if columns < MIN_COLUMNS => Err(TooNarrow),
        _ => Ok(()),
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    /// Under a test runner that has no terminal, as in CI, this is a refusal.
    #[test]
    fn invariant_5_the_streams_of_this_process_are_what_is_checked() {
        let stdin = std::io::stdin().is_terminal();
        let stdout = std::io::stdout().is_terminal();
        assert_eq!(check_terminal(), require_interactive(stdin, stdout));
    }

    #[test]
    fn a_terminal_under_80_columns_is_too_narrow() {
        assert_eq!(require_width(Some(MIN_COLUMNS - 1)), Err(TooNarrow));
        assert_eq!(require_width(Some(1)), Err(TooNarrow));
        assert_eq!(require_width(Some(80)), Ok(()));
        assert_eq!(require_width(Some(u16::MAX)), Ok(()));
        assert_eq!(require_width(None), Ok(()));
    }
}
