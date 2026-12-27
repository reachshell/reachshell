use std::io;
use std::path::PathBuf;
use std::task::Poll;

use tokio::process::{Child, Command};
use tokio::signal::windows::{
    CtrlBreak, CtrlC, CtrlClose, CtrlLogoff, CtrlShutdown, ctrl_break, ctrl_c, ctrl_close,
    ctrl_logoff, ctrl_shutdown,
};

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

/// Not the roaming profile: a device key identifies one installation.
pub(crate) fn config_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}

pub(crate) fn state_dir() -> Option<PathBuf> {
    absolute("LOCALAPPDATA")
}

/// Starts a process that stays when its caller goes: no console, a process
/// group of its own and, where the caller's job permits it, outside that job.
/// Without the last, the end of a login over OpenSSH ends it.
pub(crate) fn spawn_detached(command: &mut Command) -> io::Result<Child> {
    super::breakaway::breaking_away(|flags| command.creation_flags(flags).spawn())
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
