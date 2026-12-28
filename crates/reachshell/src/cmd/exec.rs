//! `exec`: the command text goes out as it is, the output comes back as it is,
//! and the exit status is the command's or says that there is none.

use std::io::{self, Read, Write};
use std::process::ExitCode;

use data_encoding::BASE64;
use futures_util::StreamExt;
use reach_client::Exit;
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{ErrorKind, Reply, Request};
use reach_proto::limits::{EXIT_REACHSHELL_ERROR, EXIT_TIMED_OUT, MAX_COMMAND_LEN};

use crate::cli::ExecArgs;
use crate::{output, paths};

/// Passed on for a status that is not 0 to 255.
const OUT_OF_RANGE: u8 = 255;

pub(crate) fn run(args: ExecArgs) -> ExitCode {
    let text = if args.stdin {
        match read_command(io::stdin().lock()) {
            Ok(text) => text,
            Err(why) => return output::fail(why),
        }
    } else {
        args.command.join(" ")
    };
    if text.is_empty() {
        return output::fail("the command is empty; nothing was sent");
    }
    let request = Request::Exec {
        shell: args.shell,
        text,
        timeout_secs: args.timeout,
    };
    super::block_on(async { execute(args.session.name.as_deref(), request).await })
}

/// All of `input`, unchanged, if it can be sent as a command text.
fn read_command(input: impl Read) -> Result<String, String> {
    let mut text = Vec::new();
    // One byte more than fits, to see that there is more.
    let most = (MAX_COMMAND_LEN as u64).saturating_add(1);
    input
        .take(most)
        .read_to_end(&mut text)
        .map_err(|error| format!("the command cannot be read from standard input: {error}"))?;
    if text.len() > MAX_COMMAND_LEN {
        return Err(IpcError::CommandTooLong.to_string());
    }
    String::from_utf8(text).map_err(|_| "a command must be UTF-8 text; nothing was sent".to_owned())
}

async fn execute(name: Option<&str>, request: Request) -> ExitCode {
    let started = async {
        let sockets = paths::sockets()?;
        let name = sockets.resolve(name)?;
        let replies = sockets.request(&name, request).await?;
        Ok::<_, IpcError>((name, replies))
    };
    let (name, mut replies) = match started.await {
        Ok(started) => started,
        Err(error) => return output::fail(error),
    };
    let (mut stdout, mut stderr) = (io::stdout().lock(), io::stderr().lock());
    while let Some(reply) = replies.next().await {
        match reply {
            Ok(Reply::Out { stderr: true, data }) => {
                if let Err(code) = pass_on(&mut stderr, &data) {
                    return code;
                }
            }
            Ok(Reply::Out { data, .. }) => {
                if let Err(code) = pass_on(&mut stdout, &data) {
                    return code;
                }
            }
            Ok(Reply::Exit { exit }) => return status(exit),
            Ok(Reply::Error { kind, message }) => {
                return output::fail(explain(&name, kind, &message));
            }
            Ok(_) => return output::fail("the session process gave an unexpected answer"),
            Err(error) => return output::fail(error),
        }
    }
    output::fail(IpcError::Lost)
}

/// Writes one piece of output, at once. A reader that has closed its end, as
/// `head` does, is left in silence.
fn pass_on(to: &mut impl Write, data: &str) -> Result<(), ExitCode> {
    let Ok(bytes) = BASE64.decode(data.as_bytes()) else {
        return Err(output::fail("the session process sent a malformed message"));
    };
    to.write_all(&bytes)
        .and_then(|()| to.flush())
        .map_err(|error| {
            if error.kind() == io::ErrorKind::BrokenPipe {
                ExitCode::from(EXIT_REACHSHELL_ERROR)
            } else {
                output::fail(format_args!("the output cannot be written: {error}"))
            }
        })
}

/// The exit status for how a command ended, and what else there is to say.
fn status(exit: Exit) -> ExitCode {
    let (code, note) = judge(exit);
    if let Some(note) = note {
        output::complain(note);
    }
    ExitCode::from(code)
}

fn judge(exit: Exit) -> (u8, Option<String>) {
    match exit {
        Exit::Code(code) => match u8::try_from(code) {
            Ok(code) => (code, None),
            Err(_) => (
                OUT_OF_RANGE,
                Some(format!(
                    "the command ended with status {code}, passed on as {OUT_OF_RANGE}"
                )),
            ),
        },
        Exit::TimedOut => (
            EXIT_TIMED_OUT,
            Some("the command ran longer than its timeout (or exited with 124 itself)".to_owned()),
        ),
        Exit::Killed => (
            EXIT_REACHSHELL_ERROR,
            Some("the host stopped or did not run the command (or it exited with 125)".to_owned()),
        ),
    }
}

fn explain(name: &str, kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::NotActive => format!(
            "session \"{name}\" is not active: {message}; wait for approval with `reachshell wait \
             -s {name}`, or connect with a new invite"
        ),
        ErrorKind::Refused => format!("the command did not run: {message}"),
        ErrorKind::Busy => format!("the command was not sent: {message}"),
        ErrorKind::Lost => format!("{message}; check on the host before running it again"),
        ErrorKind::BadRequest => format!("the session process refused the request: {message}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_status_0_of_the_host_is_0() {
        assert_eq!(judge(Exit::Code(0)), (0, None));
        assert_eq!(judge(Exit::Code(7)), (7, None));
        assert_eq!(judge(Exit::Code(255)), (255, None));
        assert_eq!(judge(Exit::TimedOut).0, 124);
        assert_eq!(judge(Exit::Killed).0, 125);
        // Cut to their low byte, 256 and -256 would read as success.
        for code in [256, -256, -1, i32::MIN, i32::MAX] {
            let (passed, note) = judge(Exit::Code(code));
            assert_eq!(passed, 255, "{code}");
            assert!(note.is_some_and(|note| note.contains(&code.to_string())));
        }
    }

    #[test]
    fn a_command_is_read_as_it_is() {
        let text = " a\r\n\tb \n\n";
        assert_eq!(read_command(text.as_bytes()).as_deref(), Ok(text));
        assert_eq!(read_command(&b""[..]).as_deref(), Ok(""));
        let longest = vec![b'a'; MAX_COMMAND_LEN];
        assert!(read_command(longest.as_slice()).is_ok());
        assert!(read_command(io::repeat(b'a')).is_err());
        assert!(read_command(&b"\xff"[..]).is_err());
    }
}
