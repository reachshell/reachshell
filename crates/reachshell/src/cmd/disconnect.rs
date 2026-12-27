use std::process::ExitCode;

use reach_client::ipc::frame::{Reply, Request};

use crate::cli::SessionArg;
use crate::output;

pub(crate) fn run(session: &SessionArg) -> ExitCode {
    super::block_on(async {
        match super::ask(session.name.as_deref(), Request::Disconnect).await {
            Ok((name, Reply::Done)) => {
                output::say(format_args!("Session \"{name}\" is disconnected."));
                ExitCode::SUCCESS
            }
            Ok(_) => output::fail("the session process gave an unexpected answer"),
            Err(error) => output::fail(error),
        }
    })
}
