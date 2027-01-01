//! The command runner: starts one command of the helper in a shell on the host,
//! streams its output, and makes sure that nothing it started stays behind.
//!
//! # The kill group
//!
//! Every command is started in a group of its own, a new session on Unix and a
//! Job Object on Windows, and is a member before it executes anything. A session
//! of its own also leaves the command without a controlling terminal: it cannot
//! write or type into the terminal of the host program. The [`Runner`] keeps the groups of all running commands; together they are its
//! kill group. A group is killed when its shell exits, when its run is stopped
//! in any way (timeout, the consumer of the output gone, the future dropped),
//! and by [`Runner::kill_all`], which also runs on drop. A command that is just
//! being started then is in no group the runner knows yet: it is killed by
//! whoever starts it, as soon as it has been started.
//!
//! What this cannot reach is listed in the threat model, threat 12.
//!
//! # Command files
//!
//! Each runner keeps them in a run directory of its own, which it removes when
//! it goes. A host that is stopped hard leaves it behind, and the next runner
//! of the same user removes it when it starts; see `run_dir`.
//!
//! # What a command gets
//!
//! The text is written to a new file that only the host's user can read, and
//! the shell is started on that file: the text is never part of a command line.
//! On Windows the file is then held open, compared with the text through that
//! handle, and kept until the shell has exited: until then nobody can write,
//! rename, replace or remove it. A file that cannot be held is not run. What
//! that leaves open is in the threat model, threat 19. An elevated host on
//! Windows moreover keeps its files in a folder with an integrity label, which
//! programs of the same user that are not elevated can neither write nor read,
//! holds that folder, and names every file by where the held folder really is.
//! There is no terminal, so a program that asks for a password fails.
//! Standard input is closed, the working directory is the home directory of the
//! host's user (for an elevated host on Windows the one that the system names, whatever
//! the variables say), and the environment is that of the host program: a support session
//! is about that person's machine as they have set it up. Three things differ. The
//! relay token is not in it. An elevated host on Windows keeps from its shells the
//! variables by which .NET, `bash` and `sh` load code ([`shell::loads_code`]), which
//! programs that are not elevated can set. And it adds a variable by which `cmd`
//! and `CreateProcess` do not find programs in the working directory by their bare
//! names; programs that are not elevated can put some there. `ShellExecute` still
//! finds them. What else a command takes from the environment is in threat 19.
//!
//! Shells are found on the `PATH`, but `cmd` and `powershell` in the system
//! directory. An elevated host on Windows starts only a shell that programs which
//! are not elevated cannot change; see `platform`.

mod platform;
mod run_dir;
mod shell;

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use bytes::Bytes;
use reach_audit::Exit;
use reach_proto::exec::Shell;
use reach_proto::limits::{CLEAN_UP_LIMIT, MAX_COMMAND_LEN};
use reach_proto::relay::TOKEN_VARIABLE;
use reach_transfer::blocking;
use tempfile::TempPath;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use platform::{Group as _, OperatingSystem as _, Os, Process, Spawned as _};
pub use run_dir::Leftover;
use run_dir::RunDir;

/// Most bytes of output in one [`Chunk`].
const CHUNK_LEN: usize = 32 * 1024;

/// Once the group of a command is killed, the longest its output pipes are
/// waited on, in total. Time spent waiting for the consumer does not count.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Once the group of a command is killed, the most that is still read from one
/// pipe: more than a pipe can hold, so only a process that got away reaches it.
const DRAIN_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Attempts to remove a temporary file that a dying process still holds open.
const REMOVE_ATTEMPTS: u32 = 50;

/// Pause between those attempts.
const REMOVE_RETRY: Duration = Duration::from_millis(10);

/// Attempts to hold a command file that somebody else has open, as a virus
/// scanner may for a moment.
const HOLD_ATTEMPTS: u32 = 5;

/// Pause between those attempts.
const HOLD_PAUSE: Duration = Duration::from_millis(20);

/// Longest that [`Runner::wait_for_starts`] waits. Starting a process takes
/// milliseconds; one that takes longer than this, from a file system that does
/// not answer say, must not hold up whoever disconnects.
const START_WAIT: Duration = Duration::from_secs(1);

/// One command to run.
pub struct CommandSpec {
    /// Number of the command within its session.
    pub seq: u64,
    /// The shell to use, or `None` for [`Runner::default_shell`].
    pub shell: Option<Shell>,
    /// The command text.
    pub text: String,
    /// How long the whole run may take. The caller checks the range.
    pub timeout: Duration,
}

/// A piece of output, at most 32 KiB, as the command wrote it: any bytes.
pub enum Chunk {
    /// From standard output.
    Stdout(Bytes),
    /// From standard error.
    Stderr(Bytes),
}

/// Why a command was not run, or its run could not be followed.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The shell is not installed, or does not exist on this system.
    #[error("the shell {0} is not available on this computer")]
    ShellNotFound(Shell),
    /// An elevated host on Windows does not start a shell that programs without
    /// administrator rights can change.
    #[error("the shell {0} is installed where programs without administrator rights can change it")]
    ShellOutOfReach(Shell),
    /// The shell could not be started.
    #[error("the shell could not be started")]
    Spawn(#[source] io::Error),
    /// The text is longer than `MAX_COMMAND_LEN`.
    #[error("the command is too long")]
    TooLong,
    /// The text holds a NUL byte, which shells read differently from what a
    /// person sees.
    #[error("the command contains a NUL byte")]
    NulByte,
    /// [`Runner::kill_all`] was called: nothing runs here any more.
    #[error("the session has ended")]
    Closed,
    /// A temporary file, or following the running command, failed.
    #[error("running the command failed")]
    Io(#[source] io::Error),
    /// There is no directory for the command files that can be used. Says
    /// which, and why.
    #[error("the directory for command files cannot be used: {0}")]
    CommandFiles(#[source] io::Error),
}

/// Whether the host program runs with elevated privileges: as root, or with an
/// elevated token on Windows. If the system does not say, it counts as
/// elevated.
pub fn is_elevated() -> bool {
    Os::is_elevated()
}

/// The shells a command can name on this computer: those that would be started.
pub(crate) fn shells() -> Vec<Shell> {
    [
        Shell::Sh,
        Shell::Bash,
        Shell::Pwsh,
        Shell::Powershell,
        Shell::Cmd,
    ]
    .into_iter()
    .filter(|&shell| Os::executable(shell).is_ok())
    .collect()
}

/// The release of the operating system, where it says so.
pub(crate) fn release() -> Option<String> {
    Os::release()
}

/// The name of the user this process runs as.
pub(crate) fn user_name() -> Option<String> {
    Os::user_name()
}

/// The groups of the running commands.
///
/// The disconnect control takes the lock of these, from any thread and from a
/// panic hook. So it is only ever held for a look at the map and for kills,
/// neither of which waits for anything or panics; never while a process is
/// being started.
#[derive(Default)]
struct Groups {
    /// True once [`Runner::kill_all`] was called: nothing is started any more.
    closed: bool,
    /// Commands that are being started and are not in `live` yet.
    starting: usize,
    next: u64,
    live: HashMap<u64, <Process as platform::Spawned>::Group>,
}

/// Runs commands and owns everything they start.
pub struct Runner {
    groups: Mutex<Groups>,
    /// Told when a command is no longer being started.
    started: Condvar,
    /// Tells the runs that [`Runner::kill_all`] was called, once it has killed.
    /// Whether a command may start is asked of `groups`.
    closed: watch::Sender<bool>,
    /// Holds the files of the running commands.
    scripts: RunDir,
    /// What holds those files open, so that they go with the runner even where
    /// a run was neither finished nor dropped. The locks in here are taken for
    /// a moment and never with that of `groups`.
    holds: Mutex<Vec<Weak<Mutex<Option<File>>>>>,
    /// The parent of the run directories, if something left behind in it could
    /// not be removed.
    not_cleared: Option<PathBuf>,
    /// See [`Runner::leftover`].
    leftover: Option<Leftover>,
    /// See [`Runner::cannot_lock`].
    cannot_lock: bool,
    /// Called when a process was started and its group is not known yet.
    #[cfg(test)]
    before_known: Mutex<Option<SlowStart>>,
    /// In place of [`START_WAIT`], for a test that must not run into it.
    #[cfg(test)]
    start_wait: Mutex<Option<Duration>>,
}

/// What a test has put after the start of every process.
#[cfg(test)]
pub(crate) type SlowStart = std::sync::Arc<dyn Fn() + Send + Sync>;

/// What a test has put before a step with a command file, whose path it is given.
#[cfg(test)]
type BeforeStep = std::sync::Arc<dyn Fn(&Path) + Send + Sync>;

#[cfg(test)]
thread_local! {
    /// Before a shell is looked for, on the thread that looks. Of one test only, as
    /// below.
    static BEFORE_LOOK: std::cell::RefCell<Option<SlowStart>> =
        const { std::cell::RefCell::new(None) };
    /// Before every attempt to hold a command file, which is closed by then.
    /// Of one test only: the test and its runs share a thread. A run hands it on
    /// to the thread that writes the file.
    static BEFORE_HOLD: std::cell::RefCell<Option<BeforeStep>> =
        const { std::cell::RefCell::new(None) };
    /// Before a shell is started, whose command file is held by then. Of one test
    /// only, whose runtime has one thread.
    static BEFORE_SPAWN: std::cell::RefCell<Option<BeforeStep>> =
        const { std::cell::RefCell::new(None) };
}

impl Runner {
    /// A runner with its own directory for command files, after removing those
    /// that hosts of this user left behind.
    ///
    /// The directories are in `reachshell/command_files`, under
    /// `$XDG_RUNTIME_DIR` or, without it, `~/.local/state` on Unix, and in
    /// `%LOCALAPPDATA%\reachshell\run` on Windows. An elevated host on Windows has
    /// them in `AppData\Local\reachshell\run-elevated` in the profile that the system
    /// names, whatever the variables say, which programs of the same user that are not
    /// elevated can neither write nor read, and looks at nothing in `run`.
    ///
    /// # Errors
    ///
    /// [`RunError::CommandFiles`] if there is no directory that only this user
    /// can use, and on Windows, for an elevated host, only elevated programs.
    /// Failing to remove what was left behind is no error; see
    /// [`Runner::not_cleared`].
    pub fn new() -> Result<Self, RunError> {
        let prepared = Os::default_parent().map_err(RunError::CommandFiles)?;
        Self::open_prepared(prepared, File::try_lock, CLEAN_UP_LIMIT)
    }

    /// [`Runner::new`] with another parent of the run directories, for tests.
    /// It has to be as private as the usual one.
    #[doc(hidden)]
    pub fn in_directory(parent: &Path) -> Result<Self, RunError> {
        Self::open(parent, File::try_lock)
    }

    /// [`Runner::in_directory`] with the call that locks a file.
    fn open(parent: &Path, try_lock: run_dir::TryLock) -> Result<Self, RunError> {
        Self::open_within(parent, try_lock, CLEAN_UP_LIMIT)
    }

    /// [`Runner::open`] with another limit for the clean-up than
    /// [`CLEAN_UP_LIMIT`].
    fn open_within(
        parent: &Path,
        try_lock: run_dir::TryLock,
        limit: Duration,
    ) -> Result<Self, RunError> {
        let prepared = Os::prepare_parent(parent).map_err(RunError::CommandFiles)?;
        Self::open_prepared(prepared, try_lock, limit)
    }

    /// A runner in a parent that was prepared, by the path that came with it and
    /// no other.
    fn open_prepared(
        (parent, held): (PathBuf, <Os as platform::OperatingSystem>::Parent),
        try_lock: run_dir::TryLock,
        limit: Duration,
    ) -> Result<Self, RunError> {
        let parent = parent.as_path();
        let scripts = RunDir::create(parent, held, try_lock).map_err(|error| {
            let named = format!("{}: {error}", parent.display());
            RunError::CommandFiles(io::Error::other(named))
        })?;
        // Before this runner can run anything. Without locks there is no
        // telling what is left behind, and nothing is removed.
        let cannot_lock = !scripts.is_locked();
        let deadline = std::time::Instant::now() + limit;
        let leftover = if cannot_lock {
            None
        } else {
            run_dir::clear_left_behind(parent, deadline, Os::owned_by_user).err()
        };
        Ok(Self {
            groups: Mutex::default(),
            started: Condvar::new(),
            closed: watch::Sender::new(false),
            scripts,
            holds: Mutex::default(),
            not_cleared: (cannot_lock || leftover.is_some()).then(|| parent.to_owned()),
            leftover,
            cannot_lock,
            #[cfg(test)]
            before_known: Mutex::default(),
            #[cfg(test)]
            start_wait: Mutex::default(),
        })
    }

    /// Where something is left of an earlier host that should have been
    /// removed, if anywhere.
    pub fn not_cleared(&self) -> Option<&Path> {
        self.not_cleared.as_deref()
    }

    /// What is left there, the first of it, and why. None also if nothing was
    /// looked at, because the file system cannot lock.
    pub fn leftover(&self) -> Option<&Leftover> {
        self.leftover.as_ref()
    }

    /// Whether the file system of the command files cannot lock files, so that
    /// nothing is cleared away.
    pub fn cannot_lock(&self) -> bool {
        self.cannot_lock
    }

    /// The shell of commands that name none: on Windows `pwsh` if it is on the
    /// `PATH`, for an elevated host in a program folder, and `powershell`
    /// otherwise; elsewhere `sh`. Looks on the disk, so not for a thread of the
    /// runtime.
    pub fn default_shell() -> Shell {
        Os::default_shell()
    }

    /// Runs one command and sends its output to `out`, waiting for the consumer
    /// when `out` is full.
    ///
    /// Returns once the shell has exited and its output is delivered; whatever
    /// the command left running is killed at that point. The command is also
    /// killed, with everything it started, when the timeout passes
    /// ([`Exit::TimedOut`]), when the receiver of `out` is dropped
    /// ([`Exit::Killed`]), when [`Runner::kill_all`] is called, and when the
    /// returned future is dropped.
    ///
    /// After `kill_all` the run does not wait for the consumer any more: it
    /// sends what `out` takes at once, discards the rest and returns. The exit
    /// is the shell's own: [`Exit::Killed`] if `kill_all` ended it, its real
    /// code if it had exited before, although output may then be missing.
    ///
    /// Needs a tokio runtime with I/O and time enabled.
    pub async fn run(&self, spec: CommandSpec, out: mpsc::Sender<Chunk>) -> Result<Exit, RunError> {
        if spec.text.len() > MAX_COMMAND_LEN {
            return Err(RunError::TooLong);
        }
        if spec.text.contains('\0') {
            return Err(RunError::NulByte);
        }
        if *self.closed.borrow() {
            return Err(RunError::Closed);
        }
        // Outside the execution, so that the group is killed before the file is
        // removed. If this future is dropped, dropping the file removes it.
        let mut script = None;
        let execution = self.execute(&spec, out, &mut script);
        let result = match tokio::time::timeout(spec.timeout, execution).await {
            Ok(result) => result,
            // Dropping the execution has killed the group.
            Err(_) => Ok(Exit::TimedOut),
        };
        if let Some(script) = script {
            script.remove().await;
        }
        result
    }

    /// Kills everything this runner started and refuses further commands.
    /// Every [`Runner::run`] in progress ends promptly, also one whose consumer
    /// takes nothing. Returns without waiting for the processes to be gone.
    ///
    /// Can be called from any thread, with a runtime or without. It waits for
    /// no command that is being started at that moment: that one is killed as
    /// soon as it has been.
    pub fn kill_all(&self) {
        let mut groups = self.groups();
        groups.closed = true;
        // The entries stay: each run removes its own.
        for group in groups.live.values() {
            group.kill();
        }
        drop(groups);
        // Announced only now: a run that hears of it stops reading its pipes,
        // and a shell still alive then would end on a broken pipe with an exit
        // code of its own instead of being killed.
        self.closed.send_replace(true);
    }

    /// After [`Runner::kill_all`]: waits until no command is being started any
    /// more, so that each of those is killed too, for at most [`START_WAIT`].
    /// For a caller after which the program may end: on Unix nobody would be
    /// left to kill what was just started.
    pub(crate) fn wait_for_starts(&self) {
        let limit = START_WAIT;
        #[cfg(test)]
        let limit = self
            .start_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or(limit);
        let _ = self
            .started
            .wait_timeout_while(self.groups(), limit, |groups| groups.starting > 0);
    }

    /// Another limit than [`START_WAIT`].
    #[cfg(test)]
    pub(crate) fn wait_for_starts_at_most(&self, limit: Duration) {
        *self
            .start_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(limit);
    }

    async fn execute(
        &self,
        spec: &CommandSpec,
        out: mpsc::Sender<Chunk>,
        script: &mut Option<Script>,
    ) -> Result<Exit, RunError> {
        let (shell, program) = look_for(spec.shell).await?;
        tracing::debug!(seq = spec.seq, %shell, "starting a command");
        let script = script.insert(self.write_script(shell, &spec.text).await?);
        let mut command = Os::shell_command(shell, &program, &script.path).map_err(RunError::Io)?;
        // The person's credential for the relay is not the command's.
        command.env_remove(TOKEN_VARIABLE);
        let elevated = Os::is_elevated();
        if Os::withholds_what_loads_code(elevated) {
            // Every name as it is there: of several that differ only in case the
            // system may read any.
            for (name, _) in std::env::vars_os().filter(|(name, _)| shell::loads_code(name)) {
                command.env_remove(name);
            }
        }
        command
            // After the removal, which must not take it away again.
            .envs(Os::added_environment(elevated).iter().copied())
            .current_dir(working_directory().map_err(RunError::Io)?)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(test)]
        if let Some(before) = BEFORE_SPAWN.with_borrow(Clone::clone) {
            before(&script.path);
        }
        let mut running = self.start(command)?;
        let id = running.id;
        let (stdout, stderr) = running.process.take_output().map_err(RunError::Spawn)?;

        let (ended, has_ended) = watch::channel(false);
        let closed = self.closed.subscribe();
        let exited = async {
            running.process.exited().await?;
            self.end(id);
            // The pumps may both be done already.
            let _ = ended.send(true);
            Ok(())
        };
        let streams = async {
            tokio::try_join!(
                async { exited.await.map_err(Stop::Io) },
                pump(
                    stdout,
                    Chunk::Stdout,
                    &out,
                    has_ended.clone(),
                    closed.clone()
                ),
                pump(stderr, Chunk::Stderr, &out, has_ended.clone(), closed),
            )
        };
        tokio::select! {
            // Noticed even while the command is silent.
            () = out.closed() => return Ok(Exit::Killed),
            done = streams => match done {
                Ok(_) => {}
                Err(Stop::ConsumerGone) => return Ok(Exit::Killed),
                Err(Stop::Io(error)) => return Err(RunError::Io(error)),
            },
        }

        let status = running.process.status().await.map_err(RunError::Io)?;
        // Asked of the status, not of `closed`: a shell that had exited before
        // `kill_all` keeps its own exit.
        Ok(Process::exit_of(status))
    }

    async fn write_script(&self, shell: Shell, text: &str) -> Result<Script, RunError> {
        let dir = self.scripts.path().to_owned();
        let content = shell::file_content(shell, text);
        #[cfg(test)]
        let before_hold = BEFORE_HOLD.with_borrow(Clone::clone);
        // If the run is dropped meanwhile, so is the result, and the file.
        let create = move || {
            #[cfg(test)]
            BEFORE_HOLD.set(before_hold);
            Script::create(&dir, shell, &content)
        };
        let script = blocking(create)
            .await
            .and_then(|script| script)
            .map_err(RunError::Io)?;
        let mut holds = self.holds.lock().unwrap_or_else(PoisonError::into_inner);
        // Those of runs that are over.
        holds.retain(|hold| hold.strong_count() > 0);
        holds.push(Arc::downgrade(&script.held));
        Ok(script)
    }

    /// Starts a process, not under the lock: that can take long, and `kill_all`
    /// must not wait for it. It misses nothing all the same. Either it sees the
    /// group, or it was there first, and then the process is not started or is
    /// killed here.
    fn start(&self, command: Command) -> Result<Running<'_>, RunError> {
        // Until the group is known or killed.
        let _starting = Starting::new(self)?;
        let (process, group) = Process::spawn(command).map_err(RunError::Spawn)?;
        #[cfg(test)]
        self.hold_a_start();
        let mut groups = self.groups();
        if groups.closed {
            // Before `process` is dropped, which may reap the shell.
            group.kill();
            return Err(RunError::Closed);
        }
        let id = groups.next;
        groups.next = id.wrapping_add(1);
        groups.live.insert(id, group);
        drop(groups);
        Ok(Running {
            runner: self,
            id,
            process,
        })
    }

    /// A slow start for a test: `hold` is called after every start of a process,
    /// on the thread that started it, before its group is known.
    #[cfg(test)]
    pub(crate) fn before_a_group_is_known(&self, hold: SlowStart) {
        *self
            .before_known
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hold);
    }

    #[cfg(test)]
    fn hold_a_start(&self) {
        let hold = self
            .before_known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hold) = hold {
            hold();
        }
    }

    /// Kills one command's group and forgets it.
    ///
    /// On Unix this must happen before the shell is reaped: until then its
    /// process ID, which names the group, cannot be given to another process.
    fn end(&self, id: u64) {
        let mut groups = self.groups();
        if let Some(group) = groups.live.remove(&id) {
            group.kill();
        }
    }

    fn groups(&self) -> MutexGuard<'_, Groups> {
        // Nothing under this lock can leave the map half changed.
        self.groups.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        // The run directory is removed when it is dropped, after this: one
        // attempt, so that no thread of the caller is blocked.
        self.kill_all();
        // The directory cannot be removed with a file in it that is held.
        let holds = self.holds.get_mut().unwrap_or_else(PoisonError::into_inner);
        for hold in holds.drain(..).filter_map(|hold| hold.upgrade()) {
            let_go(&hold);
        }
    }
}

/// A command that is being started, counted until this is dropped.
struct Starting<'a>(&'a Runner);

impl<'a> Starting<'a> {
    /// Fails once the runner is closed.
    fn new(runner: &'a Runner) -> Result<Self, RunError> {
        let mut groups = runner.groups();
        if groups.closed {
            return Err(RunError::Closed);
        }
        groups.starting = groups.starting.saturating_add(1);
        Ok(Self(runner))
    }
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        let mut groups = self.0.groups();
        groups.starting = groups.starting.saturating_sub(1);
        drop(groups);
        self.0.started.notify_all();
    }
}

/// A started command. Dropping it kills its group.
struct Running<'a> {
    runner: &'a Runner,
    id: u64,
    process: Process,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        // Runs before `process` is dropped, which may reap the shell.
        self.runner.end(self.id);
    }
}

/// The file of one command, held where the system can and removed on drop.
struct Script {
    /// Declared first, so that it is dropped before the file is removed: while
    /// it is there, this program cannot remove the file either.
    held: Arc<Mutex<Option<File>>>,
    path: TempPath,
}

fn let_go(held: &Mutex<Option<File>>) {
    drop(held.lock().unwrap_or_else(PoisonError::into_inner).take());
}

impl Script {
    fn create(dir: &Path, shell: Shell, content: &[u8]) -> io::Result<Self> {
        let mut file = tempfile::Builder::new()
            .prefix("command-")
            .suffix(shell::extension(shell))
            .rand_bytes(16)
            .tempfile_in(dir)?;
        io::Write::write_all(&mut file, content)?;
        // Closed here: Windows would let neither the shell nor `hold` open it
        // otherwise.
        let path = file.into_temp_path();
        let held = Arc::new(Mutex::new(hold(&path, content)?));
        Ok(Self { held, path })
    }

    /// Removes the file, waiting for a while if a dying process still holds it
    /// open, as Windows may.
    ///
    /// Dropping the file instead tries once. What that leaves goes with the
    /// run directory when the runner is dropped; if that fails too, the next
    /// runner removes it.
    async fn remove(self) {
        let_go(&self.held);
        for _ in 0..REMOVE_ATTEMPTS {
            match std::fs::remove_file(&self.path) {
                Ok(()) => return,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return,
                Err(_) => tokio::time::sleep(REMOVE_RETRY).await,
            }
        }
        tracing::warn!("a temporary file of a command could not be removed");
    }
}

/// [Holds](platform::OperatingSystem::hold) a command file, trying again for a
/// while if somebody else has it open. Nothing else passes. Each attempt compares the content anew, so what
/// somebody does to the file in between is noticed. Blocks the thread.
fn hold(path: &Path, content: &[u8]) -> io::Result<Option<File>> {
    let mut attempt = 1;
    loop {
        #[cfg(test)]
        if let Some(before) = BEFORE_HOLD.with_borrow(Clone::clone) {
            before(path);
        }
        match Os::hold(path, content) {
            Err(error) if attempt < HOLD_ATTEMPTS && Os::is_in_use(&error) => {
                attempt += 1;
                std::thread::sleep(HOLD_PAUSE);
            }
            ended => return ended,
        }
    }
}

/// The shell to start, or the one of commands that name none, and where it is. Not on
/// a thread of the runtime: the folders of the `PATH` are looked through, and one can
/// be on a disk or a share that takes its time.
async fn look_for(named: Option<Shell>) -> Result<(Shell, PathBuf), RunError> {
    #[cfg(test)]
    let before_look = BEFORE_LOOK.with_borrow(Clone::clone);
    let look = move || {
        #[cfg(test)]
        if let Some(before) = before_look {
            before();
        }
        let shell = named.unwrap_or_else(Os::default_shell);
        Ok((shell, Os::executable(shell)?))
    };
    blocking(look).await.map_err(RunError::Io)?
}

/// Where commands start, and what a relative path of a transfer is under: the
/// home directory of the user, or the temporary one without it. An elevated host on
/// Windows asks the system and not the environment, which names both, and has no other.
pub(crate) fn working_directory() -> io::Result<PathBuf> {
    working_directory_of(Os::is_elevated())
}

fn working_directory_of(elevated: bool) -> io::Result<PathBuf> {
    Os::named_home(elevated).unwrap_or_else(|| Ok(usable_home(std::env::home_dir())))
}

fn usable_home(home: Option<PathBuf>) -> PathBuf {
    home.filter(|home| home.is_absolute() && home.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// Why the output of a command stopped being followed.
enum Stop {
    ConsumerGone,
    Io(io::Error),
}

/// Sends one output pipe to the consumer until it closes, until the drain
/// limits after `has_ended` turns true, or until the consumer would have to be
/// waited for after `closed` turned true.
async fn pump(
    mut pipe: impl AsyncRead + Unpin,
    chunk: fn(Bytes) -> Chunk,
    out: &mpsc::Sender<Chunk>,
    mut has_ended: watch::Receiver<bool>,
    mut closed: watch::Receiver<bool>,
) -> Result<(), Stop> {
    let mut buffer = vec![0; CHUNK_LEN];
    let mut waited = Duration::ZERO;
    let mut drained: usize = 0;
    loop {
        let ended = *has_ended.borrow();
        let read = if ended {
            let Some(left) = DRAIN_TIMEOUT.checked_sub(waited) else {
                break;
            };
            if drained >= DRAIN_MAX_BYTES {
                break;
            }
            let began = Instant::now();
            let Ok(read) = tokio::time::timeout(left, pipe.read(&mut buffer)).await else {
                break;
            };
            waited = waited.saturating_add(began.elapsed());
            read
        } else {
            tokio::select! {
                read = pipe.read(&mut buffer) => read,
                changed = has_ended.changed() => {
                    changed.map_err(|error| Stop::Io(io::Error::other(error)))?;
                    continue;
                }
            }
        };
        let length = read.map_err(Stop::Io)?;
        let Some(bytes) = buffer.get(..length).filter(|bytes| !bytes.is_empty()) else {
            break;
        };
        if ended {
            drained = drained.saturating_add(length);
        }
        tokio::select! {
            // The send first: what can be taken at once is still delivered.
            biased;
            sent = out.send(chunk(Bytes::copy_from_slice(bytes))) => {
                sent.map_err(|_| Stop::ConsumerGone)?;
            }
            () = async { let _ = closed.wait_for(|&closed| closed).await; } => break,
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
