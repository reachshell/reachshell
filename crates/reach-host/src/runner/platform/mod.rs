//! What differs between operating systems: how shells are found and started,
//! and how a command's processes are held together and killed.

use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use reach_proto::exec::Shell;
use tempfile::TempDir;
use tokio::process::{ChildStderr, ChildStdout, Command};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(super) use unix::{Os, Process};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(super) use windows::{Os, Process};

/// The operating system's part in running a command.
pub(super) trait OperatingSystem {
    /// The shell of commands that name none.
    fn default_shell() -> Shell;

    /// The absolute path of the shell, if this system has it. Never looks in
    /// the current directory.
    fn executable(shell: Shell) -> Option<PathBuf>;

    /// The command that makes `program` run the file `script`.
    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command>;

    /// A new directory that only the host's user has access to.
    fn private_dir() -> io::Result<TempDir>;

    /// Whether this process has elevated privileges.
    fn is_elevated() -> bool;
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
}

/// The processes of one command.
pub(super) trait Group {
    /// Kills them all without waiting. Harmless if none is left.
    fn kill(&self);
}

fn missing_pipe() -> io::Error {
    io::Error::other("an output pipe is missing")
}
