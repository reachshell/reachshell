//! How the app ends, whichever way it does, and that there is one of it for each
//! user (threat 12).
//!
//! Every way out of the program first disconnects the host, which kills what its
//! commands started in the call itself. What waits for more than that, for the end
//! of the audit log above all, comes after it.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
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
    let signal = platform::end_signals()?;
    let driver = driver.clone();
    tokio::spawn(async move {
        signal.await;
        tokio::task::spawn_blocking(move || ends_by_signal(&driver));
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
    disconnect();
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let mut errors = io::stderr();
    let _ = match panic.location() {
        Some(at) => writeln!(errors, "thread '{name}' panicked at {at}"),
        None => writeln!(errors, "thread '{name}' panicked"),
    };
    std::process::exit(PANICKED);
}

/// Closes the window as a person does, and the program without it if that takes
/// too long.
fn ends_by_signal(driver: &Driver) {
    driver.disconnect_now();
    driver.act(Action::CloseWindow);
    let _ = driver.wait_closed(CLOSE_TIMEOUT);
    std::thread::sleep(WINDOW_CLOSES_WITHIN);
    std::process::exit(0);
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
    /// The file system does not say. Two apps are a confusion and no danger, so
    /// that is no reason not to start.
    CannotLock,
}

/// Takes the lock that says that the app of this user is open.
pub(crate) fn lock_instance(config_dir: &Path) -> Instance {
    let directory = config_dir.join("reachshell");
    let open = || {
        platform::create_private_dir(&directory)?;
        // Nothing is ever in it.
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).write(true);
        options.open(directory.join("app.lock"))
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
    use crate::draw::scripted::{NeverStarted, setup, started};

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
        assert!(matches!(lock_instance(&config), Instance::Held(_)));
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
