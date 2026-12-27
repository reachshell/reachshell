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

/// The directory of root's command files. Under `sudo`, `HOME` and
/// `XDG_RUNTIME_DIR` may still be those of the person who called it, in which
/// that person can rename and replace what root makes. So root's files are in a
/// directory of the system, whatever the environment says.
const SYSTEM_DIR: &str = if cfg!(target_os = "linux") {
    "/var/lib/reachshell"
} else {
    "/var/db/reachshell"
};

/// The `reachshell` directory in which a process of `euid` keeps its command
/// files, from the runtime and the home directory the environment names.
fn base_for(euid: u32, runtime: Option<PathBuf>, home: Option<PathBuf>) -> io::Result<PathBuf> {
    if euid == 0 {
        return Ok(PathBuf::from(SYSTEM_DIR));
    }
    let base = match runtime {
        Some(runtime) => runtime,
        None => home
            .ok_or_else(|| io::Error::other("there is no home directory"))?
            .join(".local/state"),
    };
    Ok(base.join("reachshell"))
}

/// Why a directory, as `lstat` describes it, is not one of `euid`'s own that
/// nobody else can use.
fn refusal(is_link: bool, is_dir: bool, owner: u32, mode: u32, euid: u32) -> Option<String> {
    if is_link {
        Some("it is a link".to_owned())
    } else if !is_dir {
        Some("it is not a directory".to_owned())
    } else if owner != euid {
        Some(format!(
            "it belongs to user {owner}, and this program runs as user {euid}"
        ))
    } else if mode & 0o077 != 0 {
        Some(format!(
            "others have access to it (mode {:o})",
            mode & 0o777
        ))
    } else {
        None
    }
}

/// Why the directory above root's is not one in which only root can write.
fn refusal_above(owner: u32, mode: u32) -> Option<String> {
    (owner != 0 || mode & 0o022 != 0).then(|| {
        format!(
            "others than root can write in the directory above (user {owner}, mode {:o})",
            mode & 0o777
        )
    })
}

fn unusable(directory: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {why}", directory.display()))
}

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
        let absolute = |path: Option<PathBuf>| path.filter(|path| path.is_absolute());
        let euid = rustix::process::geteuid().as_raw();
        // Checked too: what is a link here leads wherever it likes.
        let own = base_for(
            euid,
            absolute(std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)),
            absolute(std::env::home_dir()),
        )?;
        // No test: it takes root, and the directory of the system. What it
        // decides is in `refusal_above`, which is tested by itself.
        if euid == 0 {
            let above = own.parent().unwrap_or(&own);
            let found = fs::metadata(above).map_err(|error| unusable(above, error))?;
            if let Some(why) = refusal_above(found.uid(), found.mode()) {
                return Err(unusable(&own, why));
            }
        }
        Self::prepare_parent(&own)?;
        Ok(own.join("command_files"))
    }

    fn prepare_parent(parent: &Path) -> io::Result<()> {
        // What is there already is judged by the check, not by this.
        let created = DirBuilder::new().recursive(true).mode(0o700).create(parent);
        let found = match fs::symlink_metadata(parent) {
            Ok(found) => found,
            Err(error) => return Err(unusable(parent, created.err().unwrap_or(error))),
        };
        let refused = refusal(
            found.is_symlink(),
            found.is_dir(),
            found.uid(),
            found.mode(),
            rustix::process::geteuid().as_raw(),
        );
        match refused {
            Some(why) => Err(unusable(parent, why)),
            None => Ok(()),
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

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u32 = 0;
    const PERSON: u32 = 1000;

    fn base(euid: u32) -> PathBuf {
        base_for(
            euid,
            Some("/run/user/1000".into()),
            Some("/home/anna".into()),
        )
        .expect("a place")
    }

    /// `sudo` may keep `HOME` and `XDG_RUNTIME_DIR`, which belong to the person
    /// and not to root. Root's files are nowhere near them.
    #[test]
    fn root_keeps_command_files_in_a_directory_of_the_system() {
        let system = if cfg!(target_os = "linux") {
            "/var/lib/reachshell"
        } else {
            "/var/db/reachshell"
        };
        assert_eq!(base(ROOT), Path::new(system));
        assert_eq!(
            base_for(ROOT, None, None).expect("a place"),
            Path::new(system)
        );
    }

    #[test]
    fn a_person_keeps_them_in_the_runtime_or_the_state_directory() {
        assert_eq!(base(PERSON), Path::new("/run/user/1000/reachshell"));
        let without = base_for(PERSON, None, Some("/home/anna".into()));
        assert_eq!(
            without.expect("a place"),
            Path::new("/home/anna/.local/state/reachshell")
        );
        assert!(base_for(PERSON, None, None).is_err());
    }

    /// A directory, by what `lstat` says of it.
    #[test]
    fn only_a_private_directory_of_this_user_is_used() {
        let said = |is_link, is_dir, owner, mode| refusal(is_link, is_dir, owner, mode, PERSON);
        assert_eq!(said(false, true, PERSON, 0o700), None);
        for (refused, says) in [
            (said(true, false, PERSON, 0o777), "is a link"),
            (said(false, false, PERSON, 0o600), "is not a directory"),
            (said(false, true, ROOT, 0o700), "belongs to user 0"),
            (said(false, true, PERSON, 0o750), "others have access"),
        ] {
            let refused = refused.expect(says);
            assert!(refused.contains(says), "{refused}");
        }
    }

    /// The directory above root's: no other user may be able to write in it.
    #[test]
    fn roots_directory_is_in_one_that_only_root_can_write() {
        assert_eq!(refusal_above(ROOT, 0o755), None);
        for refused in [
            refusal_above(PERSON, 0o755),
            refusal_above(ROOT, 0o775),
            refusal_above(ROOT, 0o757),
        ] {
            assert!(refused.is_some());
        }
    }
}
