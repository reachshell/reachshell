//! Windows: every command runs in a Job Object of its own that closes with the
//! host program. No process may break away from it.

use std::any::Any;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use process_wrap::tokio::{
    ChildWrapper, CommandWrap, CreationFlags, JobObject, JobObjectChild, JobObjectHandle,
    KillOnDrop,
};
use reach_proto::exec::Shell;
use tempfile::TempDir;
use tokio::process::{ChildStderr, ChildStdout, Command};

use super::super::shell;
use super::{Group, OperatingSystem, Spawned, missing_pipe};

/// The process creation flag that gives a child a console of its own, without a
/// window: it cannot write to the console of the host program, past the live
/// view, and no window opens for each command.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(in super::super) struct Os;

impl OperatingSystem for Os {
    fn default_shell() -> Shell {
        if Self::executable(Shell::Pwsh).is_some() {
            Shell::Pwsh
        } else {
            Shell::Powershell
        }
    }

    fn executable(shell: Shell) -> Option<PathBuf> {
        // The two shells of the system are taken from the system directory
        // only, so that no file planted on the `PATH` can stand in for them.
        let system = |relative: &str| {
            let root = PathBuf::from(std::env::var_os("SystemRoot")?);
            let file = root.join("System32").join(relative);
            (file.is_absolute() && file.is_file()).then_some(file)
        };
        let name = match shell {
            Shell::Cmd => return system("cmd.exe"),
            Shell::Powershell => return system(r"WindowsPowerShell\v1.0\powershell.exe"),
            Shell::Sh => "sh",
            Shell::Bash => "bash",
            Shell::Pwsh => "pwsh",
        };
        shell::find_on_path(name, std::env::var_os("PATH").as_deref(), Path::is_file)
    }

    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command> {
        let mut command = Command::new(program);
        if shell != Shell::Cmd {
            command.args(shell::arguments(shell)).arg(script);
            return Ok(command);
        }
        // `cmd` parses its command line itself: a path with `&` or `(` must be
        // quoted, and `%` in it would be expanded even so.
        if script.as_os_str().as_encoded_bytes().contains(&b'%') {
            return Err(io::Error::other(
                "cmd cannot run a script from a directory with % in its name",
            ));
        }
        // With `/S`, `cmd` removes the outer quotes and keeps the inner ones.
        let mut quoted = OsString::from("\"\"");
        quoted.push(script);
        quoted.push("\"\"");
        command
            .args(["/S"])
            .args(shell::arguments(shell))
            .raw_arg(quoted);
        Ok(command)
    }

    fn private_dir() -> io::Result<TempDir> {
        // The temporary directory lies in the user's profile, whose access list
        // admits that user, the system and administrators; new files inherit it.
        tempfile::Builder::new()
            .prefix("reachshell-")
            .tempdir_in(std::path::absolute(std::env::temp_dir())?)
    }

    fn is_elevated() -> bool {
        privilege::is_elevated().unwrap_or(true)
    }
}

pub(in super::super) struct Process {
    child: Box<dyn ChildWrapper>,
    status: Option<ExitStatus>,
}

pub(in super::super) struct Job(JobObjectHandle);

impl Group for Job {
    fn kill(&self) {
        // Fails only if the job is already gone.
        let _ = self.0.terminate(1);
    }
}

impl Spawned for Process {
    type Group = Job;

    fn spawn(command: Command) -> io::Result<(Self, Job)> {
        // `JobObject` creates the process suspended, assigns it to the job and
        // only then resumes it. `KillOnDrop` makes the job close its processes
        // when its last handle goes, also if this program is killed.
        let mut command = CommandWrap::from(command);
        command
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(KillOnDrop)
            .wrap(JobObject);
        let mut child = command.spawn()?;
        let wrapper: &dyn Any = child.as_ref();
        let job = wrapper
            .downcast_ref::<JobObjectChild>()
            .map(|child| Job(child.job_handle().clone()));
        let Some(job) = job else {
            let _ = child.start_kill();
            return Err(io::Error::other("the shell is not in a job"));
        };
        Ok((
            Self {
                child,
                status: None,
            },
            job,
        ))
    }

    fn take_output(&mut self) -> io::Result<(ChildStdout, ChildStderr)> {
        match (self.child.stdout().take(), self.child.stderr().take()) {
            (Some(stdout), Some(stderr)) => Ok((stdout, stderr)),
            _ => Err(missing_pipe()),
        }
    }

    async fn exited(&mut self) -> io::Result<()> {
        // The wrapper's own `wait` would wait for the whole job.
        self.status = Some(self.child.inner_mut().wait().await?);
        Ok(())
    }

    async fn status(&mut self) -> io::Result<ExitStatus> {
        match self.status {
            Some(status) => Ok(status),
            None => self.child.inner_mut().wait().await,
        }
    }
}
