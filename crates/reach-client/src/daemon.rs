//! The session process: it connects to the host, holds the session and serves
//! the local socket until the session is over.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use reach_proto::code::VerificationCode;
use reach_proto::invite::Invite;
use reach_proto::limits::EXIT_REACHSHELL_ERROR;
use reach_proto::relay::Role;
use reach_tunnel::TunnelError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, oneshot, watch};

use crate::ipc::server::{self, Shared};
use crate::ipc::{IpcError, LocalSockets, validate_name};
use crate::session::Phase;
use crate::{ConnectError, DeviceKey, open};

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
    sockets.run_daemon(args, invite, key, ready).await
}

impl LocalSockets {
    /// [`run_daemon`] with these sockets instead of the user's usual ones.
    pub async fn run_daemon(
        &self,
        args: DaemonArgs,
        mut invite: Invite,
        key: DeviceKey,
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
        self.serve(args, invite, key, dial, ready).await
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
        let fail = ExitCode::from(EXIT_REACHSHELL_ERROR);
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
        let connected = async {
            let stream = dial.await.map_err(ConnectError::from)?;
            open(stream, &invite, &key, &args.label).await
        };
        let pending = match connected.await {
            Ok(pending) => pending,
            Err(error) => {
                drop(listener);
                ready(Err(error.into()));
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
        let shared = Shared {
            phase: phases,
            code: code.to_string(),
            stop,
            released,
            request_timeout: self.request_timeout,
            stall_limit: self.stall_limit,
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
                    None
                }
                Err(error) => Some(Phase::not_approved(&error)),
            }
        };
        let ended = tokio::select! {
            ended = session => ended,
            // Ends the wait for approval, and with it the connection.
            _ = stopped.recv() => Some(Phase::disconnected()),
        };
        let active = match &*phase.borrow() {
            Phase::Active(active) => Some(active.clone()),
            _ => None,
        };
        if let Some(active) = &active {
            // Also after the host has ended it: this closes the log.
            active.disconnect().await;
        }
        phase.send_replace(ended.unwrap_or_else(Phase::disconnected));
        let _ = shut.send(());
        let _ = server.await;
        ExitCode::SUCCESS
    }
}
