//! Unix: every command leads a new session, and so a process group, which is
//! killed with `SIGKILL`. A new session has no controlling terminal.

use std::fs::{self, DirBuilder, Metadata};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use process_wrap::tokio::{ChildWrapper, CommandWrap, ProcessSession};
use reach_audit::Exit;
use reach_proto::exec::Shell;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use tokio::process::{ChildStderr, ChildStdout, Command};
use tokio::signal::unix::SignalKind;

use super::super::shell;
use super::{Group, OperatingSystem, Spawned, missing_pipe};

pub(in super::super) struct Os;

impl OperatingSystem for Os {
    fn default_shell() -> Shell {
        Shell::Sh
    }

    fn executable(shell: Shell) -> Option<PathBuf> {
        let name = match shell {
            Shell::Sh => "sh",
            Shell::Bash => "bash",
            Shell::Pwsh => "pwsh",
            Shell::Powershell | Shell::Cmd => return None,
        };
        shell::find_on_path(name, std::env::var_os("PATH").as_deref(), |file| {
            file.metadata()
                .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
        })
    }

    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command> {
        let mut command = Command::new(program);
        command.args(shell::arguments(shell)).arg(script);
        Ok(command)
    }

    fn default_parent() -> io::Result<PathBuf> {
        // Absolute, because the shell starts in another directory.
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let base = match runtime {
            Some(runtime) => runtime,
            None => std::env::home_dir()
                .filter(|home| home.is_absolute())
                .ok_or_else(|| io::Error::other("there is no home directory"))?
                .join(".local/state"),
        };
        // Checked too: what is a link here leads wherever it likes.
        let own = base.join("reachshell");
        Self::prepare_parent(&own)?;
        Ok(own.join("command_files"))
    }

    fn prepare_parent(parent: &Path) -> io::Result<()> {
        // What is there already is judged by the check, not by this.
        let created = DirBuilder::new().recursive(true).mode(0o700).create(parent);
        let found = match fs::symlink_metadata(parent) {
            Ok(found) => found,
            Err(error) => return Err(created.err().unwrap_or(error)),
        };
        let private = found.permissions().mode() & 0o077 == 0;
        if found.is_dir() && Self::owned_by_user(&found) && private {
            Ok(())
        } else {
            Err(io::Error::other(
                "the directory for command files is not private to this user",
            ))
        }
    }

    fn create_run_dir(path: &Path) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(path)
    }

    fn owned_by_user(entry: &Metadata) -> bool {
        entry.uid() == rustix::process::geteuid().as_raw()
    }

    fn is_elevated() -> bool {
        rustix::process::geteuid().is_root()
    }
}

/// The shell. Its process ID is also the ID of its session and its group.
pub(in super::super) struct Process {
    child: Box<dyn ChildWrapper>,
    pid: Pid,
    child_signal: tokio::signal::unix::Signal,
}

pub(in super::super) struct ProcessGroup(Pid);

impl Group for ProcessGroup {
    fn kill(&self) {
        // Fails only when there is nothing left that we may signal.
        let _ = rustix::process::kill_process_group(self.0, Signal::KILL);
    }
}

impl Spawned for Process {
    type Group = ProcessGroup;

    fn spawn(command: Command) -> io::Result<(Self, ProcessGroup)> {
        // Listening before the child exists, so its exit cannot be missed.
        let child_signal = tokio::signal::unix::signal(SignalKind::child())?;
        // `setsid` runs in the child before it executes the shell, and the
        // spawn fails if it does.
        let mut command = CommandWrap::from(command);
        command.wrap(ProcessSession);
        let mut child = command.spawn()?;
        let pid = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw);
        let Some(pid) = pid else {
            let _ = child.start_kill();
            return Err(io::Error::other("the shell has no process ID"));
        };
        let process = Self {
            child,
            pid,
            child_signal,
        };
        Ok((process, ProcessGroup(pid)))
    }

    fn take_output(&mut self) -> io::Result<(ChildStdout, ChildStderr)> {
        match (self.child.stdout().take(), self.child.stderr().take()) {
            (Some(stdout), Some(stderr)) => Ok((stdout, stderr)),
            _ => Err(missing_pipe()),
        }
    }

    async fn exited(&mut self) -> io::Result<()> {
        // `NOWAIT` leaves the exited shell unreaped.
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        loop {
            match rustix::process::waitid(WaitId::Pid(self.pid), options) {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {
                    self.child_signal.recv().await;
                }
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    async fn status(&mut self) -> io::Result<ExitStatus> {
        // The wrapper's own `wait` would reap the whole group.
        self.child.inner_mut().wait().await
    }

    fn exit_of(status: ExitStatus) -> Exit {
        // A shell that a signal ended has no code.
        status.code().map_or(Exit::Killed, Exit::Code)
    }
}
