//! The window of the app: draws the state of `reach-app` with `egui`. The
//! executable `reachshell-app` is [`run`] and nothing else.

mod app;
mod draw;
mod life;
mod platform;
mod setup_file;
mod window;

use std::ffi::OsString;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use reach_app::{App, CLOSE_TIMEOUT, Driver, Language, RealHosts, SetupAtStart, Start};
use reach_proto::setup::RelaySetup;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use app::Window;
use life::{Ending, Instance};

const NO_ARGUMENT: &str = "reachshell-app takes no argument except --version.";
const NOT_AS_ROOT: &str = "reachshell-app does not run as root. In a terminal, use: \
     sudo reachshell host --no-gui";
const NO_DISPLAY: &str = "reachshell-app needs a desktop to open its window on, and there is none \
     here. In a terminal, use: reachshell host --no-gui";
const NO_WINDOW: &str = "reachshell-app could not open its window.";

/// Effects that wait for the window. It takes them in every frame, and the driver
/// keeps the newest of each kind besides.
const EFFECTS: usize = 16;

/// The app, from its first statement to its exit code: 0, or 2 for an argument
/// it does not take, for root, no display, or no window.
pub fn run() -> ExitCode {
    // Before anything else: what is loaded later has to come from the system.
    platform::search_system_libraries_only();

    match asked(std::env::args_os().skip(1)) {
        Asked::Window => {}
        Asked::Version => {
            // Nobody may be reading, which is no reason to panic.
            let _ = writeln!(
                std::io::stdout(),
                "reachshell-app {}",
                env!("CARGO_PKG_VERSION")
            );
            return ExitCode::SUCCESS;
        }
        Asked::Refused(reason) => return refuse(reason),
    }
    // Before anything is read or written in a home that can be somebody else's.
    if platform::is_root() {
        return refuse(NOT_AS_ROOT);
    }
    if !platform::has_display() {
        return refuse(NO_DISPLAY);
    }
    match open() {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => refuse(reason),
    }
}

enum Asked {
    Window,
    Version,
    Refused(&'static str),
}

/// What the arguments ask for. None starts the app in another way than a
/// double-click does, so that none can start it hidden (invariant 5).
fn asked(mut arguments: impl Iterator<Item = OsString>) -> Asked {
    match (arguments.next(), arguments.next()) {
        (None, _) => Asked::Window,
        (Some(argument), None) if argument == "--version" => Asked::Version,
        _ => Asked::Refused(NO_ARGUMENT),
    }
}

/// Says why there is no window, and gives the exit code for it.
fn refuse(reason: &'static str) -> ExitCode {
    platform::say_no_window(reason);
    ExitCode::from(2)
}

/// Opens the window with a driver behind it, and returns when both are over. An
/// error says why there was no window.
fn open() -> Result<(), &'static str> {
    let runtime = Runtime::new().map_err(|_| NO_WINDOW)?;
    let inside = runtime.enter();
    let config_dir = reach_host::config_dir();
    let instance = config_dir.map_or(Instance::CannotLock, |dir| life::lock_instance(&dir));
    let (app, setup) = match instance {
        Instance::AlreadyOpen => (App::already_open(Language::En), None),
        Instance::Held(_) | Instance::CannotLock => {
            let (at_start, setup) = setup_file::beside_the_program();
            (
                App::new(
                    start(at_start, log_folder(reach_host::state_dir())),
                    Instant::now(),
                ),
                setup,
            )
        }
    };

    let window: Arc<OnceLock<egui::Context>> = Arc::default();
    let woken = window.clone();
    let wake = move || {
        // Until the window is there, nobody has to be woken: its first frame comes
        // by itself.
        if let Some(window) = woken.get() {
            window.request_repaint();
        }
    };
    let (driver, effects) = drive(app, setup, wake).map_err(|_| NO_WINDOW)?;
    let ending = Ending::new(driver.clone(), CLOSE_TIMEOUT);
    let drawn = Window::new(driver, effects, ending.clone());
    let ran = eframe::run_native(
        window::TITLE,
        platform::native_options(window::viewport()),
        Box::new(move |created| {
            let _ = window.set(created.egui_ctx.clone());
            Ok(Box::new(drawn))
        }),
    );
    // For whatever reason it returned.
    ending.end();
    drop(inside);
    // What still waits for the relay or a disk does not hold the program.
    runtime.shutdown_background();
    // Until here no other app of this user starts a host.
    drop(instance);
    outcome(&ran)
}

/// What there is to say of a window that is over.
fn outcome(ran: &eframe::Result) -> Result<(), &'static str> {
    match ran {
        Ok(()) => Ok(()),
        // The reason is text of the system's or of a driver's, and is not shown.
        Err(_) => Err(NO_WINDOW),
    }
}

/// The app with this relay, before its first screen.
fn start(setup: SetupAtStart, log_folder: PathBuf) -> Start {
    Start {
        language: Language::En,
        setup,
        beside_note: None,
        elevated: reach_host::is_elevated(),
        can_elevate: false,
        shows_folder: platform::shows_folder(),
        log_folder,
        version: env!("CARGO_PKG_VERSION"),
        watch_frames: true,
    }
}

/// The folder of the audit logs. Where the system does not say where this user's
/// files are it is one that no system can make, so that no host starts, and the
/// screen says why: a relative one would lie wherever the app was started.
fn log_folder(state_dir: Option<PathBuf>) -> PathBuf {
    state_dir.map_or_else(
        || PathBuf::from("\0"),
        |dir| dir.join("reachshell").join("audit"),
    )
}

/// The driver of the app and what it has for the window, with every way the program
/// can end looked after. On the runtime that this is called in.
fn drive(
    app: App,
    setup: Option<RelaySetup>,
    wake: impl Fn() + Send + Sync + 'static,
) -> std::io::Result<(Driver, mpsc::Receiver<reach_app::Effect>)> {
    let (to_window, effects) = mpsc::channel(EFFECTS);
    let hosts = RealHosts::of(&app);
    let driver = Driver::spawn(app, hosts, setup, to_window, wake);
    // No host can have been started: nobody has seen a screen yet.
    life::install(&driver)?;
    Ok((driver, effects))
}

/// What the tests' helper programs need of this crate
/// (docs/engineering/testing.md).
#[doc(hidden)]
pub mod testing {
    use std::path::PathBuf;
    use std::time::Instant;

    use reach_app::{App, Driver, SetupAtStart, Source, relay_of};
    use reach_proto::setup::RelaySetup;

    /// The driver of the app over real hosts at this relay, with the ways the
    /// program can end looked after as the app does it, and no window: whoever
    /// calls plays its part. Until they say that they drew a frame, the driver
    /// ends a session as it does for a window that hangs. Call it once in a
    /// program, inside a runtime.
    ///
    /// # Panics
    ///
    /// If an end cannot be looked after.
    #[must_use]
    #[allow(clippy::expect_used)] // A helper program of a test.
    pub fn run_without_a_window(setup: RelaySetup, audit_dir: PathBuf) -> Driver {
        let relay = relay_of(&setup, Source::BesideProgram);
        let start = crate::start(SetupAtStart::Ready(relay), audit_dir);
        let app = App::new(start, Instant::now());
        let (driver, mut effects) =
            crate::drive(app, Some(setup), || {}).expect("a way to end cannot be set up");
        // Taken and not carried out, `Exit` included: like a window that hangs.
        std::thread::spawn(move || while effects.blocking_recv().is_some() {});
        driver
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_cannot_open_is_said() {
        assert_eq!(outcome(&Ok(())), Ok(()));
        let failed = eframe::Error::AppCreation("/home/anna/a driver's words".into());
        assert_eq!(
            outcome(&Err(failed)),
            Err("reachshell-app could not open its window.")
        );
    }

    #[test]
    fn a_refused_argument_is_said_without_the_argument() {
        let asks = |arguments: &[&str]| asked(arguments.iter().map(OsString::from));
        assert!(matches!(asks(&[]), Asked::Window));
        assert!(matches!(asks(&["--version"]), Asked::Version));
        for refused in [
            &["/home/anna/dropped.txt"][..],
            &["--minimized"],
            &[""],
            &["--version", "x"],
            &["x", "--version"],
        ] {
            let Asked::Refused(reason) = asks(refused) else {
                panic!("taken: {refused:?}");
            };
            assert_eq!(reason, "reachshell-app takes no argument except --version.");
        }
    }

    /// The audit log has no other place to go.
    #[test]
    fn no_folder_can_be_made_where_the_system_names_none() {
        let place = tempfile::tempdir().unwrap();
        let named = log_folder(Some(place.path().to_owned()));
        assert_eq!(named, place.path().join("reachshell").join("audit"));
        assert!(std::fs::create_dir_all(log_folder(None)).is_err());
    }
}
