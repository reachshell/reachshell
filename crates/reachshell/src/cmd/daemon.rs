//! `session-daemon`, the session process that [`reach_client::start`] starts. It
//! compares the number of its starter with its own, reads the invite from standard
//! input, writes one line to standard output (the verification code, or why there is
//! none) and then serves the local socket until the session is over, `disconnect`, a
//! request to terminate or the loss of its socket.

use std::io;
use std::process::ExitCode;

use reach_client::ipc::{IpcError, LocalSockets};
use reach_client::start::{CODE, ERROR, NAME_IN_USE, OTHER_VERSION, SESSION_START_VERSION};
use reach_client::{DaemonArgs, DaemonError, DeviceKey};
use reach_proto::invite::Invite;
use reach_proto::limits::EXIT_REACHSHELL_ERROR;
use tokio::sync::oneshot;

use crate::cli;
use crate::cmd::connect::read_invite;
use crate::platform::Signals;
use crate::{output, paths};

pub(crate) fn run(args: cli::DaemonArgs) -> ExitCode {
    // Before the invite is read, so that the starter can say that it was not used.
    if args.start_version != Some(SESSION_START_VERSION) {
        output::say(OTHER_VERSION);
        return ExitCode::from(EXIT_REACHSHELL_ERROR);
    }
    let prepared = prepare(args);
    let (args, invite, key, sockets) = match prepared {
        Ok(prepared) => prepared,
        Err(why) => return give_up(&why),
    };
    super::block_on(async {
        let mut signals = match Signals::session_process() {
            Ok(signals) => signals,
            Err(error) => return give_up(&format!("signals cannot be handled: {error}")),
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let shutdown = async {
            let _ = stopped.await;
        };
        let session = sockets.run_daemon(args, invite, key, shutdown, |ready| match ready {
            Ok(code) => output::say(format_args!("{CODE}{code}")),
            Err(DaemonError::Ipc(IpcError::NameInUse)) => output::say(NAME_IN_USE),
            Err(error) => {
                let _ = give_up(&error.to_string());
            }
        });
        // The first signal ends the session in order; one that follows does not
        // wait for that.
        let signalled = async {
            signals.received().await;
            let _ = stop.send(());
            signals.received().await;
        };
        tokio::select! {
            biased;
            ended = session => ended,
            () = signalled => ExitCode::from(EXIT_REACHSHELL_ERROR),
        }
    })
}

type Prepared = (DaemonArgs, Invite, DeviceKey, LocalSockets);

fn prepare(args: cli::DaemonArgs) -> Result<Prepared, String> {
    let text = read_invite(io::stdin().lock()).map_err(|error| error.to_string())?;
    let invite = Invite::decode(&text).map_err(|error| error.to_string())?;
    let sockets = paths::sockets().map_err(|error| error.to_string())?;
    let key_path = paths::device_key().map_err(|error| error.to_string())?;
    let key = DeviceKey::load_or_create(&key_path)
        .map_err(|error| format!("{error} ({})", key_path.display()))?;
    let args = DaemonArgs {
        name: args.name,
        label: args.label,
        // As root the directory is checked here already.
        audit_dir: paths::audit_dir()
            .map_err(|error| format!("the folder for the audit log cannot be used: {error}"))?,
    };
    Ok((args, invite, key, sockets))
}

/// Tells the starter why there is no session.
fn give_up(why: &str) -> ExitCode {
    output::say(format_args!("{ERROR}{}", why.replace(['\r', '\n'], " ")));
    ExitCode::from(EXIT_REACHSHELL_ERROR)
}
