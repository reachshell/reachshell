//! The window of the app: draws the state of `reach-app` with `egui`. The
//! executable `reachshell-app` is [`run`] and nothing else.

mod app;
mod command_line;
mod draw;
mod life;
mod platform;
mod settings;
mod window;

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use reach_app::{
    App, CLOSE_TIMEOUT, CommandLine, Driver, Helpers, Hosts, Language, RealHelpers, RealHosts,
    SetupAtStart, Shipped, Start, Store,
};
use reach_proto::setup::RelaySetup;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;

use app::Window;
use command_line::Places;
use life::{Ending, Instance, Restart};
use settings::Settings;
use window::FileManager;

const NO_ARGUMENT: &str = "reachshell-app takes no argument except --version.";
const NOT_AS_ROOT: &str = "reachshell-app does not run as root. In a terminal, use: \
     sudo reachshell host --no-gui";
const NO_DISPLAY: &str = "reachshell-app needs a desktop to open its window on, and there is none \
     here. In a terminal, use: reachshell host --no-gui";
const NO_WINDOW: &str = "reachshell-app could not open its window.";
const WINDOW_LOST: &str = "reachshell-app lost its window and has ended. If there was a session \
     in it, it is disconnected.";

/// The exit code of an app that had no window, or has it no more.
const NO_WINDOW_CODE: u8 = 2;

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
    let over = open();
    if let Some(sentence) = over.sentence() {
        platform::say_no_window(sentence);
    }
    match over {
        Over::Closed => ExitCode::SUCCESS,
        Over::NeverOpened | Over::Lost => ExitCode::from(NO_WINDOW_CODE),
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
    ExitCode::from(NO_WINDOW_CODE)
}

/// Opens the window with a driver behind it, and returns when both are over.
fn open() -> Over {
    let Ok(runtime) = Runtime::new() else {
        return Over::NeverOpened;
    };
    let inside = runtime.enter();
    let config_dir = reach_host::config_dir();
    let instance = life::instance_for(config_dir.as_deref());
    let program = std::env::current_exe().ok();
    let program_dir = program.as_deref().and_then(reach_app::folder_of);
    let store = Store::new(config_dir.clone(), program_dir.map(Path::to_owned));
    let state_dir = reach_host::state_dir();
    let system = sys_locale::get_locale();
    let app_dir = program.as_deref().and_then(Path::parent);
    let places = Places::of(app_dir, reach_host::is_elevated());
    let command_line = places.look();
    let around = Around {
        app_path: program.as_deref(),
        config_dir: config_dir.as_deref(),
        state_dir: state_dir.as_deref(),
        command_line,
        system: system.as_deref(),
        elevated: reach_host::is_elevated(),
    };
    let (app, setup, helpers) = put_together(&store, &instance, around);

    let window: Arc<OnceLock<egui::Context>> = Arc::default();
    let woken = window.clone();
    let wake = move || {
        // Until the window is there, nobody has to be woken: its first frame comes
        // by itself.
        if let Some(window) = woken.get() {
            window.request_repaint();
        }
    };
    let hosts = RealHosts::of(&app);
    let Ok((driver, effects)) = drive(app, hosts, helpers, setup, wake) else {
        return Over::NeverOpened;
    };
    // Before the window: no host can have been started.
    let Ok(settings) = Settings::new(store, driver.clone(), places) else {
        return Over::NeverOpened;
    };
    let restart = Restart::new(config_dir, instance, platform::launch);
    let lock = restart.clone();
    let file_manager = FileManager::new(platform::show_folder);
    let toolkit = |drawn| {
        eframe::run_native(
            window::TITLE,
            platform::native_options(window::viewport()),
            Box::new(move |created| {
                let _ = window.set(created.egui_ctx.clone());
                Ok(Box::new(drawn))
            }),
        )
    };
    let over = run_window(
        driver,
        effects,
        settings,
        restart,
        file_manager,
        CLOSE_TIMEOUT,
        toolkit,
    );
    drop(inside);
    // What still waits for the relay or a disk does not hold the program. A
    // connection that is not closed yet goes with the runtime, in moments.
    runtime.shutdown_background();
    // Until here no other app of this user starts a host, unless this one gave the
    // lock up for it.
    drop(lock);
    over
}

/// What the system says of the app and its user.
struct Around<'a> {
    /// The app's own file.
    app_path: Option<&'a Path>,
    config_dir: Option<&'a Path>,
    state_dir: Option<&'a Path>,
    command_line: CommandLine,
    /// The language it names.
    system: Option<&'a str>,
    /// Whether the app has administrator rights.
    elevated: bool,
}

/// The app as it is first shown, what its driver starts hosts with, and its side of a
/// helper. It is apart from `open` so that a test can have all this without a window: the
/// program that sessions are started with is found in here and nowhere else.
fn put_together(
    store: &Store,
    instance: &Instance,
    around: Around<'_>,
) -> (App, Option<RelaySetup>, RealHelpers) {
    let shipped = around.app_path.map(platform::shipped);
    let side = HelperSide {
        program: shipped.unwrap_or(Shipped::Missing),
        runtime_dir: reach_app::sentence_runtime_dir(),
        elevated: around.elevated,
    };
    let helpers = sessions_with(&side, around.config_dir, around.state_dir);
    let (app, setup) = first(
        store,
        instance,
        log_folder(around.state_dir.map(Path::to_owned)),
        around.command_line,
        around.system,
        side,
    );
    (app, setup, helpers)
}

/// What the app's side of a helper goes by.
struct HelperSide {
    /// What its sessions are started with.
    program: Shipped,
    /// Where they are, for the sentence for the agent.
    runtime_dir: Option<PathBuf>,
    /// With administrator rights it offers no help, and reads no note and no log.
    elevated: bool,
}

/// The sessions of this user, of which each new one is started with the program that came
/// with the app. Without that none is started: nobody looks for another.
fn sessions_with(
    side: &HelperSide,
    config_dir: Option<&Path>,
    state_dir: Option<&Path>,
) -> RealHelpers {
    let program = match &side.program {
        Shipped::At(program) => Some(program.clone()),
        Shipped::Missing | Shipped::Translocated => None,
    };
    let home = platform::home_dir();
    RealHelpers::new(program, config_dir, state_dir, home, side.elevated)
}

/// The app as it is first shown, and what its driver starts hosts with. The only
/// look at the settings, before there is a window that would wait for the disk.
/// `system` is the language the system names, for a person who has chosen none.
fn first(
    store: &Store,
    instance: &Instance,
    log_folder: PathBuf,
    command_line: CommandLine,
    system: Option<&str>,
    side: HelperSide,
) -> (App, Option<RelaySetup>) {
    let of_system = || system.map_or(Language::En, Language::from_tag);
    let language = store.language().unwrap_or_else(of_system);
    if matches!(instance, Instance::AlreadyOpen) {
        return (App::already_open(language), None);
    }
    let found = store.find();
    let (setup, beside) = found.at_start();
    let start = Start {
        language,
        beside,
        command_line,
        helper_name: store.helper_name(),
        elevated: side.elevated,
        program: side.program,
        runtime_dir: side.runtime_dir,
        ..start(setup, log_folder)
    };
    (App::new(start, Instant::now()), found.into_setup())
}

/// How it ended with the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Over {
    /// It was closed.
    Closed,
    /// It never came to be.
    NeverOpened,
    /// It was there, and the system or a driver took it.
    Lost,
}

impl Over {
    /// What there is to say of it, once the host is over.
    fn sentence(self) -> Option<&'static str> {
        match self {
            Self::Closed => None,
            Self::NeverOpened => Some(NO_WINDOW),
            Self::Lost => Some(WINDOW_LOST),
        }
    }
}

/// Runs the window over this driver with `toolkit`, and disconnects and waits for
/// up to `limit` for the host, and then for the settings, for whatever reason that
/// returned.
fn run_window(
    driver: Driver,
    effects: mpsc::Receiver<reach_app::Effect>,
    settings: Settings,
    restart: Restart,
    file_manager: FileManager,
    limit: Duration,
    toolkit: impl FnOnce(Window) -> eframe::Result,
) -> Over {
    let ending = Ending::new(driver.clone(), settings.clone(), limit);
    let was_drawn = Arc::<AtomicBool>::default();
    let window = Window::new(
        driver,
        effects,
        settings,
        ending.clone(),
        restart,
        file_manager,
        was_drawn.clone(),
    );
    let ran = toolkit(window);
    ending.end();
    match ran {
        Ok(()) => Over::Closed,
        Err(_) if was_drawn.load(Ordering::SeqCst) => Over::Lost,
        // The reason is text of the system's or of a driver's, and is not shown.
        Err(_) => Over::NeverOpened,
    }
}

/// The app with this relay, before its first screen.
fn start(setup: SetupAtStart, log_folder: PathBuf) -> Start {
    Start {
        language: Language::En,
        setup,
        beside: Vec::new(),
        elevated: reach_host::is_elevated(),
        can_elevate: platform::can_elevate(),
        shows_folder: platform::shows_folder(),
        log_folder,
        command_line: CommandLine::NotShipped,
        search_path: platform::search_path(),
        version: env!("CARGO_PKG_VERSION"),
        watch_frames: true,
        helper_name: None,
        program: Shipped::Missing,
        runtime_dir: None,
        default_label: reach_app::default_label(),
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
    hosts: impl Hosts,
    helpers: impl Helpers,
    setup: Option<RelaySetup>,
    wake: impl Fn() + Send + Sync + 'static,
) -> std::io::Result<(Driver, mpsc::Receiver<reach_app::Effect>)> {
    let (to_window, effects) = mpsc::channel(EFFECTS);
    let driver = Driver::spawn(app, hosts, helpers, setup, to_window, wake);
    // No host can have been started: nobody has seen a screen yet.
    life::install(&driver)?;
    Ok((driver, effects))
}

/// What the tests' helper programs need of this crate
/// (docs/engineering/testing.md).
#[doc(hidden)]
pub mod testing {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use reach_app::{
        App, CLOSE_TIMEOUT, CommandLine, Driver, Effect, Elevation, Hosts, NoHelpers, NoHosts,
        RealHelpers, Removed, SetupAtStart, Source, Store, relay_of,
    };
    use reach_proto::setup::RelaySetup;
    use tokio::sync::mpsc;

    use crate::command_line::Places;
    use crate::life::{Instance, Restart};
    use crate::settings::Settings;
    use crate::window::FileManager;

    /// The driver of the app at this relay, over the hosts that `hosts` gives for
    /// it, with the ways the program can end looked after as the app does it, and
    /// no window: whoever calls plays its part. Until they say that they drew a frame, the driver
    /// ends a session as it does for a window that hangs. Call it once in a
    /// program, inside a runtime.
    ///
    /// # Panics
    ///
    /// If an end cannot be looked after.
    #[must_use]
    #[allow(clippy::expect_used)] // A helper program of a test.
    pub fn run_without_a_window<H: Hosts>(
        setup: RelaySetup,
        audit_dir: PathBuf,
        hosts: impl FnOnce(&App) -> H,
    ) -> Driver {
        let relay = relay_of(&setup, Source::BesideProgram);
        let start = crate::start(SetupAtStart::Ready(relay), audit_dir);
        let app = App::new(start, Instant::now());
        let hosts = hosts(&app);
        let (driver, mut effects) = crate::drive(app, hosts, NoHelpers, Some(setup), || {})
            .expect("a way to end cannot be set up");
        // Taken and not carried out, `Exit` included: like a window that hangs.
        std::thread::spawn(move || while effects.blocking_recv().is_some() {});
        driver
    }

    /// The app whose own file has this path as it is first shown, with its settings and
    /// logs below these two directories, the setup text that it starts with, and its side
    /// of a helper: as the app puts them together, but for the places.
    #[must_use]
    pub fn app_of_a_helper(
        app_path: &Path,
        config_dir: &Path,
        state_dir: &Path,
    ) -> (App, Option<RelaySetup>, RealHelpers) {
        app_with_rights(app_path, config_dir, state_dir, reach_host::is_elevated())
    }

    /// The same, where the system says this of its rights: only Windows has both answers
    /// for a test.
    #[must_use]
    pub fn app_with_rights(
        app_path: &Path,
        config_dir: &Path,
        state_dir: &Path,
        elevated: bool,
    ) -> (App, Option<RelaySetup>, RealHelpers) {
        let store = Store::new(Some(config_dir.to_owned()), None);
        let around = crate::Around {
            app_path: Some(app_path),
            config_dir: Some(config_dir),
            state_dir: Some(state_dir),
            command_line: CommandLine::NotShipped,
            system: None,
            elevated,
        };
        crate::put_together(&store, &Instance::CannotLock, around)
    }

    /// The driver of that app, with the ways the program can end looked after as the app
    /// does it, and what it has for the window, whose part the caller plays. It can start
    /// no host: none runs without a window by this. Call it once in a program, inside a
    /// runtime.
    ///
    /// # Errors
    ///
    /// An end cannot be looked after.
    pub fn gives_help(
        app_path: &Path,
        config_dir: &Path,
        state_dir: &Path,
    ) -> io::Result<(Driver, mpsc::Receiver<Effect>)> {
        let (app, setup, helpers) = app_of_a_helper(app_path, config_dir, state_dir);
        crate::drive(app, NoHosts, helpers, setup, || {})
    }

    /// What the app does when its window is gone, over this driver. There was none: what
    /// stands in for the toolkit returns at once.
    ///
    /// # Errors
    ///
    /// There is no thread for the settings.
    pub fn ends_with_its_window(driver: Driver, effects: mpsc::Receiver<Effect>) -> io::Result<()> {
        let settings = Settings::new(
            Store::new(None, None),
            driver.clone(),
            Places::of(None, false),
        )?;
        crate::run_window(
            driver,
            effects,
            settings,
            Restart::new(None, Instance::CannotLock, |_| Elevation::Refused),
            FileManager::new(|_| Ok(())),
            CLOSE_TIMEOUT,
            |_window| Ok(()),
        );
        Ok(())
    }

    /// As the app does it, in its first statement.
    pub fn search_system_libraries_only() {
        crate::platform::search_system_libraries_only();
    }

    /// Copies the program at `shipped` to `target`, as "Set up command line" does when the
    /// person knows of what is there. The search path stays as it is.
    ///
    /// # Errors
    ///
    /// It could not be done. What was there is there still.
    pub fn set_up_command_line(shipped: &Path, target: &Path) -> io::Result<()> {
        crate::command_line::set_up(shipped, target, true).map(drop)
    }

    /// Removes it, as "Remove command line" does. The search path stays as it is.
    ///
    /// # Errors
    ///
    /// It could not be looked at or removed.
    pub fn remove_command_line(
        shipped: &Path,
        target: &Path,
        although_other: bool,
    ) -> io::Result<Removed> {
        crate::command_line::remove(shipped, target, although_other)
    }

    /// How the app sets up its renderer, printed.
    #[must_use]
    pub fn renderer_setup() -> String {
        crate::platform::renderer_setup_printed()
    }
}

#[cfg(test)]
mod tests {
    use reach_app::{Action, NoHelpers, RelayAtStart, Screen, Text};

    use super::*;
    use crate::draw::scripted::{
        NeverStarted, Script, goes_to_work, scripted_host, setup, started,
    };

    const PATIENCE: Duration = Duration::from_secs(60);

    /// An app without its program.
    fn no_side() -> HelperSide {
        HelperSide {
            program: Shipped::Missing,
            runtime_dir: None,
            elevated: reach_host::is_elevated(),
        }
    }

    fn failed() -> eframe::Result {
        let words = "/home/anna/a driver's words";
        Err(eframe::Error::AppCreation(words.into()))
    }

    /// One frame, as the toolkit draws it.
    fn draw(window: &mut Window) {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = eframe::Frame::_new_kittest();
            eframe::App::logic(window, ui.ctx(), &mut frame);
            eframe::App::ui(window, ui, &mut frame);
        });
        output.textures_delta.clear();
    }

    /// Runs a window over a host that was started, with this in the place of the
    /// toolkit. When it returns the host has to be gone.
    async fn run_over_a_host(
        toolkit: impl FnOnce(Window) -> eframe::Result + Send + 'static,
    ) -> Over {
        run_over(PATIENCE, drop, toolkit).await
    }

    /// The same, after `before`, with an end that waits that long for the host. It
    /// need not be closed by then, but has to be disconnected.
    async fn run_over<T>(
        limit: Duration,
        before: impl FnOnce(Script) -> T,
        toolkit: impl FnOnce(Window) -> eframe::Result + Send + 'static,
    ) -> Over {
        let (mut script, hosts) = scripted_host();
        let (to_window, effects) = mpsc::channel(EFFECTS);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        let host = script.host().await;
        let _until_the_end = before(script);
        #[allow(clippy::disallowed_methods)] // A panic in it is what fails the test.
        let runs = tokio::task::spawn_blocking(move || {
            let settings =
                Settings::new(Store::new(None, None), driver.clone(), Places::nowhere()).unwrap();
            let restart = Restart::of_nobody();
            let shows = FileManager::of_nobody();
            let over = run_window(
                driver.clone(),
                effects,
                settings,
                restart,
                shows,
                limit,
                toolkit,
            );
            let has_had_its_time = limit < PATIENCE;
            assert_eq!(driver.has_host(), has_had_its_time, "the host");
            over
        });
        let over = runs.await.unwrap();
        tokio::time::timeout(PATIENCE, host.closed()).await.unwrap();
        over
    }

    #[tokio::test]
    async fn invariant_5_the_host_is_over_when_the_toolkit_has_returned() {
        let closed = run_over_a_host(|_window| Ok(())).await;
        assert_eq!(closed.sentence(), None);
        run_over_a_host(|_window| failed()).await;
    }

    #[tokio::test]
    async fn a_window_that_cannot_open_is_said() {
        let over = run_over_a_host(|_window| failed()).await;
        let sentence = "reachshell-app could not open its window.";
        assert_eq!(over.sentence(), Some(sentence));
    }

    /// In every case, and in every case it is so.
    #[tokio::test]
    async fn a_window_that_was_lost_is_said_and_its_session_is_disconnected() {
        let lost = |mut window: Window| {
            draw(&mut window);
            failed()
        };
        let sentence = "reachshell-app lost its window and has ended. If there was a session in \
                        it, it is disconnected.";
        let over = run_over_a_host(lost).await;
        assert_eq!(over.sentence(), Some(sentence), "no session");
        let runs_a_command = |script: Script| script.runs_a_command();
        let over = run_over(PATIENCE, runs_a_command, lost).await;
        assert_eq!(over.sentence(), Some(sentence), "a command ran");
        // Its last event does not come as long as the script is there.
        let does_not_close = |script: Script| {
            script.runs_a_command();
            script
        };
        let over = run_over(Duration::from_millis(100), does_not_close, lost).await;
        assert_eq!(over.sentence(), Some(sentence), "not closed in time");
        let fails = |script: Script| {
            script.runs_a_command();
            script.fails_the_driver();
        };
        let over = run_over(PATIENCE, fails, lost).await;
        assert_eq!(over.sentence(), Some(sentence), "the driver failed");
    }

    /// The program ends when this returns, and with it the thread that writes.
    #[tokio::test]
    async fn what_a_person_set_just_before_closing_is_kept() {
        let place = tempfile::tempdir().unwrap();
        let store = || Store::new(Some(place.path().to_owned()), None);
        for language in [Language::De, Language::En].repeat(10) {
            let (to_window, effects) = mpsc::channel(EFFECTS);
            let (_ends, end) = tokio::sync::oneshot::channel();
            let before = match language {
                Language::De => Language::En,
                Language::En => Language::De,
            };
            let app = started(before, false);
            let driver = Driver::spawn(app, NeverStarted(end), NoHelpers, None, to_window, || {});
            let settings = Settings::new(store(), driver.clone(), Places::nowhere()).unwrap();
            let restart = Restart::of_nobody();
            let toolkit = |mut window: Window| {
                driver.act(Action::SetLanguage(language));
                draw(&mut window);
                Ok(())
            };
            run_window(
                driver.clone(),
                effects,
                settings,
                restart,
                FileManager::of_nobody(),
                PATIENCE,
                toolkit,
            );
            assert_eq!(store().language(), Some(language));
        }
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

    #[test]
    fn the_app_starts_with_what_was_kept() {
        let place = tempfile::tempdir().unwrap();
        let config_dir = || Some(place.path().join("config"));
        let program_dir = place.path().join("program");
        std::fs::create_dir(&program_dir).unwrap();
        let store = Store::new(config_dir(), Some(program_dir.clone()));
        let begins = |store: &Store, instance| {
            first(
                store,
                &instance,
                PathBuf::from("/logs"),
                CommandLine::NotShipped,
                None,
                no_side(),
            )
        };

        let (app, found) = begins(&store, Instance::CannotLock);
        assert!(matches!(app.screen(), Screen::Start(start)
            if matches!(start.relay, RelayAtStart::Missing) && start.problems.is_empty()));
        assert_eq!(app.language(), Language::En);
        assert!(found.is_none());

        store.set_language(Language::De).unwrap();
        store.store(&setup().encode()).unwrap();
        std::fs::write(program_dir.join("reachshell-setup.txt"), "hello").unwrap();
        let (mut app, found) = begins(&store, Instance::CannotLock);
        assert_eq!(app.language(), Language::De);
        assert!(found == Some(setup()));
        assert!(matches!(app.screen(), Screen::Start(_)));
        app.action(Action::OpenSettings, Instant::now());
        let Screen::Settings(settings) = app.screen() else {
            panic!("{:?}", app.screen());
        };
        assert_eq!(settings.beside[0].sentence, Text::SetupNotOne);

        // A second one speaks the same language, and gets nothing to start with.
        let (app, found) = begins(&store, Instance::AlreadyOpen);
        assert_eq!(app.language(), Language::De);
        assert!(matches!(app.screen(), Screen::AlreadyOpen));
        assert!(found.is_none());
    }

    /// Both are in what the agent is told. With administrator rights there is no session,
    /// and no agent to tell. The rights are the test's to say: the runner for Windows has
    /// them, and no other.
    #[test]
    fn the_app_starts_with_its_program_and_the_place_of_its_sessions() {
        let place = tempfile::tempdir().unwrap();
        let (program, run) = (place.path().join("ours"), place.path().join("run"));
        let store = Store::new(Some(place.path().join("config")), None);
        store.store(&setup().encode()).unwrap();
        let wants_to_help = |elevated| {
            let side = HelperSide {
                program: Shipped::At(program.clone()),
                runtime_dir: Some(run.clone()),
                elevated,
            };
            let (mut app, _) = first(
                &store,
                &Instance::CannotLock,
                PathBuf::from("/logs"),
                CommandLine::NotShipped,
                None,
                side,
            );
            app.action(Action::GiveHelp, Instant::now());
            app
        };
        assert!(matches!(wants_to_help(true).screen(), Screen::Start(_)));
        let mut app = wants_to_help(false);
        goes_to_work(&mut app);
        let Screen::Work(screen) = app.screen() else {
            panic!("{:?}", app.screen());
        };
        let sentence = screen.sentence.as_ref().unwrap();
        for path in [&program, &run] {
            let quoted = format!("\"{}\"", path.display());
            assert!(sentence.contains(&quoted), "{sentence}");
        }
    }

    #[test]
    fn the_app_can_be_restarted_as_administrator_on_windows_only() {
        let start = start(SetupAtStart::Missing, PathBuf::from("/logs"));
        assert_eq!(start.can_elevate, cfg!(windows));
    }

    #[test]
    fn the_first_language_is_the_systems() {
        let place = tempfile::tempdir().unwrap();
        let store = Store::new(Some(place.path().to_owned()), None);
        let speaks = |system: Option<&str>, instance| {
            let (app, _) = first(
                &store,
                &instance,
                PathBuf::from("/logs"),
                CommandLine::NotShipped,
                system,
                no_side(),
            );
            app.language()
        };
        let tags = [
            (Some("de-DE"), Language::De),
            (Some("de"), Language::De),
            (Some("en-US"), Language::En),
            (Some("fr-FR"), Language::En),
            (Some(""), Language::En),
            (None, Language::En),
        ];
        for (system, expected) in tags {
            assert_eq!(speaks(system, Instance::CannotLock), expected, "{system:?}");
            assert_eq!(
                speaks(system, Instance::AlreadyOpen),
                expected,
                "{system:?}"
            );
        }
        // What the person chose comes before it.
        store.set_language(Language::En).unwrap();
        assert_eq!(speaks(Some("de-DE"), Instance::CannotLock), Language::En);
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
