//! `connect`: checks the invite, starts the session process, hands it the invite
//! over standard input and passes on the verification code.

use std::io::{self, Read};
use std::process::ExitCode;

use reach_client::default_label;
use reach_client::start::{Withheld, spawn_detached};
use reach_proto::invite::Invite;
use reach_proto::limits::{CONNECT_TIMEOUT, ENDED_NOTE_MAX_AGE};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::cli::{ConnectArgs, RELAY_TOKEN};
use crate::cmd::daemon::{CODE, ERROR};
use crate::{output, paths};

/// Most bytes read of an invite, pasted with whatever a chat program added.
pub(crate) const MAX_PASTE: u64 = 16 * 1024;

/// Longest answer of a session process.
const MAX_ANSWER: u64 = 4096;

pub(crate) fn run(args: &ConnectArgs) -> ExitCode {
    let pasted = match args.invite.expose() {
        "-" => read_invite(io::stdin().lock()),
        argument => Ok(Zeroizing::new(argument.to_owned())),
    };
    let pasted = match pasted {
        Ok(pasted) => pasted,
        Err(error) => return output::fail(format_args!("the invite cannot be read: {error}")),
    };
    let invite = match Invite::decode(&pasted) {
        Ok(invite) => invite,
        Err(error) => return output::fail(error),
    };
    let name = args.name.clone().unwrap_or_else(|| {
        let id = invite.session_id.to_string();
        format!("host-{}", id.chars().take(4).collect::<String>())
    });
    if let Err(error) = reach_client::ipc::validate_name(&name) {
        return output::fail(error);
    }
    // What stops this stops the session process too, which says so.
    if let Ok(sockets) = paths::sockets() {
        sockets.clear_old_notes(ENDED_NOTE_MAX_AGE);
        if let Some((path, why)) = sockets.in_place_of_note(&name) {
            output::complain(format_args!(
                "no note can say why this session ends: something else is at {} ({why})",
                path.display()
            ));
        }
    }
    let label = args.label.clone().unwrap_or_else(default_label);
    super::block_on(async { start(&name, &label, &invite.encode()).await })
}

/// Reads at most [`MAX_PASTE`] bytes.
pub(crate) fn read_invite(input: impl Read) -> io::Result<Zeroizing<String>> {
    let mut text = Zeroizing::new(String::new());
    input.take(MAX_PASTE).read_to_string(&mut text)?;
    Ok(text)
}

/// The verification code in the answer of a session process, in two halves.
fn code_halves(answer: &str) -> Option<(&str, &str)> {
    answer
        .strip_prefix(CODE)
        .filter(|code| code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|code| code.split_at_checked(3))
}

async fn start(name: &str, label: &str, invite: &str) -> ExitCode {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => return output::fail(format_args!("this program cannot be found: {error}")),
    };
    let arguments = [
        "session-daemon".into(),
        format!("--name={name}").into(),
        format!("--label={label}").into(),
    ];
    // The invite carries the token; the session process needs no other.
    let withheld = Withheld::Name(RELAY_TOKEN);
    let mut child = match spawn_detached(&program, &arguments, withheld, None) {
        Ok(child) => child,
        Err(error) => {
            return output::fail(format_args!("the session process cannot start: {error}"));
        }
    };
    if let Some(mut input) = child.input.take() {
        // A child that is already gone says why on its own.
        let _ = input.write_all(invite.as_bytes()).await;
        let _ = input.flush().await;
    }
    let Some(heard) = child.output.take() else {
        return output::fail("the session process cannot be heard");
    };
    let mut answer = String::new();
    let mut reading = BufReader::new(heard.take(MAX_ANSWER));
    // Reaching the relay, pairing and signing in each have their own limit.
    let patience = CONNECT_TIMEOUT * 6;
    let read = timeout(patience, reading.read_line(&mut answer)).await;
    if read.is_err() {
        // No test: a session process bounds each of its steps and answers well
        // within this, so only one that is stuck gets here, after minutes.
        let why = "the session process did not answer in time; try a new invite";
        return match child.kill() {
            Ok(()) => output::fail(why),
            Err(error) => output::fail(format_args!("{why} (it could not be ended: {error})")),
        };
    }
    let answer = answer.trim_end();
    if let Some(error) = answer.strip_prefix(ERROR) {
        return output::fail(error);
    }
    let Some((first, second)) = code_halves(answer) else {
        return output::fail("the session process ended without saying why");
    };
    output::say(format_args!(
        "Session \"{name}\" is waiting for approval. Tell the person at the host this code: \
         {first} {second}"
    ));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_six_digits_and_nothing_else() {
        let halves = |code: &str| code_halves(&format!("{CODE}{code}")).is_some();
        assert_eq!(code_halves(&format!("{CODE}483921")), Some(("483", "921")));
        for none in ["", "48392", "4839211", "48392x", "\u{1b}[2J48"] {
            assert!(!halves(none), "{none:?}");
        }
        assert_eq!(code_halves("483921"), None);
    }

    /// With what a chat program puts around it, and not without end.
    #[test]
    fn an_invite_is_read_up_to_its_longest_paste() {
        let pasted = vec![b' '; 20 * 1024];
        assert_eq!(read_invite(&pasted[..]).unwrap().len(), 16 * 1024);
        assert_eq!(read_invite(&b"RS1-text"[..]).unwrap().as_str(), "RS1-text");
    }
}
