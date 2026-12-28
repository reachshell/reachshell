use std::process::ExitCode;

use reach_client::ipc::frame::{ErrorKind, Reply, Request};

use crate::cli::SessionArg;
use crate::output;

pub(crate) fn run(session: &SessionArg) -> ExitCode {
    super::block_on(async {
        match super::ask(session.name.as_deref(), Request::Wait).await {
            Ok((name, reply)) => outcome(&name, reply),
            Err(error) => output::fail(error),
        }
    })
}

/// Exit 0 for approval, 1 for refusal, 125 for everything else.
fn outcome(name: &str, reply: Reply) -> ExitCode {
    match reply {
        Reply::Approved => {
            output::say(format_args!(
                "Session \"{name}\" is approved; commands can run now."
            ));
            ExitCode::SUCCESS
        }
        Reply::Error {
            kind: ErrorKind::Refused,
            message,
        } => {
            output::complain(format_args!(
                "the host did not approve \"{name}\": {message}"
            ));
            ExitCode::from(1)
        }
        // Says nothing about the host person, who may still approve.
        Reply::Error {
            kind: ErrorKind::Busy,
            message,
        } => output::fail(message),
        Reply::Error { message, .. } => output::fail(format_args!(
            "session \"{name}\" will not be approved: {message}"
        )),
        _ => output::fail("the session process gave an unexpected answer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_approval_is_0_and_only_a_refusal_is_1() {
        let error = |kind| Reply::Error {
            kind,
            message: "why".to_owned(),
        };
        assert_eq!(outcome("a", Reply::Approved), ExitCode::SUCCESS);
        assert_eq!(outcome("a", error(ErrorKind::Refused)), ExitCode::from(1));
        for reply in [
            error(ErrorKind::Busy),
            error(ErrorKind::Lost),
            error(ErrorKind::NotActive),
            error(ErrorKind::BadRequest),
            Reply::Done,
        ] {
            assert_eq!(outcome("a", reply), ExitCode::from(125));
        }
    }
}
