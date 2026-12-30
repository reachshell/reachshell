//! Windows: every command runs in a Job Object of its own that closes with the
//! host program. No process may break away from it.

use std::any::Any;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use process_wrap::tokio::{
    ChildWrapper, CommandWrap, CreationFlags, JobObject, JobObjectChild, JobObjectHandle,
    KillOnDrop,
};
use reach_audit::Exit;
use reach_proto::exec::Shell;
use tokio::process::{ChildStderr, ChildStdout, Command};

/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as itself.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// `FILE_SHARE_READ` alone: whoever else opens the file may read it, and
/// neither write nor remove or rename it.
const FILE_SHARE_READ: u32 = 0x0000_0001;

use super::super::shell;
use super::{Group, OperatingSystem, Spawned, missing_pipe};

/// The process creation flag that gives a child a console of its own, without a
/// window, so no window opens for each command. The child also does not share
/// the console of the host program. This prevents accidental use of that
/// console, not intent: a process can still attach to it on purpose.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The exit code `TerminateJobObject` gives the processes it ends, so that a
/// shell killed here is told from one that exited by itself. Bit 29 marks it as
/// not one of the system's.
const KILLED_EXIT_CODE: u32 = 0xE052_5348;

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
        find_shell(
            shell,
            std::env::var_os("PATH").as_deref(),
            std::env::var_os("SystemRoot").map(PathBuf::from).as_deref(),
        )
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

    fn default_parent() -> io::Result<PathBuf> {
        // Not the temporary directory: `TMP` may point to one that every user
        // can write to. What is made here inherits the access list of the
        // profile, by default the user, SYSTEM and Administrators. An elevated
        // administrator still has that account's own profile.
        command_files_base(|name| std::env::var_os(name))
    }

    fn prepare_parent(parent: &Path) -> io::Result<()> {
        std::fs::create_dir_all(parent)
            .map_err(|error| io::Error::other(format!("{}: {error}", parent.display())))
    }

    fn create_run_dir(path: &Path) -> io::Result<()> {
        std::fs::create_dir(path)
    }

    fn owned_by_user(_entry: &std::fs::Metadata) -> bool {
        true
    }

    fn open_lock(path: &Path) -> io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    fn has_no_locks(error: &io::Error) -> bool {
        // `ERROR_INVALID_FUNCTION`: what a driver without byte-range locks
        // answers.
        error.raw_os_error() == Some(1)
    }

    fn hold(path: &Path, content: &[u8]) -> io::Result<Option<File>> {
        let changed = || {
            let text = "a command file is not what was written";
            io::Error::new(io::ErrorKind::InvalidData, text)
        };
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            // Followed, a link would have what it leads to held, and not the
            // name the shell is given.
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        // Asked by itself: a link reads as empty, as an empty command does.
        if file.metadata()?.is_symlink() {
            return Err(changed());
        }
        // One byte more than expected shows a longer file, however long.
        let limit = u64::try_from(content.len()).unwrap_or(u64::MAX);
        let mut found = Vec::with_capacity(content.len().saturating_add(1));
        (&file)
            .take(limit.saturating_add(1))
            .read_to_end(&mut found)?;
        if found != content {
            return Err(changed());
        }
        Ok(Some(file))
    }

    fn is_in_use(error: &io::Error) -> bool {
        // `ERROR_SHARING_VIOLATION` and `ERROR_LOCK_VIOLATION`.
        matches!(error.raw_os_error(), Some(32 | 33))
    }

    fn is_elevated() -> bool {
        privilege::is_elevated().unwrap_or(true)
    }

    fn release() -> Option<String> {
        None
    }

    fn user_name() -> Option<String> {
        std::env::var("USERNAME").ok()
    }
}

/// The absolute path of the shell, searched for on `path`, or in the system
/// directory under `system_root`.
fn find_shell(shell: Shell, path: Option<&OsStr>, system_root: Option<&Path>) -> Option<PathBuf> {
    let system32 = system_root?.join("System32");
    // The two shells of the system are taken from the system directory only, so
    // that no file planted on the `PATH` can stand in for them.
    let system = |relative: &str| {
        let file = system32.join(relative);
        (file.is_absolute() && file.is_file()).then_some(file)
    };
    let name = match shell {
        Shell::Cmd => return system("cmd.exe"),
        Shell::Powershell => return system(r"WindowsPowerShell\v1.0\powershell.exe"),
        Shell::Pwsh => return shell::find_on_path("pwsh", path, Path::is_file),
        Shell::Sh => "sh",
        Shell::Bash => "bash",
    };
    // A `bash` in the system directory starts the Windows Subsystem for Linux,
    // which cannot read a `C:\` path and runs outside the job.
    let system32 = system32.canonicalize().ok();
    shell::find_on_path(name, path, |file| {
        file.is_file()
            && file.canonicalize().is_ok_and(|file| {
                !system32
                    .as_deref()
                    .is_some_and(|system32| file.starts_with(system32))
            })
    })
}

/// `%LOCALAPPDATA%\reachshell\run`, created if need be. Fails unless it lies
/// inside `%USERPROFILE%`: there is no other place to fall back to.
fn command_files_base(variable: impl Fn(&str) -> Option<OsString>) -> io::Result<PathBuf> {
    let directory = |name: &str| {
        variable(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other(format!("{name} does not name a directory")))
    };
    let profile = directory("USERPROFILE")?.canonicalize()?;
    let local = directory("LOCALAPPDATA")?;
    // Resolved before comparing, so that neither `..` nor a junction leads out.
    let inside = |path: &Path| {
        let resolved = path.canonicalize()?;
        if resolved != profile && resolved.starts_with(&profile) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{}: it is not inside the user's profile",
                path.display()
            )))
        }
    };
    // Before anything is created there.
    inside(&local)?;
    let base = local.join("reachshell").join("run");
    std::fs::create_dir_all(&base)?;
    inside(&base)?;
    Ok(base)
}

pub(in super::super) struct Process {
    child: Box<dyn ChildWrapper>,
    status: Option<ExitStatus>,
}

pub(in super::super) struct Job(JobObjectHandle);

impl Group for Job {
    fn kill(&self) {
        // Fails only if the job is already gone.
        let _ = self.0.terminate(KILLED_EXIT_CODE);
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

    fn exit_of(status: ExitStatus) -> Exit {
        match status.code() {
            Some(code) if code.cast_unsigned() != KILLED_EXIT_CODE => Exit::Code(code),
            _ => Exit::Killed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn the_bash_of_the_system_directory_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Windows");
        let system32 = root.join("System32");
        let other = dir.path().join("git");
        for (shell, name) in [(Shell::Bash, "bash.exe"), (Shell::Sh, "sh.exe")] {
            file(&system32.join(name));
            let only_system = std::env::join_paths([&system32]).unwrap();
            assert_eq!(find_shell(shell, Some(&only_system), Some(&root)), None);
            file(&other.join(name));
            let both = std::env::join_paths([&system32, &other]).unwrap();
            assert_eq!(
                find_shell(shell, Some(&both), Some(&root)),
                Some(other.join(name))
            );
        }
    }

    #[test]
    fn command_files_go_inside_the_profile_or_nowhere() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("user");
        let local = profile.join("AppData").join("Local");
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let base = |profile: Option<&Path>, local: Option<&Path>| {
            command_files_base(|name| {
                let value = match name {
                    "USERPROFILE" => profile,
                    "LOCALAPPDATA" => local,
                    _ => panic!("asked for {name}"),
                };
                value.map(|path| path.as_os_str().to_owned())
            })
        };
        let found = base(Some(&profile), Some(&local)).unwrap();
        assert_eq!(found, local.join("reachshell").join("run"));
        assert!(found.is_dir());

        let escaping = profile.join("..").join("elsewhere");
        for (profile, local) in [
            (None, Some(local.as_path())),
            (Some(profile.as_path()), None),
            (Some(profile.as_path()), Some(Path::new("AppData"))),
            (Some(profile.as_path()), Some(outside.as_path())),
            (Some(profile.as_path()), Some(escaping.as_path())),
            (Some(profile.as_path()), Some(profile.as_path())),
        ] {
            assert!(base(profile, local).is_err(), "{profile:?} {local:?}");
        }
        assert!(!outside.join("reachshell").exists());
    }
}
