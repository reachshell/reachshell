//! How the app ends, whichever way it does, and that there is one of it for each
//! user (threat 12).
//!
//! Every way out of the program first disconnects the host, which kills what its
//! commands started in the call itself. What waits for more than that, for the end
//! of the audit log above all, comes after it.
//!
//! None of them touches a helper's session, which is another process and outlives the
//! window (ADR 0021): it is ended by its helper, here or in a terminal, by its agent, or
//! by the host.

use std::fs::{File, TryLockError};
use std::io;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use reach_app::{Action, CLOSE_TIMEOUT, Driver, Elevation, Report};

use crate::platform::{self, Launch};
use crate::settings::Settings;

/// The driver of this program, for the ends that nobody can hand it to.
static DRIVER: OnceLock<Driver> = OnceLock::new();

/// How long the window has to close after a signal, once its host is closed. One
/// that hangs must not keep the program.
const WINDOW_CLOSES_WITHIN: Duration = Duration::from_secs(3);

/// How long the end waits for what a person set a moment ago to be on the disk,
/// once the host is disconnected. Less than [`WINDOW_CLOSES_WITHIN`], so that a signal
/// leaves it this time.
const SETTINGS_ARE_KEPT_WITHIN: Duration = Duration::from_secs(2);

/// The exit code of a Rust program that panicked.
const PANICKED: i32 = 101;

/// That of an end that was asked for.
const ENDED_BY_SIGNAL: i32 = 0;

/// Has every end of the program that is not in its own hands disconnect the host of
/// this driver: a panic, a call of `exit`, a signal. For before the window exists,
/// once in a program, on its runtime.
///
/// # Errors
///
/// One of them could not be set up. No host may be started then.
pub(crate) fn install(driver: &Driver) -> io::Result<()> {
    if DRIVER.set(driver.clone()).is_err() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::panic::set_hook(Box::new(ends_by_panic));
    platform::at_exit(disconnect)?;
    let mut signals = platform::end_signals()?;
    let driver = driver.clone();
    tokio::spawn(async move {
        signals.next().await;
        #[expect(clippy::disallowed_methods, reason = "nobody waits for it")]
        tokio::task::spawn_blocking(move || ends_by_signal(&driver));
        signals.next().await;
        // Somebody does not want to wait for the host. As every call of `exit`
        // this one disconnects first.
        std::process::exit(ENDED_BY_SIGNAL);
    });
    Ok(())
}

/// Ends the program: a part of it is missing from here on, and in a task of the
/// runtime, which catches a panic, nobody would notice. The host is disconnected
/// before anything else is tried, since nothing after that is sure to work.
///
/// Except where it is known what is missing, and the host core deals with it. A
/// panic in the task of a command, a transfer or a request for information ends the
/// session, of which everything is killed here. To end the program would make that
/// no safer, and would lose the end of the log and the screen that says what
/// happened. A step of the host core on the disk fails by itself, as in terminal
/// mode.
///
/// The hook that was there before is not called: it writes what the panic said, and
/// that can quote anything, a helper's text or a secret among it.
fn ends_by_panic(panic: &PanicHookInfo<'_>) {
    // In this order: a session is killed in the call, before the words.
    if reach_host::what_this_panic_ends() != reach_host::Ends::Program {
        return reach_host::say_where_it_panicked(panic);
    }
    disconnects_and_says(DRIVER.get(), || reach_host::say_where_it_panicked(panic));
    std::process::exit(PANICKED);
}

/// The words can take a second, and a helper's command would go on for as long.
fn disconnects_and_says(driver: Option<&Driver>, say: impl FnOnce()) {
    if let Some(driver) = driver {
        driver.disconnect_now();
    }
    say();
}

/// Closes the window as a person does, and the program without it if that takes
/// too long.
fn ends_by_signal(driver: &Driver) {
    driver.disconnect_now();
    closes_without_a_question(driver);
    let _ = driver.wait_closed(CLOSE_TIMEOUT);
    std::thread::sleep(WINDOW_CLOSES_WITHIN);
    std::process::exit(ENDED_BY_SIGNAL);
}

/// A signal asks nothing, and the sessions of a helper go on: that is what a second
/// close says to the question of the first. While a host is closing it changes nothing.
fn closes_without_a_question(driver: &Driver) {
    driver.act(Action::CloseWindow);
    driver.act(Action::CloseWindow);
}

fn disconnect() {
    if let Some(driver) = DRIVER.get() {
        driver.disconnect_now();
    }
}

/// The way of the ends that can wait for the audit log: `run` when the window is
/// gone, and the toolkit's last call, whichever comes first.
#[derive(Clone)]
pub(crate) struct Ending(Arc<Wait>);

struct Wait {
    driver: Driver,
    settings: Settings,
    /// For the host.
    limit: Duration,
    /// Whether the host has been waited for, or need not be.
    is_done: AtomicBool,
    settings_within: Duration,
    settings_are_done: AtomicBool,
}

impl Ending {
    /// Waits for a host for up to `limit`.
    pub(crate) fn new(driver: Driver, settings: Settings, limit: Duration) -> Self {
        Self(Arc::new(Wait {
            driver,
            settings,
            limit,
            is_done: AtomicBool::new(false),
            settings_within: SETTINGS_ARE_KEPT_WITHIN,
            settings_are_done: AtomicBool::new(false),
        }))
    }

    /// Disconnects, and the first time waits until the host is closed, and then until
    /// the settings are on the disk. Never the other way round: a disk can hang.
    ///
    /// It does nothing to the sessions of a helper, which go on: whoever wanted them ended
    /// was asked by the model before the window closed (ADR 0021).
    pub(crate) fn end(&self) {
        self.0.driver.disconnect_now();
        if !self.0.is_done.swap(true, Ordering::SeqCst) {
            // In time or not, the program ends: nothing is left to say it on.
            let _ = self.0.driver.wait_closed(self.0.limit);
        }
        if !self.0.settings_are_done.swap(true, Ordering::SeqCst) {
            let _ = self.0.settings.finish(self.0.settings_within);
        }
    }

    /// The model said that the program ends: its host is closed, or has had its
    /// time for that and the person knows.
    pub(crate) fn needs_no_wait(&self) {
        self.0.is_done.store(true, Ordering::SeqCst);
    }
}

/// Whether this is the only app of its user.
pub(crate) enum Instance {
    /// It is, for as long as this is open.
    Held(File),
    /// Another one is open.
    AlreadyOpen,
    /// Nothing says it: the file system cannot lock, or something else has the name
    /// of the file. Two apps are a confusion and no danger, each with a window that
    /// shows what its own host does, so that is no reason not to start.
    CannotLock,
}

impl Instance {
    /// Lets another app be the one. It unlocks in so many words: Windows unlocks a
    /// file that is only closed when it comes to it, and a copy of the open file
    /// would keep the lock.
    fn give_up(self) {
        if let Self::Held(file) = self {
            // If it fails, closing the file does it, sooner or later.
            let _ = file.unlock();
        }
    }
}

/// Takes the lock for the app with this configuration directory, if there is one.
pub(crate) fn instance_for(config_dir: Option<&Path>) -> Instance {
    config_dir.map_or(Instance::CannotLock, lock_instance)
}

/// Takes the lock that says that the app of this user is open.
pub(crate) fn lock_instance(config_dir: &Path) -> Instance {
    let directory = config_dir.join("reachshell");
    let open = || {
        platform::create_private_dir(&directory)?;
        platform::open_lock(&directory.join("app.lock"))
    };
    match open() {
        Ok(file) => instance(file, File::try_lock),
        Err(_) => Instance::CannotLock,
    }
}

fn instance(file: File, lock: impl FnOnce(&File) -> Result<(), TryLockError>) -> Instance {
    match lock(&file) {
        Ok(()) => Instance::Held(file),
        Err(TryLockError::WouldBlock) => Instance::AlreadyOpen,
        Err(TryLockError::Error(_)) => Instance::CannotLock,
    }
}

/// What has the app started again as administrator, and the lock of the app, which
/// it gives up for that. The one that is kept until the end keeps the lock.
#[derive(Clone)]
pub(crate) struct Restart(Arc<Asks>);

struct Asks {
    config_dir: Option<PathBuf>,
    instance: Mutex<Instance>,
    launch: Box<dyn Fn(&Launch) -> Elevation + Send + Sync>,
}

impl Restart {
    /// `launch` asks the system, which asks the person, and comes back with the
    /// answer.
    pub(crate) fn new(
        config_dir: Option<PathBuf>,
        instance: Instance,
        launch: impl Fn(&Launch) -> Elevation + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Asks {
            config_dir,
            instance: Mutex::new(instance),
            launch: Box::new(launch),
        }))
    }

    /// Asks on a thread of its own: a person at a prompt takes their time, and the
    /// window goes on. That thread gives the answer to `report`. Without a thread
    /// the answer is returned.
    #[must_use]
    pub(crate) fn ask(&self, report: impl FnOnce(Report) + Send + 'static) -> Option<Report> {
        let asks = self.0.clone();
        let thread = std::thread::Builder::new()
            .spawn(move || report(Report::Elevation(asks.started_again())));
        thread.err().map(|error| Report::Elevation(failed(&error)))
    }
}

impl Asks {
    /// The lock is given up first: the other app looks for it as soon as it is there,
    /// and would find that the app is open already. The model starts no host until
    /// it has the answer.
    fn started_again(&self) -> Elevation {
        let program = match std::env::current_exe() {
            Ok(program) => program,
            Err(error) => return failed(&error),
        };
        let mut instance = self.instance.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *instance, Instance::CannotLock).give_up();
        let elevation = (self.launch)(&platform::elevated_launch(&program));
        if !matches!(elevation, Elevation::Started) {
            // If a third one has it by now, both stay open, each with what its own
            // host does in its window.
            *instance = instance_for(self.config_dir.as_deref());
        }
        elevation
    }
}

fn failed(error: &io::Error) -> Elevation {
    Elevation::Failed(error.to_string())
}

#[cfg(test)]
impl Restart {
    /// For a test in which nobody asks for it.
    pub(crate) fn of_nobody() -> Self {
        Self::new(None, Instance::CannotLock, |_| {
            panic!("nobody asked for it")
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use reach_app::{Effect, Language, NoHelpers, Store};
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::command_line::Places;
    use crate::draw::scripted::{NeverStarted, every_screen, scripted_host, setup, started};
    use crate::settings::Keep;

    /// Longest a test waits for another thread.
    const PATIENCE: Duration = Duration::from_secs(30);

    fn no_settings(driver: Driver) -> Settings {
        Settings::new(Store::new(None, None), driver, Places::nowhere()).unwrap()
    }

    #[tokio::test]
    async fn a_signal_asks_nothing_about_the_sessions_of_a_helper() {
        let screens = every_screen(Language::En).into_iter();
        let mut at_work = screens.filter(|(name, _)| *name == "Work");
        let (_, app) = at_work.next().unwrap();
        let (_script, hosts) = scripted_host();
        let (to_window, mut effects) = mpsc::channel(16);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        closes_without_a_question(&driver);
        let effect = tokio::time::timeout(PATIENCE, effects.recv()).await;
        assert!(matches!(effect, Ok(Some(Effect::Exit))), "{effect:?}");
    }

    /// The window is gone by then: what goes on while it waits, nobody sees.
    #[tokio::test]
    async fn invariant_5_an_end_disconnects_before_it_waits() {
        let (mut script, hosts) = scripted_host();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        let host = script.host().await;
        let ending = Ending::new(driver.clone(), no_settings(driver), PATIENCE * 4);
        let (tell, mut told) = oneshot::channel();
        std::thread::spawn(move || {
            ending.end();
            let _ = tell.send(());
        });
        let closed = tokio::time::timeout(PATIENCE, host.closed()).await;
        assert!(closed.is_ok(), "it waits for a host that goes on");
        assert!(told.try_recv().is_err(), "it did not wait");
        // The last events of the host.
        drop(script);
        let returned = tokio::time::timeout(PATIENCE, told).await;
        assert!(returned.is_ok(), "it waits for nothing");
    }

    #[tokio::test]
    async fn a_panic_disconnects_before_it_says_anything() {
        let (mut script, hosts) = scripted_host();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        let host = script.host().await;
        let (tell, mut told) = oneshot::channel();
        let (goes_on, waits) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            disconnects_and_says(Some(&driver), || {
                let _ = tell.send(());
                // Words that nobody takes.
                let _ = waits.recv_timeout(PATIENCE * 4);
            });
        });
        (&mut told).await.unwrap();
        let closed = tokio::time::timeout(PATIENCE / 3, host.closed()).await;
        assert!(closed.is_ok(), "the host goes on while it is said");
        drop(goes_on);
    }

    #[tokio::test]
    async fn an_end_waits_for_the_host_once() {
        const LIMIT: Duration = Duration::from_secs(2);
        let (_ends, end) = oneshot::channel();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let hosts = NeverStarted(end);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        assert!(driver.has_host());
        let takes = |ending: &Ending| {
            let begin = Instant::now();
            ending.end();
            begin.elapsed()
        };
        // The person knows that it was not closed in time.
        let told = Ending::new(driver.clone(), no_settings(driver.clone()), LIMIT);
        told.needs_no_wait();
        assert!(takes(&told) < LIMIT);
        let ending = Ending::new(driver.clone(), no_settings(driver), LIMIT);
        assert!(takes(&ending) >= LIMIT, "it did not wait");
        assert!(takes(&ending.clone()) < LIMIT, "it waited twice");
    }

    /// Settings over a disk that answers once this is dropped, and whether it was asked.
    fn slow_settings(driver: Driver) -> (Settings, std::sync::mpsc::Sender<()>) {
        let (answers, waits) = std::sync::mpsc::channel::<()>();
        let settings = Settings::over(driver, move |_| {
            let _ = waits.recv_timeout(PATIENCE * 4);
            Report::LanguageStored(Ok(()))
        });
        let settings = settings.unwrap();
        settings.keep(Keep::Language(Language::De));
        (settings, answers)
    }

    /// A disk that hangs must not keep a session.
    #[tokio::test]
    async fn invariant_5_an_end_waits_for_the_settings_after_the_disconnect() {
        let (mut script, hosts) = scripted_host();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, hosts, NoHelpers, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        let host = script.host().await;
        let (settings, answers) = slow_settings(driver.clone());
        let mut ending = Ending::new(driver, settings, PATIENCE * 4);
        Arc::get_mut(&mut ending.0).unwrap().settings_within = PATIENCE * 4;
        let (tell, mut told) = oneshot::channel();
        std::thread::spawn(move || {
            ending.end();
            let _ = tell.send(());
        });
        let closed = tokio::time::timeout(PATIENCE, host.closed()).await;
        assert!(
            closed.is_ok(),
            "the host goes on while the disk is waited for"
        );
        drop(script);
        let early = tokio::time::timeout(Duration::from_millis(300), &mut told).await;
        assert!(early.is_err(), "it did not wait for the disk");
        drop(answers);
        let returned = tokio::time::timeout(PATIENCE, told).await;
        assert!(returned.is_ok(), "it waits for nothing");
    }

    /// Also if the host needs no wait, and once.
    #[tokio::test]
    async fn an_end_does_not_wait_for_a_disk_that_hangs() {
        let (_ends, end) = oneshot::channel();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, NeverStarted(end), NoHelpers, None, to_window, || {});
        let (settings, _answers) = slow_settings(driver.clone());
        let ending = Ending::new(driver, settings, PATIENCE);
        ending.needs_no_wait();
        let begin = Instant::now();
        ending.end();
        let once = begin.elapsed();
        assert!(once >= SETTINGS_ARE_KEPT_WITHIN, "it did not wait");
        assert!(
            once < SETTINGS_ARE_KEPT_WITHIN * 5,
            "it waited for the disk"
        );
        ending.clone().end();
        let twice = begin.elapsed();
        assert!(twice < once + SETTINGS_ARE_KEPT_WITHIN, "it waited twice");
        assert!(SETTINGS_ARE_KEPT_WITHIN < WINDOW_CLOSES_WITHIN);
    }

    /// Asks with this in the place of the system, and gives what is reported.
    fn restarts(
        config_dir: &Path,
        instance: Instance,
        launch: impl Fn(&Launch) -> Elevation + Send + Sync + 'static,
    ) -> (Restart, Elevation) {
        let restart = Restart::new(Some(config_dir.to_owned()), instance, launch);
        let (tell, told) = std::sync::mpsc::channel();
        let at_once = restart.ask(move |report| tell.send(report).unwrap());
        assert!(at_once.is_none(), "no thread");
        let Report::Elevation(came) = told.recv_timeout(PATIENCE).unwrap() else {
            panic!("another report");
        };
        (restart, came)
    }

    /// The other one is open as soon as the system has started it, and has to find
    /// the lock free. A copy of the open file, which a program that is just being
    /// started has for a moment, does not keep it.
    #[test]
    fn the_lock_is_given_up_before_and_taken_again_after_a_refusal() {
        for (refused, said) in [
            (true, Elevation::Refused),
            (false, Elevation::Failed("why".to_owned())),
        ] {
            let place = tempfile::tempdir().unwrap();
            let config = place.path().to_owned();
            let first = lock_instance(&config);
            let Instance::Held(file) = &first else {
                panic!("not held");
            };
            let _copy = file.try_clone().unwrap();
            let there = config.clone();
            let said = std::sync::Mutex::new(Some(said));
            let (_restart, came) = restarts(&config, first, move |_| {
                let other = lock_instance(&there);
                assert!(matches!(other, Instance::Held(_)), "it is held still");
                other.give_up();
                said.lock().unwrap().take().unwrap()
            });
            assert_eq!(matches!(came, Elevation::Refused), refused);
            assert!(matches!(lock_instance(&config), Instance::AlreadyOpen));
        }
    }

    #[test]
    fn the_lock_stays_with_the_app_that_was_started() {
        let place = tempfile::tempdir().unwrap();
        let first = lock_instance(place.path());
        let (_restart, came) = restarts(place.path(), first, |_| Elevation::Started);
        assert!(matches!(came, Elevation::Started));
        assert!(matches!(lock_instance(place.path()), Instance::Held(_)));
    }

    /// Where nothing said that this is the only one, nothing does afterwards.
    #[test]
    fn an_app_without_a_lock_asks_all_the_same() {
        let place = tempfile::NamedTempFile::new().unwrap();
        let first = lock_instance(place.path());
        assert!(matches!(first, Instance::CannotLock));
        let (_restart, came) = restarts(place.path(), first, |_| Elevation::Refused);
        assert!(matches!(came, Elevation::Refused));
    }

    #[test]
    fn a_second_start_does_not_start_a_second_host() {
        let place = tempfile::tempdir().unwrap();
        // The folder of the settings need not be there yet.
        let config = place.path().join("config");
        let first = lock_instance(&config);
        assert!(matches!(first, Instance::Held(_)));
        assert!(matches!(lock_instance(&config), Instance::AlreadyOpen));
        drop(first);
        // Another test can start a program at this moment, which has a copy of the
        // open file until it runs.
        let end = Instant::now() + PATIENCE;
        while !matches!(lock_instance(&config), Instance::Held(_)) {
            assert!(Instant::now() < end, "the lock is held still");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whoever can write in the folder could have a file made anywhere else.
    #[test]
    fn a_link_in_the_place_of_the_lock_is_not_followed() {
        let place = tempfile::tempdir().unwrap();
        std::fs::create_dir(place.path().join("reachshell")).unwrap();
        let elsewhere = place.path().join("elsewhere");
        let lock = place.path().join("reachshell").join("app.lock");
        if platform::testing::link(&elsewhere, &lock).is_err() {
            // Windows lets not every user make one.
            if cfg!(windows) {
                return;
            }
            panic!("no link could be made");
        }
        assert!(matches!(lock_instance(place.path()), Instance::CannotLock));
        assert!(!elsewhere.exists(), "made through the link");
        // Nor one to a file that is there.
        std::fs::write(&elsewhere, "").unwrap();
        assert!(matches!(lock_instance(place.path()), Instance::CannotLock));
    }

    #[test]
    fn a_file_system_that_cannot_lock_starts_the_app_all_the_same() {
        let cannot = |_: &File| Err(TryLockError::Error(io::ErrorKind::Unsupported.into()));
        let file = tempfile::tempfile().unwrap();
        assert!(matches!(instance(file, cannot), Instance::CannotLock));
        // Nor is there one where the folder cannot be made.
        let place = tempfile::NamedTempFile::new().unwrap();
        assert!(matches!(lock_instance(place.path()), Instance::CannotLock));
    }
}
