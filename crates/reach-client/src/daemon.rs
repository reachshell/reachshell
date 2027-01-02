//! The session process: it connects to the host, holds the session and serves
//! the local socket until the session is over.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use reach_proto::code::VerificationCode;
use reach_proto::invite::Invite;
use reach_proto::limits::{EXIT_REACHSHELL_ERROR, SESSION_STOP_LIMIT};
use reach_proto::relay::Role;
use reach_transfer::blocking;
use reach_tunnel::TunnelError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::ipc::server::{self, LastLog, Shared};
use crate::ipc::{IpcError, LocalSockets, validate_name};
use crate::session::Phase;
use crate::{ConnectError, DeviceKey, ended, open};

/// What a session process is started with.
#[derive(Clone, Debug)]
pub struct DaemonArgs {
    /// The helper's local name for the session.
    pub name: String,
    /// The label the host person is shown.
    pub label: String,
    /// Where the helper's audit log goes.
    pub audit_dir: PathBuf,
}

/// Why a session process has no session.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// The local socket cannot be served.
    #[error(transparent)]
    Ipc(#[from] IpcError),
    /// The host cannot be reached.
    #[error(transparent)]
    Connect(#[from] ConnectError),
    /// The session could not be recorded. The text names the directory.
    #[error("the folder for the audit log cannot be used: {0}")]
    AuditDir(String),
    /// It was told to stop, or its socket was lost, before it had a session.
    #[error("{}", ended::PROCESS_STOPPED)]
    Stopped,
}

/// Connects to the host of `invite` and holds the session until it ends or a
/// local client disconnects it.
///
/// `ready` is called once, with the verification code as soon as there is one,
/// or with the reason why there will be no session. The name is claimed before
/// the host is dialled, so that a name in use costs no invite.
pub async fn run_daemon(
    args: DaemonArgs,
    invite: Invite,
    key: DeviceKey,
    ready: impl FnOnce(Result<VerificationCode, DaemonError>),
) -> ExitCode {
    let sockets = match LocalSockets::user() {
        Ok(sockets) => sockets,
        Err(error) => {
            ready(Err(error.into()));
            return ExitCode::from(EXIT_REACHSHELL_ERROR);
        }
    };
    sockets
        .run_daemon(args, invite, key, std::future::pending(), ready)
        .await
}

impl LocalSockets {
    /// [`run_daemon`] with these sockets instead of the user's usual ones,
    /// ending also when `shutdown` resolves.
    ///
    /// It also ends once its local socket is gone or is no longer the one it
    /// made, looked at every
    /// [`SESSION_SOCKET_CHECK_INTERVAL`](reach_proto::limits::SESSION_SOCKET_CHECK_INTERVAL):
    /// a session nobody can end locally does not stay up. Either way the host
    /// is told and the log closed, within [`SESSION_STOP_LIMIT`].
    pub async fn run_daemon(
        &self,
        args: DaemonArgs,
        mut invite: Invite,
        key: DeviceKey,
        shutdown: impl Future<Output = ()>,
        ready: impl FnOnce(Result<VerificationCode, DaemonError>),
    ) -> ExitCode {
        let (relay, token, session_id) = (
            invite.relay.clone(),
            // Only the way to the relay needs it.
            invite.access_token.take(),
            invite.session_id,
        );
        let dial = async move {
            reach_tunnel::connect(&relay, token.as_ref(), &session_id, Role::Helper).await
        };
        self.serve_until(args, invite, key, dial, shutdown, ready)
            .await
    }

    /// [`run_daemon`] with these sockets and another way to reach the host.
    /// `dial` is not polled before the name is claimed.
    #[doc(hidden)]
    pub async fn serve<S>(
        &self,
        args: DaemonArgs,
        invite: Invite,
        key: DeviceKey,
        dial: impl Future<Output = Result<S, TunnelError>>,
        ready: impl FnOnce(Result<VerificationCode, DaemonError>),
    ) -> ExitCode
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let never = std::future::pending();
        self.serve_until(args, invite, key, dial, never, ready)
            .await
    }

    /// [`LocalSockets::serve`] that ends also when `shutdown` resolves.
    #[doc(hidden)]
    pub async fn serve_until<S>(
        &self,
        args: DaemonArgs,
        invite: Invite,
        key: DeviceKey,
        dial: impl Future<Output = Result<S, TunnelError>>,
        shutdown: impl Future<Output = ()>,
        ready: impl FnOnce(Result<VerificationCode, DaemonError>),
    ) -> ExitCode
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let fail = ExitCode::from(EXIT_REACHSHELL_ERROR);
        // Found out before anything is claimed or an invite used: a session
        // whose log cannot be written would end at its approval, unseen.
        if let Err(why) = usable_audit_dir(&args.audit_dir).await {
            ready(Err(DaemonError::AuditDir(why)));
            return fail;
        }
        let claimed = match validate_name(&args.name) {
            Ok(()) => self.place.bind(&args.name).await,
            Err(error) => Err(error),
        };
        let listener = match claimed {
            Ok(listener) => listener,
            Err(error) => {
                ready(Err(error.into()));
                return fail;
            }
        };
        let bound = listener.bound();
        let mut told_to_stop = std::pin::pin!(async {
            tokio::select! {
                () = shutdown => {}
                () = bound.lost() => {}
            }
        });
        // What the last session of this name left says nothing of this one. On a
        // thread of its own: this one is the only one that looks whether it is
        // told to stop, and the disk may stand still.
        let (sockets, name) = (self.clone(), args.name.clone());
        let cleared = blocking(move || drop(sockets.take_note(&name)));
        let stopped = tokio::select! {
            biased;
            () = &mut told_to_stop => true,
            _ = cleared => false,
        };
        if stopped {
            drop(listener);
            ready(Err(DaemonError::Stopped));
            return fail;
        }
        let connected = async {
            let stream = dial.await.map_err(ConnectError::from)?;
            open(stream, &invite, &key, &args.label).await
        };
        let connected = tokio::select! {
            biased;
            () = &mut told_to_stop => Err(DaemonError::Stopped),
            connected = connected => connected.map_err(DaemonError::from),
        };
        let pending = match connected {
            Ok(pending) => pending,
            Err(error) => {
                drop(listener);
                ready(Err(error));
                return fail;
            }
        };
        // The one-time secret and the private key have done their work and are
        // not kept for the life of the session.
        drop(invite);
        drop(key);

        let code = pending.code();
        let (phase, phases) = watch::channel(Phase::Pending);
        let (stop, mut stopped) = mpsc::channel(1);
        let (release, released) = watch::channel(false);
        let (shut, shutdown) = oneshot::channel::<()>();
        let last_log = Arc::new(LastLog::default());
        let shared = Shared {
            phase: phases,
            code: code.to_string(),
            stop,
            released,
            request_timeout: self.request_timeout,
            stall_limit: self.stall_limit,
            others: server::others(),
            turned_away: server::turned_away(),
            last_log: last_log.clone(),
        };
        let server = tokio::spawn(server::serve(listener, shared, release, async {
            let _ = shutdown.await;
        }));
        ready(Ok(code));

        let session = async {
            match pending.approved(&args.audit_dir).await {
                Ok(active) => {
                    let active = Arc::new(active);
                    phase.send_replace(Phase::Active(active.clone()));
                    active.closed().await;
                    if active.log_failed() {
                        Phase::not_recorded()
                    } else if active.host_ended() {
                        Phase::host_ended()
                    } else {
                        Phase::lost()
                    }
                }
                Err(error) => Phase::not_approved(&error),
            }
        };
        // Why it is over, and whether the helper has yet to hear of it.
        let (ended, unasked) = tokio::select! {
            ended = session => (ended, true),
            // Ends the wait for approval, and with it the connection.
            _ = stopped.recv() => (Phase::disconnected(), false),
            () = &mut told_to_stop => (Phase::stopped(), true),
        };
        let closing = async {
            let active = match &*phase.borrow() {
                Phase::Active(active) => Some(active.clone()),
                _ => None,
            };
            // Before the goodbye, so that whoever asks meanwhile is told why.
            phase.send_replace(ended.clone());
            last_log.has_ended();
            // Begun before the goodbye, which may take long, and done before the
            // name is given up, so that whoever finds no session finds the note.
            // No test sees the order: the moment between the two is too short.
            // On a thread of its own: on this one, the only one, a disk that
            // stands still would stop the goodbye and the limit of all this.
            let note = async {
                if unasked && let Phase::Ended(kind, why) = &ended {
                    let (sockets, name) = (self.clone(), args.name.clone());
                    let (kind, why) = (*kind, why.clone());
                    // Nobody is left to tell if it cannot be written.
                    let written = move || drop(sockets.leave_note(&name, kind, &why));
                    let _ = blocking(written).await;
                }
            };
            let goodbye = async {
                if let Some(active) = &active {
                    // Also after the host has ended it: this closes the log.
                    active.disconnect().await;
                    last_log.is_closed(active.own_log());
                }
            };
            tokio::join!(note, goodbye);
            // Whoever watched the log is not left without its last records.
            last_log.is_told().await;
            let _ = shut.send(());
            let _ = server.await;
        };
        // Whatever hangs, the process goes, and the connection with it.
        let _ = timeout(SESSION_STOP_LIMIT, closing).await;
        ExitCode::SUCCESS
    }
}

/// Creates the directory of the audit logs if need be, checks that it is one
/// for them (Unix: that only this user can write in it) and shows that a file
/// there takes bytes: an empty one can be made where the disk is full or a quota
/// used up. The error names the directory and the reason.
async fn usable_audit_dir(directory: &Path) -> Result<(), String> {
    use std::io::Write as _;

    let at = directory.to_owned();
    blocking(move || {
        reach_audit::prepare_directory(&at)?;
        // A new file under a random name, removed again: no log is touched. It is
        // made by path, so not surely in the directory that was looked at. Whoever
        // could swap that in between gains a file of zeros, closed to others, in
        // another of this user's directories for a moment. The log itself is made
        // inside a directory that is held open and looked at then
        // (`reach_audit::AuditWriter`).
        let mut probe = tempfile::Builder::new()
            .prefix(".probe-")
            .tempfile_in(&at)?;
        probe.write_all(&[0; 512])?;
        // Some file systems say only now that there is no room. No test shows it: it
        // takes such a file system, with its quota used up.
        probe.as_file().sync_all()?;
        probe.close()
    })
    .await
    .and_then(|made| made)
    .map_err(|error| format!("{}: {error}", directory.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who started it and who waited for its session are told the same.
    #[test]
    fn the_daemons_line_for_a_stop_is_the_constant() {
        let said = DaemonError::Stopped.to_string();
        assert_eq!(said, ended::PROCESS_STOPPED);
        assert_eq!(ended::ended_of(&said), ended::Ended::Here);
    }

    /// Found before the host person is asked, or the approval would be for
    /// nothing.
    #[tokio::test]
    async fn a_folder_that_takes_no_log_is_named_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        usable_audit_dir(&logs).await.unwrap();
        assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 0, "left behind");
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let said = usable_audit_dir(&file).await.unwrap_err();
        let named = format!("{}: ", file.display());
        assert!(
            said.starts_with(&named) && said.len() > named.len(),
            "{said}"
        );
    }
}
