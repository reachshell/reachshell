use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use reach_client::ipc::LocalSockets;
use rustix::fs::{Dir, Mode, OFlags};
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

/// A path without what is no name at its end: a `.`, if it is there.
pub(crate) fn without_no_name(path: &[u8]) -> &[u8] {
    path.strip_suffix(b".").unwrap_or(path)
}

/// The notes of ended sessions are with the sockets, so `key`, the path of the
/// device key, is not asked for.
pub(crate) fn keep_notes(sockets: LocalSockets, _key: fn() -> io::Result<PathBuf>) -> LocalSockets {
    sockets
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

/// Where the system lists the open descriptors of a process, asked in this
/// order. What a listing that is believed names is taken to be all there is:
/// that the kernel's is complete is assumed, and cannot be checked from here.
/// On Linux `/dev/fd` is a link to that one which whoever set the system up
/// made, and it may be a plain directory instead: it comes second.
const DESCRIPTOR_LISTINGS: &[&str] = if cfg!(target_os = "linux") {
    &["/proc/self/fd", "/dev/fd"]
} else {
    &["/dev/fd"]
};

/// Marks every descriptor above the three standard ones to be closed in a new
/// program. What this program opens is marked already; what its caller handed
/// down is not, such as a second copy of the pipe that reads its output.
///
/// Without a listing this fails, and nothing is started. Trying each number
/// would not do: no limit says how high an open descriptor can be, since a
/// caller may have lowered both after opening it.
fn close_others_on_exec() -> io::Result<()> {
    mark_others(DESCRIPTOR_LISTINGS, mark)
}

/// The descriptors that `listing` names, if it is a live one: reading it takes a
/// descriptor, which a true listing names among the others. A directory that
/// only holds some numbers does not know that one.
fn listed(listing: &str) -> Option<Vec<RawFd>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let directory = rustix::fs::open(listing, flags, Mode::empty()).ok()?;
    let own = directory.as_raw_fd();
    let mut found = Vec::new();
    for entry in Dir::new(directory).ok()? {
        let entry = entry.ok()?;
        let number = entry.file_name().to_str().ok();
        found.extend(number.and_then(|name| name.parse::<RawFd>().ok()));
    }
    found.contains(&own).then_some(found)
}

fn mark_others(listings: &[&str], mark: impl FnMut(RawFd) -> io::Result<()>) -> io::Result<()> {
    let found = listings.iter().find_map(|listing| listed(listing));
    let found = found.ok_or_else(|| {
        io::Error::other(
            "the open files cannot be listed (/dev/fd, /proc/self/fd): what the caller holds \
             open cannot be kept from the session process",
        )
    })?;
    found
        .into_iter()
        .filter(|&number| number > 2)
        .try_for_each(mark)
}

/// Sets close-on-exec on whatever is open under `number`, if anything is.
#[allow(unsafe_code)]
fn mark(number: RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` with `F_SETFD` takes integers only and touches no memory
    // of this program. It asks nothing of `number`: where nothing is open under
    // it, or no longer, it answers `EBADF`. Close-on-exec is the only flag there
    // is to set, so none is taken away.
    if unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) } != -1 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EBADF) => Ok(()),
        _ => Err(error),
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
    use rustix::io::FdFlags;

    use super::*;

    /// A session process that is stuck still has the invite. This one is not
    /// started by `spawn_detached`, which marks the descriptors of all tests.
    #[tokio::test]
    async fn a_session_process_that_is_stuck_is_ended() {
        let child = Command::new("sleep")
            .arg("600")
            .kill_on_drop(true)
            .spawn()
            .expect("started");
        let mut stuck = Detached {
            child,
            input: None,
            output: None,
        };
        stuck.kill().expect("ended");
        let patience = std::time::Duration::from_secs(60);
        let ended = tokio::time::timeout(patience, stuck.child.wait()).await;
        assert!(!ended.expect("it goes on").expect("a status").success());
    }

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

    /// What `mark_others` would mark, with nothing changed: the tests run in one
    /// process, where one that marks for real would do the work of another.
    fn would_mark(listings: &[&str]) -> io::Result<Vec<RawFd>> {
        let mut numbers = Vec::new();
        mark_others(listings, |number| {
            numbers.push(number);
            Ok(())
        })?;
        Ok(numbers)
    }

    /// A directory that holds a number and is no listing of anything.
    fn no_listing() -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("a directory");
        std::fs::write(directory.path().join("2147483000"), "").expect("an entry");
        directory
    }

    #[test]
    fn a_listing_that_lacks_its_own_descriptor_is_not_believed() {
        let partial = no_listing();
        let partial = partial.path().to_str().expect("its path");
        let said = would_mark(&["/nonexistent/descriptors", partial])
            .expect_err("no listing")
            .to_string();
        assert!(said.contains("cannot be listed"), "{said}");
    }

    /// On Linux `/dev/fd` is a link somebody made, and may be a plain directory
    /// that happens to name the right number: the kernel's own comes first.
    #[test]
    fn the_listing_of_the_kernel_is_asked_first() {
        let expected: &[&str] = if cfg!(target_os = "linux") {
            &["/proc/self/fd", "/dev/fd"]
        } else {
            &["/dev/fd"]
        };
        assert_eq!(DESCRIPTOR_LISTINGS, expected);
    }

    #[test]
    fn a_missing_or_partial_listing_leads_on_to_the_next() {
        let file = inherited();
        let partial = no_listing();
        let partial = partial.path().to_str().expect("its path");
        let mut listings = vec!["/nonexistent/descriptors", partial];
        listings.extend_from_slice(DESCRIPTOR_LISTINGS);
        let numbers = would_mark(&listings).expect("listed");
        assert!(numbers.contains(&file.as_raw_fd()), "{numbers:?}");
        assert!(numbers.iter().all(|&number| number > 2), "{numbers:?}");
    }

    /// The only test that changes flags for real, so that no other can do what
    /// it is meant to see done.
    #[test]
    fn a_descriptor_handed_down_is_marked_and_a_number_without_one_passed_over() {
        let file = inherited();
        mark(file.as_raw_fd()).expect("marked");
        assert!(closed_on_exec(&file));
        // No descriptor can be open there.
        mark(RawFd::MAX).expect("nothing to mark");

        let file = inherited();
        close_others_on_exec().expect("marked");
        assert!(closed_on_exec(&file));
    }
}
