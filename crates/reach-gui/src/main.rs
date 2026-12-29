//! The executable `reachshell-app`.
#![forbid(unsafe_code)]
// In every profile: no console window beside the app's own.
#![windows_subsystem = "windows"]

use std::process::ExitCode;

fn main() -> ExitCode {
    reach_gui::run()
}
