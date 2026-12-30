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

use super::{command_line, handle_list};

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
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

/// Not the roaming profile: a device key identifies one installation.
pub(crate) fn config_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}

pub(crate) fn state_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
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
