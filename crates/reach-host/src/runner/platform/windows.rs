//! Windows: every command runs in a Job Object of its own that closes with the
//! host program. No process may break away from it.

use std::any::Any;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsHandle as _;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::ExitStatus;
use std::sync::OnceLock;

use process_wrap::tokio::{
    ChildWrapper, CommandWrap, CreationFlags, JobObject, JobObjectChild, JobObjectHandle,
    KillOnDrop,
};
use reach_audit::Exit;
use reach_proto::exec::Shell;
use reach_transfer::windows::{
    Label, NO_READ_UP, NO_WRITE_UP, create_dir_in, create_labelled_dir, hold_dir,
    keeps_lower_levels_out, label_of, own_level, profile_directory, program_folders, resolved_path,
    system_directory,
};
use tokio::process::{ChildStderr, ChildStdout, Command};

/// `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened as itself.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// `FILE_SHARE_READ` alone: whoever else opens the file may read it, and
/// neither write nor remove or rename it.
const FILE_SHARE_READ: u32 = 0x0000_0001;

use super::super::{RunError, shell};
use super::find::{self, Found, Places, find_shell};
use super::{Group, OperatingSystem, Spawned, missing_pipe};
use crate::platform::local_application_data;

/// The process creation flag that gives a child a console of its own, without a
/// window, so no window opens for each command. The child also does not share
/// the console of the host program. This prevents accidental use of that
/// console, not intent: a process can still attach to it on purpose.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The exit code `TerminateJobObject` gives the processes it ends, so that a
/// shell killed here is told from one that exited by itself. Bit 29 marks it as
/// not one of the system's.
const KILLED_EXIT_CODE: u32 = 0xE052_5348;

/// The longest path, without the NUL, that every program takes in its plain form.
const LONGEST_PLAIN_PATH: usize = 259;

/// Room for what is named in the parent of the run directories: a run directory
/// and a command file in it.
const ROOM_FOR_NAMES: usize = 64;

/// See [`AFTER_CHECK`].
#[cfg(test)]
type AfterCheck = Option<Box<dyn Fn(&Path)>>;

#[cfg(test)]
thread_local! {
    /// What a test of this thread has put after the check of an elevated host's
    /// folder, and before anything is made in it. It is given the folder's path.
    pub(in super::super) static AFTER_CHECK: std::cell::RefCell<AfterCheck> =
        const { std::cell::RefCell::new(None) };
}

pub(in super::super) struct Os;

impl OperatingSystem for Os {
    fn default_shell() -> Shell {
        let path = std::env::var_os("PATH");
        places().map_or(Shell::Powershell, |places| {
            find::default_shell(path.as_deref(), places, Self::is_elevated())
        })
    }

    fn executable(shell: Shell) -> Result<PathBuf, RunError> {
        let path = std::env::var_os("PATH");
        let places = places().ok_or(RunError::ShellNotFound(shell))?;
        match find_shell(shell, path.as_deref(), places, Self::is_elevated()) {
            Found::Shell(file) => Ok(file),
            Found::OutOfReach => Err(RunError::ShellOutOfReach(shell)),
            Found::Missing => Err(RunError::ShellNotFound(shell)),
        }
    }

    fn shell_command(shell: Shell, program: &Path, script: &Path) -> io::Result<Command> {
        // `cmd` answers such a path with an exit code of its own, and the others
        // take it for one below the current directory.
        if matches!(shell, Shell::Cmd | Shell::Bash | Shell::Sh) && is_verbatim(script) {
            return Err(io::Error::other(if !is_on_a_drive(script) {
                "this shell cannot run a script from a folder that is not on a drive with a letter"
            } else if same_in_plain_form(script).is_some() {
                "this shell cannot run a script from a path that long"
            } else {
                "this shell would look for its script in another directory; a name in the path of \
                 the command files may end in a dot"
            }));
        }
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

    fn withholds_what_loads_code(elevated: bool) -> bool {
        elevated
    }

    fn added_environment(elevated: bool) -> &'static [(&'static str, &'static str)] {
        if elevated {
            // That it is there counts, not what it says.
            &[("NoDefaultCurrentDirectoryInExePath", "1")]
        } else {
            &[]
        }
    }

    /// The held folder of an elevated host.
    type Parent = Option<File>;

    fn default_parent() -> io::Result<(PathBuf, Option<File>)> {
        // Not the temporary directory: `TMP` may point to one that every user
        // can write to. What is made here inherits the access list of the
        // profile, by default the user, SYSTEM and Administrators. An elevated
        // administrator still has that account's own profile.
        let elevated = Self::is_elevated();
        let folders = UserFolders::of(|name| std::env::var_os(name), elevated)?;
        default_parent_in(&folders, elevated)
    }

    fn prepare_parent(parent: &Path) -> io::Result<(PathBuf, Option<File>)> {
        prepare(parent, Self::is_elevated(), |_| Ok(()))
    }

    fn create_run_dir(parent: &Option<File>, path: &Path) -> io::Result<()> {
        let Some(folder) = parent else {
            return std::fs::create_dir(path);
        };
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let made = create_dir_in(folder, name)?;
        if label_of(made.as_handle())? == Some(own_label()?) {
            return Ok(());
        }
        drop(made);
        let _ = std::fs::remove_dir(path);
        Err(io::Error::other(
            "what is made in it is not kept from programs without administrator rights",
        ))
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

    fn named_home(_elevated: bool) -> Option<io::Result<PathBuf>> {
        None
    }

    fn release() -> Option<String> {
        None
    }

    fn user_name() -> Option<String> {
        std::env::var("USERNAME").ok()
    }
}

/// Asked of the system once: nothing changes them while a host runs. None if it does
/// not name its own directory, and then there is no shell.
fn places() -> Option<&'static Places> {
    static PLACES: OnceLock<Option<Places>> = OnceLock::new();
    let ask = || {
        Some(Places {
            system: system_directory().ok()?,
            programs: find::known_programs(program_folders()),
        })
    };
    PLACES.get_or_init(ask).as_ref()
}

/// Where the files of the user are that this process runs as.
#[derive(Debug, PartialEq, Eq)]
pub(in super::super) struct UserFolders {
    /// The profile, resolved, so that what is compared with it can be too.
    pub(in super::super) profile: PathBuf,
    /// What programs keep there for this computer.
    pub(in super::super) local: PathBuf,
}

impl UserFolders {
    /// `%USERPROFILE%` and `%LOCALAPPDATA%`. For an elevated host neither: any program
    /// of the user can set them for it. It asks the system for the profile, and takes
    /// the folder that Windows makes there. Not the known folder of that name, which
    /// the user's registry can send elsewhere.
    pub(in super::super) fn of(
        variable: impl Fn(&str) -> Option<OsString>,
        elevated: bool,
    ) -> io::Result<Self> {
        if elevated {
            let profile = profile_directory()?;
            return Ok(Self {
                local: profile.join("AppData").join("Local"),
                profile: profile.canonicalize()?,
            });
        }
        Ok(Self {
            profile: directory(&variable, "USERPROFILE")?.canonicalize()?,
            local: local_application_data(&variable, elevated)?,
        })
    }
}

fn directory(variable: &impl Fn(&str) -> Option<OsString>, name: &str) -> io::Result<PathBuf> {
    variable(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other(format!("{name} does not name a directory")))
}

/// Fails unless `resolved` is below `profile`. Both have been resolved, so that
/// neither `..` nor a junction leads out.
fn is_inside(resolved: &Path, profile: &Path) -> io::Result<()> {
    if resolved != profile && resolved.starts_with(profile) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{}: it is not inside the user's profile",
            resolved.display()
        )))
    }
}

/// `reachshell\run` in the folder for local application data, or `run-elevated`
/// there for an elevated host. What is above it is created if need be, and `run`
/// itself; `run-elevated` is for [`prepare`] to make. Fails unless it lies inside the
/// profile: there is no other place to fall back to.
fn command_files_base(folders: &UserFolders, elevated: bool) -> io::Result<PathBuf> {
    let inside = |path: &Path| is_inside(&path.canonicalize()?, &folders.profile);
    // Before anything is created there.
    inside(&folders.local)?;
    let own = folders.local.join("reachshell");
    let (base, made) = if elevated {
        (own.join("run-elevated"), own)
    } else {
        (own.join("run"), own.join("run"))
    };
    std::fs::create_dir_all(&made)?;
    inside(&made)?;
    Ok(base)
}

/// [`OperatingSystem::default_parent`] in these folders.
pub(in super::super) fn default_parent_in(
    folders: &UserFolders,
    elevated: bool,
) -> io::Result<(PathBuf, Option<File>)> {
    let base = command_files_base(folders, elevated)?;
    prepare(&base, elevated, |resolved| {
        is_inside(resolved, &folders.profile)
    })
}

/// [`OperatingSystem::prepare_parent`]. The folder of an elevated host has to be
/// `allowed` too, by where it really is.
fn prepare(
    parent: &Path,
    elevated: bool,
    allowed: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<(PathBuf, Option<File>)> {
    let prepared = if elevated {
        labelled_folder(parent, allowed).map(|(path, held)| (path, Some(held)))
    } else {
        std::fs::create_dir_all(parent).map(|()| (parent.to_owned(), None))
    };
    prepared.map_err(|error| io::Error::other(format!("{}: {error}", parent.display())))
}

/// The label of what an elevated host makes for itself: programs of a lower level
/// than this process can neither write nor read it.
fn own_label() -> io::Result<Label> {
    Ok(Label {
        level: own_level()?,
        mask: NO_WRITE_UP | NO_READ_UP,
    })
}

/// The folder of an elevated host, made with its label unless it is there, and
/// the path by which it is used.
///
/// It has to be on a built-in drive of this computer with NTFS. Elsewhere what is asked
/// of the handle can be untrue: a server answers for a share as it likes.
///
/// Programs that are not elevated can write what is above it, so until it is held
/// any of that can be exchanged, the folder too. Therefore it is held first, and
/// all else is asked of the handle: whether it has the label, and where it is.
/// From then on neither the folder nor one above that place can be renamed or
/// replaced (NTFS). The path that was given may have a junction in it, which can
/// be, and is not used again.
fn labelled_folder(
    folder: &Path,
    allowed: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<(PathBuf, File)> {
    let label = own_label()?;
    if let Some(above) = folder.parent() {
        std::fs::create_dir_all(above)?;
    }
    match create_labelled_dir(folder, label) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let held = hold_dir(folder)?;
    if !keeps_lower_levels_out(&held)? {
        return Err(io::Error::other(
            "it is not on a drive of this computer with NTFS, so other programs may be able to \
             change what is in it",
        ));
    }
    if label_of(held.as_handle())? != Some(label) {
        return Err(io::Error::other(
            "it was not made by a host with administrator rights, so other programs may be \
             able to change what is in it; remove this folder and start again",
        ));
    }
    let resolved = resolved_path(&held)?;
    allowed(&resolved)?;
    let path = plain(&resolved).unwrap_or(resolved);
    #[cfg(test)]
    AFTER_CHECK.with_borrow(|after| {
        if let Some(after) = after {
            after(&path);
        }
    });
    Ok((path, held))
}

/// Whether the path begins with `\\?\`.
fn is_verbatim(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim())
}

/// Whether the path begins with `\\?\C:\`, and not with a share or a volume.
fn is_on_a_drive(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
}

/// `C:\…` for a resolved folder `\\?\C:\…`, which `cmd`, `bash` and `sh` do not
/// take. None where the plain form would not mean the same, or gets too long for
/// them with what is named in the folder.
fn plain(resolved: &Path) -> Option<PathBuf> {
    let plain = same_in_plain_form(resolved)?;
    let length = plain.as_os_str().encode_wide().count();
    (length.saturating_add(ROOM_FOR_NAMES) <= LONGEST_PLAIN_PATH).then_some(plain)
}

/// `C:\…` for `\\?\C:\…`, however long, unless it would not mean the same.
pub(super) fn same_in_plain_form(resolved: &Path) -> Option<PathBuf> {
    if !is_on_a_drive(resolved) {
        return None;
    }
    let units: Vec<u16> = resolved.as_os_str().encode_wide().skip(4).collect();
    let plain = PathBuf::from(OsString::from_wide(&units));
    // What the system reads it as: it would drop a dot at the end of a name.
    let read = std::path::absolute(&plain).ok()?;
    (read.as_os_str() == plain.as_os_str()).then_some(plain)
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

    /// Runs itself again with the variables that name the Windows directory.
    #[test]
    fn the_system_directory_is_not_taken_from_the_environment() {
        const REAL: &str = "REACH_HOST_TEST_SYSTEM_DIRECTORY";
        let shells = [
            (Shell::Cmd, "cmd.exe"),
            (Shell::Powershell, r"WindowsPowerShell\v1.0\powershell.exe"),
        ];
        if let Some(real) = std::env::var_os(REAL) {
            for (shell, name) in shells {
                let found = Os::executable(shell).unwrap().canonicalize().unwrap();
                let real = Path::new(&real).join(name).canonicalize().unwrap();
                assert_eq!(found, real);
            }
            return;
        }
        let real = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let planted = tempfile::tempdir().unwrap();
        for (_, name) in shells {
            file(&planted.path().join("System32").join(name));
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runner::platform::windows::tests::the_system_directory_is_not_taken_from_the_environment",
            ])
            .env(REAL, real)
            .env("SystemRoot", planted.path())
            .env("windir", planted.path())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && said.contains("1 passed"),
            "{output:?}"
        );
    }

    #[test]
    fn why_a_path_has_no_plain_form_is_said_as_it_is() {
        for folder in [
            r"\\?\UNC\server\share",
            r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}",
        ] {
            let script = Path::new(folder).join("command.cmd");
            let refused = Os::shell_command(Shell::Cmd, Path::new("cmd"), &script);
            let said = refused.err().unwrap().to_string();
            assert!(said.contains("not on a drive with a letter"), "{said}");
            assert!(!said.contains("dot") && !said.contains("long"), "{said}");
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
            let variable = |name: &str| {
                let value = match name {
                    "USERPROFILE" => profile,
                    "LOCALAPPDATA" => local,
                    _ => panic!("asked for {name}"),
                };
                value.map(|path| path.as_os_str().to_owned())
            };
            let folders = UserFolders::of(variable, false)?;
            let elevated = command_files_base(&folders, true);
            let found = command_files_base(&folders, false);
            assert_eq!(elevated.is_err(), found.is_err(), "{elevated:?} {found:?}");
            found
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

    #[test]
    fn command_files_of_an_elevated_host_are_in_another_folder() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("user");
        std::fs::create_dir(&profile).unwrap();
        let in_folder = |local: &Path, elevated| {
            let folders = UserFolders {
                profile: profile.canonicalize().unwrap(),
                local: local.to_owned(),
            };
            command_files_base(&folders, elevated)
        };
        // The profile itself is no place inside it.
        assert!(in_folder(&profile, true).is_err() && in_folder(&profile, false).is_err());

        let local = profile.join("Local");
        std::fs::create_dir(&local).unwrap();
        let of = |elevated| in_folder(&local, elevated).unwrap();
        assert_eq!(of(true), local.join(r"reachshell\run-elevated"));
        // Without its label it would not be used.
        assert!(!of(true).exists());
        assert_eq!(of(false), local.join(r"reachshell\run"));
        assert!(of(false).is_dir());
    }

    /// Asked of the held folder: the path that led there says nothing. The label
    /// is of the level of this process, whichever that is.
    #[test]
    fn where_the_folder_really_is_has_to_be_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let [inside, outside] = ["inside", "outside"].map(|name| dir.path().join(name));
        std::fs::create_dir_all(outside.join("own")).unwrap();
        std::fs::create_dir(&inside).unwrap();
        let link = inside.join("own");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, &outside.join("own")])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let [inside, outside] = [inside, outside].map(|path| path.canonicalize().unwrap());
        let folder = link.join("folder");
        let refused = prepare(&folder, true, |resolved| is_inside(resolved, &inside));
        let refused = refused.unwrap_err().to_string();
        assert!(refused.contains("not inside"), "{refused}");
        let (path, _held) = prepare(&folder, true, |path| is_inside(path, &outside)).unwrap();
        assert_eq!(path.canonicalize().unwrap(), outside.join(r"own\folder"));
    }

    #[test]
    fn a_resolved_path_is_used_in_the_plain_form_where_that_means_the_same() {
        let of = |path: &str| plain(Path::new(path));
        assert_eq!(of(r"\\?\C:\a b\run"), Some(r"C:\a b\run".into()));
        for other in [
            r"\\?\C:\dot.\run",
            r"\\?\C:\run ",
            r"\\?\UNC\server\share\run",
            r"\\?\Volume{1}\run",
            r"C:\run",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
        let long = |length| format!(r"\\?\C:\{}", "d".repeat(length - 3));
        let most = LONGEST_PLAIN_PATH - ROOM_FOR_NAMES;
        assert!(of(&long(most)).is_some());
        assert!(of(&long(most + 1)).is_none());
    }

    /// The longest names that are made in the parent of the run directories.
    #[test]
    fn there_is_room_for_the_names_in_the_folder() {
        let names = r"\unlocked-0123456789abcdef\command-0123456789abcdef.ps1";
        assert!(names.len() <= ROOM_FOR_NAMES);
    }

    #[test]
    fn a_shell_that_would_not_find_its_script_is_not_started() {
        let script = Path::new(r"\\?\C:\long\command.cmd");
        for (shell, starts) in [
            (Shell::Cmd, false),
            (Shell::Bash, false),
            (Shell::Sh, false),
            (Shell::Powershell, true),
            (Shell::Pwsh, true),
        ] {
            let command = Os::shell_command(shell, Path::new("shell"), script);
            assert_eq!(command.is_ok(), starts, "{shell}");
        }
    }

    #[test]
    fn why_a_shell_is_not_started_is_said_as_it_is() {
        let said = |folder: &str| {
            let script = PathBuf::from(format!(r"\\?\C:\{folder}\command.cmd"));
            let refused = Os::shell_command(Shell::Cmd, Path::new("cmd"), &script);
            refused.err().unwrap().to_string()
        };
        let long = said(&"d".repeat(LONGEST_PLAIN_PATH));
        assert!(long.contains("a path that long"), "{long}");
        let dot = said("dot.");
        assert!(dot.contains("may end in a dot"), "{dot}");
        assert!(!dot.contains("long"), "{dot}");
    }

    /// That it is done is shown by the tests of `tests/elevated.rs`, and for a host
    /// that is not elevated by `tests/runner.rs`.
    #[test]
    fn only_an_elevated_host_keeps_variables_from_its_shells() {
        assert!(Os::withholds_what_loads_code(true));
        assert!(!Os::withholds_what_loads_code(false));
    }

    /// What the variable does is shown by the tests of `tests/elevated.rs`.
    #[test]
    fn only_an_elevated_host_adds_to_the_environment_of_a_command() {
        let names = |elevated| {
            Os::added_environment(elevated)
                .iter()
                .map(|(name, _)| *name)
        };
        let elevated: Vec<_> = names(true).collect();
        assert_eq!(elevated, ["NoDefaultCurrentDirectoryInExePath"]);
        assert_eq!(names(false).count(), 0);
    }
}
