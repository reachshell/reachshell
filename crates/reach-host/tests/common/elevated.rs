//! For the tests that need an elevated process, on Windows: those of the runner
//! and those of `tests/elevated.rs`.

use std::io::{self, Write as _};
use std::path::Path;
use std::process::Command;

/// Says that a test did its checks, or that it did not because this process is
/// not elevated, past the capture of the test runner. Where
/// `REQUIRE_ELEVATED_TESTS` is set not to be elevated is a failure.
///
/// The label tests of `reach-transfer` have one of their own: that crate knows
/// nothing of this one, and is not to have a function for tests in what it gives
/// to others.
pub fn elevated(elevated: bool) -> bool {
    let asked = std::env::var_os("REQUIRE_ELEVATED_TESTS").is_some();
    assert!(elevated || !asked, "this process is not elevated");
    let said: &[u8] = if elevated {
        b"as elevated: checked\n"
    } else {
        b"SKIPPED: this process is not elevated\n"
    };
    io::stderr().write_all(said).unwrap();
    elevated
}

pub fn junction(at: &Path, to: &Path) {
    let made = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([at, to])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
}
