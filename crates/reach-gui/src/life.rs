//! How the app ends, whichever way it does, and that there is one of it for each
//! user (threat 12).
//!
//! Every way out of the program first disconnects the host, which kills what its
//! commands started in the call itself. What waits for more than that, for the end
//! of the audit log above all, comes after it.

use std::fs::{File, TryLockError};
use std::io;
use std::panic::PanicHookInfo;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use reach_app::{Action, CLOSE_TIMEOUT, Driver};

use crate::platform;

/// The driver of this program, for the ends that nobody can hand it to.
static DRIVER: OnceLock<Driver> = OnceLock::new();

/// How long the window has to close after a signal, once its host is closed. One
/// that hangs must not keep the program.
const WINDOW_CLOSES_WITHIN: Duration = Duration::from_secs(3);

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
/// The hook that was there before is not called: it writes what the panic said, and
/// that can quote anything, a helper's text or a secret among it.
fn ends_by_panic(panic: &PanicHookInfo<'_>) {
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
    driver.act(Action::CloseWindow);
    let _ = driver.wait_closed(CLOSE_TIMEOUT);
    std::thread::sleep(WINDOW_CLOSES_WITHIN);
    std::process::exit(ENDED_BY_SIGNAL);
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
    limit: Duration,
    is_done: AtomicBool,
}

impl Ending {
    /// Waits for a host for up to `limit`.
    pub(crate) fn new(driver: Driver, limit: Duration) -> Self {
        let is_done = AtomicBool::new(false);
        Self(Arc::new(Wait {
            driver,
            limit,
            is_done,
        }))
    }

    /// Disconnects, and the first time waits until the host is closed.
    pub(crate) fn end(&self) {
        self.0.driver.disconnect_now();
        if !self.0.is_done.swap(true, Ordering::SeqCst) {
            // In time or not, the program ends: nothing is left to say it on.
            let _ = self.0.driver.wait_closed(self.0.limit);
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
    Held(#[expect(dead_code, reason = "held, not read")] File),
    /// Another one is open.
    AlreadyOpen,
    /// Nothing says it: the file system cannot lock, or something else has the name
    /// of the file. Two apps are a confusion and no danger, each with a window that
    /// shows what its own host does, so that is no reason not to start.
    CannotLock,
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

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use reach_app::Language;
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::draw::scripted::{NeverStarted, scripted_host, setup, started};

    /// Longest a test waits for another thread.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// The window is gone by then: what goes on while it waits, nobody sees.
    #[tokio::test]
    async fn invariant_5_an_end_disconnects_before_it_waits() {
        let (mut script, hosts) = scripted_host();
        let (to_window, _effects) = mpsc::channel(16);
        let app = started(Language::En, false);
        let driver = Driver::spawn(app, hosts, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        let host = script.host().await;
        let ending = Ending::new(driver, PATIENCE * 4);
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
        let driver = Driver::spawn(app, hosts, Some(setup()), to_window, || {});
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
        let driver = Driver::spawn(app, hosts, Some(setup()), to_window, || {});
        driver.act(Action::GetHelp);
        assert!(driver.has_host());
        let takes = |ending: &Ending| {
            let begin = Instant::now();
            ending.end();
            begin.elapsed()
        };
        // The person knows that it was not closed in time.
        let told = Ending::new(driver.clone(), LIMIT);
        told.needs_no_wait();
        assert!(takes(&told) < LIMIT);
        let ending = Ending::new(driver, LIMIT);
        assert!(takes(&ending) >= LIMIT, "it did not wait");
        assert!(takes(&ending.clone()) < LIMIT, "it waited twice");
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
