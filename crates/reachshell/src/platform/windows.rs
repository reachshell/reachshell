use std::fs::File;
use std::io;
use std::path::Path;
use std::task::Poll;

use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close,
    ctrl_logoff, ctrl_shutdown,
};

use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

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

/// A new file for writing. Fails if anything is at `path`, a link included.
/// Who may open it is what its directory hands down; nothing is set here.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    File::create_new(path)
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
    use std::path::PathBuf;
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
