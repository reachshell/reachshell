use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::task::Poll;

use reach_client::ipc::LocalSockets;
use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close,
    ctrl_logoff, ctrl_shutdown,
};

use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

use super::{command_line, handle_list};

/// From here on a library that is asked for by its bare name comes from the
/// system directory or not at all; without it Windows looks first beside the
/// program. The libraries the program file itself names are covered by its link
/// flag (`build.rs`); one asked for by its path is covered by neither. The app has
/// the same few lines: neither program is a library of the other.
#[allow(unsafe_code)]
pub(crate) fn search_system_libraries_only() {
    // SAFETY: the call takes a number and no pointer, and may be made from any
    // thread at any time.
    let done = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if done == 0 {
        // Windows refuses only a value it does not know, and every version this
        // runs on knows this one: no test can bring this about. It ends the
        // program all the same, for going on would be the open door.
        std::process::exit(2);
    }
}

/// A path without what the system leaves out at its end: every dot and space.
pub(crate) fn without_no_name(path: &[u8]) -> &[u8] {
    let end = path.iter().rposition(|byte| !b". ".contains(byte));
    path.split_at(end.map_or(0, |last| last.saturating_add(1)))
        .0
}

/// The notes of ended sessions go to `sessions`, beside the device key at
/// `key`: named pipes are in no directory. Without that place none is kept.
pub(crate) fn keep_notes(sockets: LocalSockets, key: fn() -> io::Result<PathBuf>) -> LocalSockets {
    match key().ok().as_deref().and_then(Path::parent) {
        Some(directory) => sockets.notes_in(&directory.join("sessions")),
        None => sockets,
    }
}

/// A new file for writing. Fails if anything is at `path`, a link included.
/// Who may open it is what its directory hands down; nothing is set here.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    File::create_new(path)
}

/// A process started by [`spawn_detached`].
pub(crate) struct Detached {
    process: OwnedHandle,
    pub(crate) input: Option<tokio::fs::File>,
    pub(crate) output: Option<tokio::fs::File>,
}

impl Detached {
    pub(crate) fn kill(&mut self) -> io::Result<()> {
        super::handle_list::terminate(&self.process)
    }
}

/// Starts a process that stays when its caller goes: no console, a process
/// group of its own and, where the caller's job permits it, outside that job.
/// Without the last, the end of a login over OpenSSH ends it. It is given a
/// pipe to write to and one to read from, no standard error, and no other
/// handle. `withheld` names a variable of the environment that it does not get.
pub(crate) fn spawn_detached(
    program: &Path,
    arguments: &[OsString],
    withheld: &str,
) -> io::Result<Detached> {
    let wide = |text: &OsStr| text.encode_wide().collect::<Vec<u16>>();
    let mut words = vec![wide(program.as_os_str())];
    words.extend(arguments.iter().map(|argument| wide(argument)));
    let line = command_line::command_line(&words)?;
    let environment = command_line::environment(
        std::env::vars_os().map(|(name, value)| (wide(&name), wide(&value))),
        withheld,
    )?;
    let mut program = wide(program.as_os_str());
    program.push(0);

    let (input_read, input_write) = io::pipe()?;
    let (output_read, output_write) = io::pipe()?;
    let [input_read, output_write] = [OwnedHandle::from(input_read), output_write.into()];
    let nothing = OwnedHandle::from(File::options().write(true).open("NUL")?);
    let standard = [&input_read, &output_write, &nothing];
    let process = super::breakaway::breaking_away(|flags| {
        handle_list::create_process(&program, &line, &environment, standard, flags)
    })?;
    let file = |end: OwnedHandle| tokio::fs::File::from_std(File::from(end));
    Ok(Detached {
        process,
        input: Some(file(input_write.into())),
        output: Some(file(output_read.into())),
    })
}

/// The console events that end a host. A session process has no console and
/// gets none of them.
pub(crate) struct Signals {
    interrupt: CtrlC,
    interrupt_break: CtrlBreak,
    close: CtrlClose,
    logoff: CtrlLogoff,
    shutdown: CtrlShutdown,
}

impl Signals {
    /// For terminal mode: Ctrl-C, Ctrl-Break, closing the console, logging off
    /// and shutting down.
    pub(crate) fn host() -> io::Result<Self> {
        Ok(Self {
            interrupt: ctrl_c()?,
            interrupt_break: ctrl_break()?,
            close: ctrl_close()?,
            logoff: ctrl_logoff()?,
            shutdown: ctrl_shutdown()?,
        })
    }

    /// For a session process.
    pub(crate) fn session_process() -> io::Result<Self> {
        Self::host()
    }

    /// Resolves when one of the events arrives.
    pub(crate) async fn received(&mut self) {
        std::future::poll_fn(|context| {
            if self.interrupt.poll_recv(context).is_ready()
                || self.interrupt_break.poll_recv(context).is_ready()
                || self.close.poll_recv(context).is_ready()
                || self.logoff.poll_recv(context).is_ready()
                || self.shutdown.poll_recv(context).is_ready()
            {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    use super::*;

    /// Set for the program that the test starts, this one once more: whether it
    /// prepares itself as `reachshell` does.
    const GUARDED: &str = "TEST_LOADS_GUARDED";

    #[allow(unsafe_code)]
    fn loads(name: &str) -> bool {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `name` ends with a zero and outlives the call. The library is a
        // copy of one of the system's, whose start-up code asks nothing of us.
        !unsafe { LoadLibraryW(name.as_ptr()) }.is_null()
    }

    /// Threat 29. That `reachshell` makes the call first of all is a test of its
    /// own, in `tests/cli.rs`.
    #[test]
    fn a_library_beside_the_program_is_not_loaded_by_name() {
        if let Some(guarded) = std::env::var_os(GUARDED) {
            if guarded == "yes" {
                search_system_libraries_only();
            }
            std::process::exit(if loads("planted.dll") { 10 } else { 11 });
        }
        let directory = tempfile::tempdir().unwrap();
        let program = directory.path().join("loads_by_name.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        // Any real library will do, under a name that the system does not have.
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        std::fs::copy(
            system.join("System32").join("version.dll"),
            directory.path().join("planted.dll"),
        )
        .unwrap();
        let test = "platform::windows::tests::a_library_beside_the_program_is_not_loaded_by_name";
        let run = |guarded: &str| {
            let ended = Command::new(&program)
                .args(["--exact", test])
                .env(GUARDED, guarded)
                .output()
                .unwrap();
            ended.status.code()
        };
        // Windows does load it, unless told not to: else this would show nothing.
        assert_eq!(run("no"), Some(10));
        assert_eq!(run("yes"), Some(11));
    }
}
