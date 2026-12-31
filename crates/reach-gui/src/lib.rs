//! The window of the app: draws the state of `reach-app` with `egui`. The
//! executable `reachshell-app` is [`run`] and nothing else.

// The window is given a driver, and with it screens to draw, later in milestone 3.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the window has no driver to draw for yet")
)]
mod draw;
mod platform;
mod window;

use std::io::Write as _;
use std::process::ExitCode;

/// The app, from its first statement to its exit code: 0, or 2 for an argument
/// it does not take, no display, or no window.
pub fn run() -> ExitCode {
    // Before anything else: what is loaded later has to come from the system.
    platform::search_system_libraries_only();

    // No argument starts the app in another way than a double-click does, so
    // that none can start it hidden (invariant 5).
    let mut arguments = std::env::args_os().skip(1);
    match (arguments.next(), arguments.next()) {
        (None, _) => {}
        (Some(argument), None) if argument == "--version" => {
            // Nobody may be reading, which is no reason to panic.
            let _ = writeln!(
                std::io::stdout(),
                "reachshell-app {}",
                env!("CARGO_PKG_VERSION")
            );
            return ExitCode::SUCCESS;
        }
        _ => return refuse("reachshell-app takes no argument except --version."),
    }

    if !platform::has_display() {
        return refuse(
            "reachshell-app needs a desktop to open its window on, and there is none here. \
             In a terminal, use: reachshell host --no-gui",
        );
    }

    let window = eframe::run_native(
        window::TITLE,
        platform::native_options(window::viewport()),
        Box::new(|_| Ok(Box::new(window::Window::default()))),
    );
    match window {
        Ok(()) => ExitCode::SUCCESS,
        // The reason is text of the system's or of a driver's, and is not shown.
        Err(_) => refuse("reachshell-app could not open its window."),
    }
}

/// One line on standard error, and the exit code for it.
fn refuse(line: &str) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "{line}");
    ExitCode::from(2)
}

/// What the tests' helper programs need of this crate
/// (docs/engineering/testing.md).
#[doc(hidden)]
pub mod testing {
    /// As the app does it, in its first statement.
    pub fn search_system_libraries_only() {
        crate::platform::search_system_libraries_only();
    }

    /// How the app sets up its renderer, printed.
    #[must_use]
    pub fn renderer_setup() -> String {
        crate::platform::renderer_setup_printed()
    }
}
