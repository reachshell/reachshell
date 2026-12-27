//! The `reachshell` executable: the helper's commands, the relay and the host's
//! terminal mode. Argument parsing and wiring only.
#![forbid(unsafe_code)]

mod cli;
mod cmd;
mod output;
mod paths;
mod platform;

use std::process::ExitCode;

fn main() -> ExitCode {
    match cli::parse() {
        Ok(command) => cmd::run(command),
        Err(code) => code,
    }
}
