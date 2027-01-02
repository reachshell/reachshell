use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Stdio;

use rustix::fs::{Dir, Mode, OFlags};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::start::Withheld;

/// A process started by [`spawn_detached`].
#[derive(Debug)]
pub struct Detached {
    child: Child,
    /// Its standard input.
    pub input: Option<ChildStdin>,
    /// Its standard output.
    pub output: Option<ChildStdout>,
}

impl Detached {
    /// Ends it. One that has ended already is no failure.
    ///
    /// # Errors
    ///
    /// What the system says if it cannot be ended.
    pub fn kill(&mut self) -> io::Result<()> {
        self.child.start_kill()
    }

    /// Lets it live, or end, without this. The system keeps an entry of a child that
    /// ended until its parent asks how, so a task is left behind that does. Without a
    /// runtime, which is then going too, that is left to the end of this program.
    pub(crate) fn let_go(self) {
        // No test fails without the task: tokio also collects children that were
        // dropped, but promises neither when nor that it does.
        let mut child = self.child;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            drop(runtime.spawn(async move { drop(child.wait().await) }));
        }
    }
}

/// Starts a process that stays when its caller goes: in a process group of its
/// own, so that what the terminal sends to the group of its parent does not
/// reach it. It is given a pipe to write to and one to read from, no standard
/// error, and no other descriptor. `withheld` says which variables of the
/// environment it does not get, and `given` what is added after that, so that one
/// that is given arrives whatever is withheld. It starts in `directory`, or in that
/// of its caller.
///
/// # Errors
///
/// What the system says if it cannot be started; also if the open descriptors
/// cannot be listed, since then none could be kept from it.
pub fn spawn_detached(
    program: &Path,
    arguments: &[OsString],
    withheld: Withheld<'_>,
    given: &[(OsString, OsString)],
    directory: Option<&Path>,
) -> io::Result<Detached> {
    close_others_on_exec()?;
    let mut command = Command::new(program);
    match withheld {
        Withheld::Name(name) => {
            command.env_remove(name);
        }
        Withheld::Prefix(prefix) => {
            for (name, _) in std::env::vars_os() {
                if name.as_bytes().starts_with(prefix.as_bytes()) {
                    command.env_remove(name);
                }
            }
        }
    }
    command.envs(given.iter().map(|(name, value)| (name, value)));
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    let mut child = command
        .args(arguments)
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

#[cfg(test)]
mod tests {
    use rustix::io::FdFlags;

    use super::*;
    use crate::start::platform::what_it_gets::what_it_gets;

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
        let patience = std::time::Duration::from_secs(10);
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

    #[tokio::test]
    async fn a_prefix_takes_every_variable_that_begins_with_it() {
        let from = tempfile::tempdir().unwrap();
        let withheld = Withheld::Prefix("REACHSHELL_");
        let variables = [
            "REACHSHELL_A",
            "REACHSHELL_RELAY_TOKEN",
            "TEST_REACHSHELL_C",
        ];
        let got = what_it_gets(withheld, &variables, from.path(), None).await;
        for name in ["REACHSHELL_A", "REACHSHELL_RELAY_TOKEN"] {
            assert!(!got.variable(name), "{name}");
        }
        assert!(got.variable("TEST_REACHSHELL_C"));
        assert!(got.variable("PATH"));
    }

    #[tokio::test]
    async fn a_name_takes_that_variable_alone() {
        let from = tempfile::tempdir().unwrap();
        let withheld = Withheld::Name("REACHSHELL_RELAY_TOKEN");
        let variables = [
            "REACHSHELL_RELAY_TOKEN",
            "REACHSHELL_RELAY_TOKEN_2",
            "REACHSHELL_A",
        ];
        let got = what_it_gets(withheld, &variables, from.path(), None).await;
        assert!(!got.variable("REACHSHELL_RELAY_TOKEN"));
        for name in ["REACHSHELL_RELAY_TOKEN_2", "REACHSHELL_A", "PATH"] {
            assert!(got.variable(name), "{name}");
        }
    }

    #[tokio::test]
    async fn the_child_starts_in_the_directory_it_is_given() {
        let (from, given) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let withheld = Withheld::Prefix("REACHSHELL_");
        for (directory, expected) in [(Some(given.path()), &given), (None, &from)] {
            let got = what_it_gets(withheld, &[], from.path(), directory).await;
            assert_eq!(
                got.directory.canonicalize().unwrap(),
                expected.path().canonicalize().unwrap()
            );
        }
    }
}
