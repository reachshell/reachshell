use std::io;
use std::path::PathBuf;

use tokio::process::{Child, Command};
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

/// Starts a process that stays when its caller goes: in a process group of its
/// own, so that what the terminal sends to the group of its parent does not
/// reach it.
pub(crate) fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    command.process_group(0).spawn()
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
