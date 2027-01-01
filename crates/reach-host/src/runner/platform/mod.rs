//! What differs between operating systems: how shells are found and started,
//! and how a command's processes are held together and killed.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use reach_audit::Exit;
use reach_proto::exec::Shell;
use tokio::process::{ChildStderr, ChildStdout, Command};

use super::RunError;

#[cfg(any(windows, test))]
mod find;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(super) use unix::{Os, Process};

#[cfg(windows)]
mod windows;
#[cfg(all(windows, test))]
pub(super) use windows::{AFTER_CHECK, UserFolders, default_parent_in};
#[cfg(windows)]
pub(super) use windows::{Os, Process};

/// The operating system's part in running a command.
pub(super) trait OperatingSystem {
    /// The shell of commands that name none.
    fn default_shell() -> Shell;

    /// The absolute path of the shell. Never looks in the current directory.
    ///
    /// Windows, elevated: only a shell that programs without administrator rights
    /// cannot change, by its path without a link or junction.
    ///
    /// # Errors
    ///
    /// [`RunError::ShellNotFound`] if this system has none, and
    /// [`RunError::ShellOutOfReach`] if it has, but none such.
    fn executable(shell: Shell) -> Result<PathBuf, RunError>;

    /// The command that makes `program` run the file `script`.
    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command>;

    /// Whether the variables by which a shell loads code ([`super::shell::loads_code`])
    /// are kept from the shells.
    ///
    /// Windows, elevated: programs of the same user that are not elevated can set
    /// them. Everywhere else who can set them has the host's rights already, or, on
    /// Unix as root, it is `sudo` that decides what is handed on.
    fn withholds_what_loads_code(elevated: bool) -> bool;

    /// What a command gets beside the environment of the host program.
    ///
    /// Windows, elevated: `NoDefaultCurrentDirectoryInExePath`. Commands start in
    /// the user's home directory, which programs that are not elevated can write,
    /// and `cmd` looks there first for a program that is named without a path.
    fn added_environment(elevated: bool) -> &'static [(&'static str, &'static str)];

    /// What keeps the parent of the run directories in its place while a runner
    /// lives, if anything has to. Windows: the open directory, for an elevated
    /// host.
    type Parent: Send + Sync;

    /// The usual parent of the run directories, which hold command files, as
    /// [`OperatingSystem::prepare_parent`] gives it.
    ///
    /// Unix: `reachshell/command_files` under `$XDG_RUNTIME_DIR`, or under
    /// `~/.local/state` without it, as the local sockets of a helper are.
    /// Windows: `%LOCALAPPDATA%\reachshell\run`, inside the user's profile. For an
    /// elevated host `AppData\Local\reachshell\run-elevated` in the profile that
    /// the system names: its variables are not its own.
    fn default_parent() -> io::Result<(PathBuf, Self::Parent)>;

    /// Creates the parent if need be, and gives back the path that everything
    /// in it is to be named by, with what keeps it there. Fails unless other
    /// users have no access to it: on Unix it must be a directory, not a link,
    /// of this user with no access for group and others; on Windows the access
    /// list it inherits is what protects it.
    ///
    /// Windows, elevated: programs of the same user that are not elevated are
    /// kept out as well, by an integrity label. The parent is created with it, or
    /// is there and has it; no link; on a drive that Windows reports as fixed, with
    /// NTFS; and held. The path is where the held directory really is, without a link
    /// or junction in it.
    fn prepare_parent(parent: &Path) -> io::Result<(PathBuf, Self::Parent)>;

    /// Creates a run directory for this user only. Fails if it exists. `path` is
    /// a name in the path that came with `parent`.
    fn create_run_dir(parent: &Self::Parent, path: &Path) -> io::Result<()>;

    /// Whether an entry, described without following a link, is this user's.
    /// Windows cannot tell; there the parent is what keeps others out.
    fn owned_by_user(entry: &std::fs::Metadata) -> bool;

    /// Opens the lock of a run directory to read and write, and no link to
    /// anything: what is opened is what has that name.
    fn open_lock(path: &Path) -> io::Result<std::fs::File>;

    /// Whether the error of taking a lock says that the file system has none,
    /// beyond what the standard library calls unsupported.
    fn has_no_locks(error: &io::Error) -> bool;

    /// Opens the closed command file for reading, sharing reading only, and
    /// checks through that handle that it holds `content`. While the handle
    /// lives nobody can open the file to write, rename, replace or remove it.
    /// A file with other content, or a link in its place, is
    /// [`io::ErrorKind::InvalidData`].
    ///
    /// Unix: `Ok(None)`. No sharing mode exists there, and the directory is
    /// this user's alone; root's is one only root can write.
    fn hold(path: &Path, content: &[u8]) -> io::Result<Option<std::fs::File>>;

    /// Whether the error of holding a file says that somebody else has it, or a
    /// part of it, for now.
    fn is_in_use(error: &io::Error) -> bool;

    /// Whether this process has elevated privileges.
    fn is_elevated() -> bool;

    /// The home directory as the system itself names it, where the variables may not
    /// be asked. None: they are. Windows: for an elevated host, whose variables any
    /// program of its user can set.
    fn named_home(elevated: bool) -> Option<io::Result<PathBuf>>;

    /// The release of the system, if it gives one without elevated calls.
    fn release() -> Option<String>;

    /// The name of the user this process runs as. For people to read: it comes
    /// from the environment, but for root's.
    fn user_name() -> Option<String>;
}

/// A shell that was started in a kill group of its own.
pub(super) trait Spawned: Sized {
    /// The handle that kills the group, usable without the process.
    type Group: Group + Send;

    /// Starts the command. The shell is in its group before it executes
    /// anything.
    fn spawn(command: Command) -> io::Result<(Self, Self::Group)>;

    /// The pipes of standard output and standard error, once.
    fn take_output(&mut self) -> io::Result<(ChildStdout, ChildStderr)>;

    /// Waits until the shell itself has exited. On Unix it is not reaped, so
    /// its group can still be killed safely.
    async fn exited(&mut self) -> io::Result<()>;

    /// How the shell exited; reaps it. Call after [`Spawned::exited`].
    async fn status(&mut self) -> io::Result<ExitStatus>;

    /// What that says about the command: [`Exit::Killed`] if the shell did not
    /// end by itself.
    fn exit_of(status: ExitStatus) -> Exit;
}

/// The processes of one command.
pub(super) trait Group {
    /// Kills them all without waiting. Harmless if none is left.
    fn kill(&self);
}

fn missing_pipe() -> io::Error {
    io::Error::other("an output pipe is missing")
}
