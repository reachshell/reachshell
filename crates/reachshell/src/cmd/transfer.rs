//! `push` and `pull`: the session process does the work, the command names the
//! two paths and says in one line how it ended.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use reach_client::ipc::frame::{ErrorKind, Reply, Request};
use reach_proto::limits::{EXIT_TRANSFER_FAILED, MAX_TRANSFER_PATH_LEN};
use reach_term::{in_line, readable_size};

use crate::cli::{PullArgs, PushArgs};
use crate::output;

pub(crate) fn push(args: PushArgs) -> ExitCode {
    let local = match prepare(&args.local, &args.remote) {
        Ok(local) => local,
        Err(why) => return output::fail(why),
    };
    let done = format!("sent {} to {}", shown(&args.local), in_line(&args.remote));
    let request = Request::Push {
        local,
        remote: args.remote,
        force: args.force,
    };
    run(args.session.name.as_deref(), request, &done)
}

pub(crate) fn pull(args: PullArgs) -> ExitCode {
    let local = match prepare(&args.local, &args.remote) {
        Ok(local) => local,
        Err(why) => return output::fail(why),
    };
    let done = format!(
        "received {} as {}",
        in_line(&args.remote),
        shown(&args.local)
    );
    let request = Request::Pull {
        remote: args.remote,
        local,
        force: args.force,
    };
    run(args.session.name.as_deref(), request, &done)
}

/// A path of this computer as it was given, with nothing in it that steers a
/// terminal.
fn shown(path: &Path) -> String {
    in_line(&path.to_string_lossy())
}

/// The local path as the session process takes it, which has a directory of its
/// own: absolute, and no link resolved. Or why the two paths cannot be named.
fn prepare(local: &Path, remote: &str) -> Result<PathBuf, String> {
    if remote.is_empty() || remote.len() > MAX_TRANSFER_PATH_LEN {
        return Err(format!(
            "the path on the host has to be 1 to {MAX_TRANSFER_PATH_LEN} bytes long"
        ));
    }
    let local = std::path::absolute(local)
        .map_err(|error| format!("the path on this computer cannot be used: {error}"))?;
    // The frames of the local socket carry text.
    if local.to_str().is_none() {
        return Err("the path on this computer is not UTF-8; nothing was sent".to_owned());
    }
    Ok(local)
}

fn run(name: Option<&str>, request: Request, done: &str) -> ExitCode {
    super::block_on(async {
        match super::ask(name, request).await {
            Ok((name, reply)) => outcome(&name, reply, done),
            Err(error) => output::fail(error),
        }
    })
}

/// Exit 0 for a file that arrived, 1 for one that did not for a stated reason,
/// 125 for everything else.
fn outcome(name: &str, reply: Reply, done: &str) -> ExitCode {
    match reply {
        Reply::Transferred {
            size,
            sha256,
            replaced,
        } => {
            let replaced = if replaced {
                ", replacing the file that was there"
            } else {
                ""
            };
            output::say(format_args!(
                "{done} ({}, SHA-256 {sha256}){replaced}",
                readable_size(size)
            ));
            ExitCode::SUCCESS
        }
        Reply::Failed { local, reason } => {
            let side = if local {
                "on this computer"
            } else {
                "on the host"
            };
            output::complain(format_args!("{} ({side})", reason.line()));
            ExitCode::from(EXIT_TRANSFER_FAILED)
        }
        Reply::Error { kind, message } => output::fail(explain(name, kind, &message)),
        _ => output::fail("the session process gave an unexpected answer"),
    }
}

fn explain(name: &str, kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::NotActive => super::not_active(name, message),
        ErrorKind::Refused => format!("the file was not transferred: {message}"),
        ErrorKind::Busy => format!("the transfer was not started: {message}"),
        ErrorKind::Lost => format!("{message}; check the target before trying again"),
        ErrorKind::BadRequest => format!("the session process refused the request: {message}"),
    }
}
