//! `push` and `pull`: the session process does the work, the command names the
//! two paths and says in one line how it ended.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use reach_client::ipc::frame::{ErrorKind, Reply, Request};
use reach_proto::limits::{EXIT_TRANSFER_FAILED, MAX_TRANSFER_PATH_LEN};
use reach_term::{name_in_line, readable_size};

use crate::cli::{PullArgs, PushArgs};
use crate::output;
use crate::platform::without_no_name;

pub(crate) fn push(args: PushArgs) -> ExitCode {
    let local = match prepare(&args.local, &args.remote) {
        Ok(local) => local,
        Err(why) => return output::fail(why),
    };
    let done = format!(
        "sent {} to {}",
        shown(&args.local),
        name_in_line(&args.remote)
    );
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
        name_in_line(&args.remote),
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
/// terminal or hides what is there.
fn shown(path: &Path) -> String {
    name_in_line(&path.to_string_lossy())
}

/// The local path as the session process takes it, which has a directory of its
/// own: absolute, and no link resolved. Or why the two paths cannot be named.
fn prepare(given: &Path, remote: &str) -> Result<PathBuf, String> {
    if remote.is_empty() || remote.len() > MAX_TRANSFER_PATH_LEN {
        return Err(format!(
            "the path on the host has to be 1 to {MAX_TRANSFER_PATH_LEN} bytes long"
        ));
    }
    // Before it is made absolute, which drops a `.` at the end and with it the
    // word that this is no file.
    if can_only_be_a_directory(given) {
        return Err(
            "the path on this computer can only name a directory: it ends in a separator or in \
             a separator and a dot; name the file"
                .to_owned(),
        );
    }
    let local = std::path::absolute(given)
        .map_err(|error| format!("the path on this computer cannot be used: {error}"))?;
    // The frames of the local socket carry text.
    if local.to_str().is_none() {
        return Err(not_utf8(given));
    }
    Ok(local)
}

/// Whether a path ends in a separator, or in a separator and `.`: then it names
/// a directory or nothing, never a file. On Windows also with more dots and
/// spaces behind the separator, all of which the system leaves out.
fn can_only_be_a_directory(path: &Path) -> bool {
    without_no_name(path.as_os_str().as_encoded_bytes())
        .last()
        .is_some_and(|last| std::path::is_separator(char::from(*last)))
}

/// Why the absolute form of `given` is no text: the path itself, or what the
/// current directory added to it.
fn not_utf8(given: &Path) -> String {
    let why = if given.to_str().is_some() {
        "the path on this computer, taken from the current directory, is not UTF-8: the name of \
         that directory is not"
    } else {
        "the path on this computer is not UTF-8"
    };
    format!("{why}; nothing was sent")
}

fn run(name: Option<&str>, request: Request, done: &str) -> ExitCode {
    super::block_on(async {
        match super::ask(name, request).await {
            Ok((name, reply)) => outcome(&name, reply, done).await,
            Err(code) => code,
        }
    })
}

/// Exit 0 for a file that arrived, 1 for one that did not for a stated reason,
/// 125 for everything else.
async fn outcome(name: &str, reply: Reply, done: &str) -> ExitCode {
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
        Reply::Error { kind, message } => output::fail(explain(name, kind, &message).await),
        _ => output::fail("the session process gave an unexpected answer"),
    }
}

async fn explain(name: &str, kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::NotActive => super::not_active(name, message).await,
        ErrorKind::Refused => format!("the file was not transferred: {message}"),
        ErrorKind::Busy => format!("the transfer was not started: {message}"),
        ErrorKind::Lost => format!("{message}; check the target before trying again"),
        ErrorKind::BadRequest => format!("the session process refused the request: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_or_a_separator_at_the_end_is_no_file() {
        for path in ["a/", "a/.", "/", "./", "a/b/.", "//"] {
            assert!(can_only_be_a_directory(Path::new(path)), "{path}");
        }
        for path in [
            "a", "a.", "a/b", "a/.b", "a/..b", ".", "a/b.", ".hidden", "",
        ] {
            assert!(!can_only_be_a_directory(Path::new(path)), "{path}");
        }
        assert_eq!(can_only_be_a_directory(Path::new("a\\")), cfg!(windows));
        assert_eq!(can_only_be_a_directory(Path::new("a\\.")), cfg!(windows));
        // Elsewhere these are names.
        for path in ["a/. ", "a/ ", "a/...", "a/. .", "a\\. ", "a\\ "] {
            assert_eq!(
                can_only_be_a_directory(Path::new(path)),
                cfg!(windows),
                "{path:?}"
            );
        }
        for path in ["a. ", "a ", "a/b. ", "a/b ..", " a"] {
            assert!(!can_only_be_a_directory(Path::new(path)), "{path:?}");
        }
    }

    /// Only Linux lets a test make such a current directory.
    #[test]
    fn a_path_that_is_text_blames_the_current_directory() {
        assert_eq!(
            not_utf8(Path::new("plain")),
            "the path on this computer, taken from the current directory, is not UTF-8: the name \
             of that directory is not; nothing was sent"
        );
    }
}
