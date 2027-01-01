//! Unix: every command leads a new session, and so a process group, which is
//! killed with `SIGKILL`. A new session has no controlling terminal.

use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use process_wrap::tokio::{ChildWrapper, CommandWrap, ProcessSession};
use reach_audit::Exit;
use reach_proto::exec::Shell;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use tokio::process::{ChildStderr, ChildStdout, Command};
use tokio::signal::unix::SignalKind;

use super::super::{RunError, shell};
use super::{Group, OperatingSystem, Spawned, missing_pipe};
use crate::platform::{
    SystemDirectories, prepare_system_directory, private_directory, system_directories,
};

pub(in super::super) struct Os;

/// The directory of the system in which root keeps its command files: they are
/// needed only while it runs, and on Linux that one is in memory, so that no
/// command text outlasts a restart.
fn root_base(system: SystemDirectories) -> &'static str {
    system.run
}

/// The `reachshell` directory in which a process of `euid` keeps its command
/// files, from the runtime and the home directory the environment names.
fn base_for(runtime: Option<PathBuf>, home: Option<PathBuf>) -> io::Result<PathBuf> {
    let base = match runtime {
        Some(runtime) => runtime,
        None => home
            .ok_or_else(|| io::Error::other("there is no home directory"))?
            .join(".local/state"),
    };
    Ok(base.join("reachshell"))
}

/// Whether `file` is, or leads to, a file that somebody may run.
fn is_program(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|data| data.is_file() && data.permissions().mode() & 0o111 != 0)
}

impl OperatingSystem for Os {
    fn default_shell() -> Shell {
        Shell::Sh
    }

    fn executable(shell: Shell) -> Result<PathBuf, RunError> {
        let name = match shell {
            Shell::Sh => "sh",
            Shell::Bash => "bash",
            Shell::Pwsh => "pwsh",
            Shell::Powershell | Shell::Cmd => return Err(RunError::ShellNotFound(shell)),
        };
        shell::candidates_on_path(name, std::env::var_os("PATH").as_deref())
            .find(|file| is_program(file))
            .ok_or(RunError::ShellNotFound(shell))
    }

    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command> {
        let mut command = Command::new(program);
        command.args(shell::arguments(shell)).arg(script);
        Ok(command)
    }

    fn withholds_what_loads_code(_elevated: bool) -> bool {
        false
    }

    fn added_environment(_elevated: bool) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Nobody but this user can move it.
    type Parent = ();

    fn default_parent() -> io::Result<(PathBuf, ())> {
        if let Some(system) = system_directories() {
            let parent = prepare_system_directory(Path::new(root_base(system)), "command_files")?;
            return Self::prepare_parent(&parent);
        }
        // Absolute, because the shell starts in another directory.
        let absolute = |path: Option<PathBuf>| path.filter(|path| path.is_absolute());
        // Checked too: what is a link here leads wherever it likes.
        let own = base_for(
            absolute(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)),
            absolute(std::env::home_dir()),
        )?;
        Self::prepare_parent(&own)?;
        Self::prepare_parent(&own.join("command_files"))
    }

    fn prepare_parent(parent: &Path) -> io::Result<(PathBuf, ())> {
        private_directory(parent)?;
        Ok((parent.to_owned(), ()))
    }

    fn create_run_dir((): &(), path: &Path) -> io::Result<()> {
        DirBuilder::new().mode(0o700).create(path)
    }

    fn owned_by_user(entry: &Metadata) -> bool {
        entry.uid() == rustix::process::geteuid().as_raw()
    }

    fn open_lock(path: &Path) -> io::Result<File> {
        let no_link = rustix::fs::OFlags::NOFOLLOW.bits();
        OpenOptions::new()
            .read(true)
            .write(true)
            // The flags of `open` are an `int` in C; none here is beyond one.
            .custom_flags(no_link.cast_signed())
            .open(path)
    }

    fn has_no_locks(_error: &io::Error) -> bool {
        // The standard library calls every such answer of `flock` unsupported,
        // on macOS too.
        false
    }

    fn hold(_path: &Path, _content: &[u8]) -> io::Result<Option<File>> {
        Ok(None)
    }

    fn is_in_use(_error: &io::Error) -> bool {
        // Nothing is held here.
        false
    }

    fn is_elevated() -> bool {
        rustix::process::geteuid().is_root()
    }

    fn named_home(_elevated: bool) -> Option<io::Result<PathBuf>> {
        None
    }

    fn release() -> Option<String> {
        let name = rustix::system::uname();
        name.release().to_str().ok().map(str::to_owned)
    }

    fn user_name() -> Option<String> {
        let user = rustix::process::geteuid();
        // `sudo` may have kept the environment of the person who called it.
        if user.is_root() {
            return Some("root".to_owned());
        }
        std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .ok()
            .or_else(|| Some(user.as_raw().to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_keeps_them_where_nothing_outlasts_a_restart() {
        let system = SystemDirectories {
            state: "/kept",
            run: "/while-running",
        };
        assert_eq!(root_base(system), "/while-running");
    }

    #[test]
    fn a_person_keeps_them_in_the_runtime_or_the_state_directory() {
        let runtime = base_for(Some("/run/user/1000".into()), Some("/home/anna".into()));
        assert_eq!(
            runtime.expect("a place"),
            Path::new("/run/user/1000/reachshell")
        );
        let without = base_for(None, Some("/home/anna".into()));
        assert_eq!(
            without.expect("a place"),
            Path::new("/home/anna/.local/state/reachshell")
        );
        assert!(base_for(None, None).is_err());
    }

    #[test]
    fn a_shell_is_a_file_that_may_be_run() {
        let dir = tempfile::tempdir().expect("a directory");
        let file = dir.path().join("sh");
        assert!(!is_program(&file), "not there");
        std::fs::write(&file, "").expect("a file");
        for (mode, runs) in [
            (0o600, false),
            (0o666, false),
            (0o700, true),
            (0o610, true),
            (0o601, true),
        ] {
            let permissions = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&file, permissions).expect("its mode");
            assert_eq!(is_program(&file), runs, "{mode:o}");
        }
        // Its mode says that it may be searched.
        assert!(!is_program(dir.path()), "a directory");
    }

    /// Nothing of another user is taken for a leftover of this one's.
    #[test]
    fn what_belongs_to_another_user_is_told_apart() {
        let file = tempfile::NamedTempFile::new().expect("a file");
        let own = file.path().metadata().expect("its owner");
        assert!(Os::owned_by_user(&own));
        // Root's, on every system.
        let root = Path::new("/").metadata().expect("its owner");
        assert_eq!(Os::owned_by_user(&root), Os::is_elevated());
    }
}
