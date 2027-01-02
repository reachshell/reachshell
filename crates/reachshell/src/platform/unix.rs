use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use tokio::signal::unix::{Signal, SignalKind, signal};

/// Nothing to do: neither system looks beside the program for a library that is
/// asked for by its bare name.
pub(crate) fn search_system_libraries_only() {}

/// A path without what is no name at its end: a `.`, if it is there.
pub(crate) fn without_no_name(path: &[u8]) -> &[u8] {
    path.strip_suffix(b".").unwrap_or(path)
}

/// A new file for writing that only its owner can open, from the moment it is
/// there. Fails if anything is at `path`, a link included.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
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
