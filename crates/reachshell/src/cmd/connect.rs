//! `connect`: checks the invite, has a session process started with it and passes
//! on the verification code.

use std::io::{self, Read};
use std::process::ExitCode;

use reach_client::default_label;
use reach_client::ipc::IpcError;
use reach_client::start::{StartError, StartRequest, Withheld, default_name, start_session};
use reach_proto::invite::Invite;
use zeroize::Zeroizing;

use crate::cli::{ConnectArgs, RELAY_TOKEN};
use crate::{output, paths};

/// Most bytes read of an invite, pasted with whatever a chat program added.
pub(crate) const MAX_PASTE: u64 = 16 * 1024;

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
    let name = args
        .name
        .clone()
        .unwrap_or_else(|| default_name(&invite.session_id));
    let label = args.label.clone().unwrap_or_else(default_label);
    let sockets = match paths::sockets() {
        Ok(sockets) => sockets,
        Err(error) => return output::fail(error),
    };
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => return output::fail(format_args!("this program cannot be found: {error}")),
    };
    let request = StartRequest {
        program: &program,
        name: &name,
        label: &label,
        // The invite carries the token; the session process needs no other.
        withheld: Withheld::Name(RELAY_TOKEN),
        directory: None,
        given: &[],
    };
    super::block_on(async {
        let started = match start_session(&request, &invite.encode(), &sockets).await {
            Ok(started) => started,
            Err(error) => return output::fail(why_not(&error)),
        };
        if let Some((path, why)) = started.in_place_of_note {
            output::complain(format_args!(
                "no note can say why this session ends: something else is at {} ({why})",
                path.display()
            ));
        }
        let code = started.code.to_string();
        let (first, second) = code.split_at_checked(3).unwrap_or((&code, ""));
        output::say(format_args!(
            "Session \"{name}\" is waiting for approval. Tell the person at the host this code: \
             {first} {second}"
        ));
        ExitCode::SUCCESS
    })
}

/// What a person is told when there is no session.
fn why_not(error: &StartError) -> String {
    match error {
        StartError::Program(error) => format!("the session process cannot start: {error}"),
        StartError::OtherVersion => "the session process is from another version of reachshell; \
                                     unpack the whole download again. This attempt did not use \
                                     the invite."
            .to_owned(),
        StartError::NameInUse => IpcError::NameInUse.to_string(),
        StartError::Told(why) => why.clone(),
        StartError::Silent => "the session process ended without saying why".to_owned(),
        StartError::Late { ended } => {
            let why = "the session process did not answer in time; try a new invite";
            match ended {
                Ok(()) => why.to_owned(),
                Err(error) => format!("{why} (it could not be ended: {error})"),
            }
        }
    }
}

/// Reads at most [`MAX_PASTE`] bytes.
pub(crate) fn read_invite(input: impl Read) -> io::Result<Zeroizing<String>> {
    let mut text = Zeroizing::new(String::new());
    input.take(MAX_PASTE).read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Most of these no test can bring about with one program alone.
    #[test]
    fn each_reason_has_its_sentence() {
        let error = || io::Error::other("made up");
        for (why, said) in [
            (
                StartError::Program(error()),
                "the session process cannot start: made up",
            ),
            (
                StartError::OtherVersion,
                "the session process is from another version of reachshell; unpack the whole \
                 download again. This attempt did not use the invite.",
            ),
            (
                StartError::NameInUse,
                "a session with this name is already running; disconnect it or choose another name",
            ),
            (StartError::Told("its words".to_owned()), "its words"),
            (
                StartError::Silent,
                "the session process ended without saying why",
            ),
            (
                StartError::Late { ended: Ok(()) },
                "the session process did not answer in time; try a new invite",
            ),
            (
                StartError::Late {
                    ended: Err(error()),
                },
                "the session process did not answer in time; try a new invite (it could not be \
                 ended: made up)",
            ),
        ] {
            assert_eq!(why_not(&why), said);
        }
    }

    /// With what a chat program puts around it, and not without end.
    #[test]
    fn an_invite_is_read_up_to_its_longest_paste() {
        let pasted = vec![b' '; 20 * 1024];
        assert_eq!(read_invite(&pasted[..]).unwrap().len(), 16 * 1024);
        assert_eq!(read_invite(&b"RS1-text"[..]).unwrap().as_str(), "RS1-text");
    }
}
