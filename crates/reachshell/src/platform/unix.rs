use std::ffi::OsString;
use std::io;
use std::os::fd::{BorrowedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use rustix::io::{Errno, FdFlags};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::signal::unix::{Signal, SignalKind, signal};

fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return home().map(|home| home.join("Library/Application Support"));
    }
    absolute("XDG_CONFIG_HOME").or_else(|| home().map(|home| home.join(".config")))
}

/// The same place under which the local sockets are without
/// `XDG_RUNTIME_DIR`.
pub(crate) fn state_dir() -> Option<PathBuf> {
    absolute("XDG_STATE_HOME").or_else(|| home().map(|home| home.join(".local/state")))
}

/// A process started by [`spawn_detached`].
pub(crate) struct Detached {
    child: Child,
    pub(crate) input: Option<ChildStdin>,
    pub(crate) output: Option<ChildStdout>,
}

impl Detached {
    pub(crate) fn kill(&mut self) {
        // It fails if the process has ended already.
        let _ = self.child.start_kill();
    }
}

/// Starts a process that stays when its caller goes: in a process group of its
/// own, so that what the terminal sends to the group of its parent does not
/// reach it. It is given a pipe to write to and one to read from, no standard
/// error, and no other descriptor. `withheld` names a variable of the
/// environment that it does not get.
pub(crate) fn spawn_detached(
    program: &Path,
    arguments: &[OsString],
    withheld: &str,
) -> io::Result<Detached> {
    close_others_on_exec()?;
    let mut child = Command::new(program)
        .args(arguments)
        .env_remove(withheld)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let (input, output) = (child.stdin.take(), child.stdout.take());
    Ok(Detached {
        child,
        input,
        output,
    })
}

/// Marks every descriptor above the three standard ones to be closed in a new
/// program. What this program opens is marked already; what its caller handed
/// down is not, such as a second copy of the pipe that reads its output.
#[allow(unsafe_code)]
fn close_others_on_exec() -> io::Result<()> {
    for entry in std::fs::read_dir("/dev/fd")? {
        let name = entry?.file_name();
        let Some(number) = name.to_str().and_then(|name| name.parse::<RawFd>().ok()) else {
            continue;
        };
        if number <= 2 {
            continue;
        }
        // SAFETY: the descriptor was just listed as open, and this function
        // closes none. It is borrowed for the one call below, which only sets a
        // flag; should another thread close it meanwhile, the call answers
        // `EBADF` and touches no memory.
        let descriptor = unsafe { BorrowedFd::borrow_raw(number) };
        match rustix::io::fcntl_setfd(descriptor, FdFlags::CLOEXEC) {
            Ok(()) | Err(Errno::BADF) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// The signals that end a host or a session process. Once registered, none of
/// them ends the process by itself any more.
pub(crate) struct Signals {
    end: Vec<Signal>,
    /// Registered and never read, so that it does nothing.
    _ignored: Vec<Signal>,
}

impl Signals {
    fn register(end: &[SignalKind], ignored: &[SignalKind]) -> io::Result<Self> {
        let all = |kinds: &[SignalKind]| kinds.iter().map(|&kind| signal(kind)).collect();
        let end: io::Result<Vec<Signal>> = all(end);
        let ignored: io::Result<Vec<Signal>> = all(ignored);
        Ok(Self {
            end: end?,
            _ignored: ignored?,
        })
    }

    /// For terminal mode: Ctrl-C, Ctrl-\ and Ctrl-Z, a request to terminate and
    /// the closing of the terminal. A suspended host would show nothing while
    /// its commands run on, so the stop signal ends it too.
    pub(crate) fn host() -> io::Result<Self> {
        let stop = SignalKind::from_raw(rustix::process::Signal::TSTP.as_raw());
        Self::register(
            &[
                SignalKind::interrupt(),
                SignalKind::terminate(),
                SignalKind::hangup(),
                SignalKind::quit(),
                stop,
            ],
            &[],
        )
    }

    /// For a session process: it outlives its terminal, so a hangup does
    /// nothing.
    pub(crate) fn session_process() -> io::Result<Self> {
        Self::register(
            &[SignalKind::interrupt(), SignalKind::terminate()],
            &[SignalKind::hangup()],
        )
    }

    /// Resolves when one of the signals that end the program arrives.
    pub(crate) async fn received(&mut self) {
        std::future::poll_fn(|context| {
            if self
                .end
                .iter_mut()
                .any(|signal| signal.poll_recv(context).is_ready())
            {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }
}
