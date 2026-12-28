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
    /// One that has ended already is no failure.
    pub(crate) fn kill(&mut self) -> io::Result<()> {
        self.child.start_kill()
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

/// Where the system lists the open descriptors of a process. The second is for
/// a Linux without `/dev/fd`, as some minimal containers are.
const DESCRIPTOR_LISTINGS: [&str; 2] = ["/dev/fd", "/proc/self/fd"];

/// Without a listing every number is tried, but not more than this many.
const MOST_DESCRIPTORS_TRIED: u64 = 1 << 20;

/// Marks every descriptor above the three standard ones to be closed in a new
/// program. What this program opens is marked already; what its caller handed
/// down is not, such as a second copy of the pipe that reads its output.
///
/// If they can neither be listed nor tried one by one, this fails, and nothing
/// is started.
fn close_others_on_exec() -> io::Result<()> {
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile).current;
    mark_others(&DESCRIPTOR_LISTINGS, limit)
}

/// The descriptors above 2 that `listing` names. Reading it takes a descriptor
/// above 2 itself, so a listing without one is not telling the truth.
fn listed(listing: &str) -> Option<Vec<RawFd>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(listing).ok()? {
        let name = entry.ok()?.file_name();
        match name.to_str().and_then(|name| name.parse::<RawFd>().ok()) {
            Some(number) if number > 2 => found.push(number),
            _ => {}
        }
    }
    (!found.is_empty()).then_some(found)
}

fn mark_others(listings: &[&str], limit: Option<u64>) -> io::Result<()> {
    if let Some(found) = listings.iter().find_map(|listing| listed(listing)) {
        return found.into_iter().try_for_each(mark);
    }
    let limit = limit
        .filter(|&limit| limit <= MOST_DESCRIPTORS_TRIED)
        .and_then(|limit| RawFd::try_from(limit).ok())
        .ok_or_else(|| {
            io::Error::other(
                "the open files cannot be listed (/dev/fd, /proc/self/fd), and their limit is \
                 too high to try each: what the caller holds open cannot be kept from the \
                 session process",
            )
        })?;
    (3..limit).try_for_each(mark)
}

#[allow(unsafe_code)]
fn mark(number: RawFd) -> io::Result<()> {
    // SAFETY: `number` is above 2 and not -1, and this module closes nothing.
    // It is borrowed for the one call below, which only sets a flag; where
    // nothing is open under the number, or no longer, the call answers `EBADF`
    // and touches no memory.
    let descriptor = unsafe { BorrowedFd::borrow_raw(number) };
    match rustix::io::fcntl_setfd(descriptor, FdFlags::CLOEXEC) {
        Ok(()) | Err(Errno::BADF) => Ok(()),
        Err(error) => Err(error.into()),
    }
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

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd;

    use super::*;

    /// A descriptor that a new program would inherit, as a caller hands one
    /// down.
    fn inherited() -> std::fs::File {
        let file = tempfile::tempfile().expect("a file");
        rustix::io::fcntl_setfd(&file, FdFlags::empty()).expect("its flags");
        file
    }

    fn closed_on_exec(file: &std::fs::File) -> bool {
        let flags = rustix::io::fcntl_getfd(file).expect("its flags");
        flags.contains(FdFlags::CLOEXEC)
    }

    #[test]
    fn the_next_listing_is_used_where_one_is_missing() {
        let file = inherited();
        let listings = ["/nonexistent/descriptors", "/dev/fd"];
        mark_others(&listings, None).expect("marked");
        assert!(closed_on_exec(&file));
    }

    #[test]
    fn without_a_listing_each_number_is_tried() {
        let file = inherited();
        let above = u64::try_from(file.as_raw_fd()).expect("a number") + 1;
        // The second says nothing of any descriptor, so it is not believed.
        let empty = tempfile::tempdir().expect("a directory");
        let empty = empty.path().to_str().expect("its path");
        mark_others(&["/nonexistent/descriptors", empty], Some(above)).expect("marked");
        assert!(closed_on_exec(&file));
    }

    #[test]
    fn without_a_listing_or_a_limit_it_fails() {
        for limit in [None, Some(MOST_DESCRIPTORS_TRIED + 1), Some(u64::MAX)] {
            let said = mark_others(&["/nonexistent/descriptors"], limit)
                .expect_err("no way")
                .to_string();
            assert!(said.contains("cannot be listed"), "{said}");
        }
    }
}
