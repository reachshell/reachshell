//! One file per subcommand.

mod audit;
mod connect;
mod daemon;
mod disconnect;
mod exec;
mod host;
mod info;
mod relay;
mod transfer;
mod wait;

use std::future::Future;
use std::process::ExitCode;

use futures_util::StreamExt;
use reach_client::ipc::IpcError;
use reach_client::ipc::frame::{Reply, Request};

use crate::cli::{AuditCommand, Command};
use crate::{output, paths};

pub(crate) fn run(command: Command) -> ExitCode {
    // Said by the commands a person or an agent runs, which have places.
    let has_places = !matches!(
        command,
        Command::Relay(_) | Command::Audit(_) | Command::SessionDaemon(_)
    );
    if has_places && let Some(note) = paths::not_read() {
        output::complain(note);
    }
    match command {
        Command::Host(args) => host::run(args),
        Command::Relay(args) => relay::run(args),
        Command::Connect(args) => connect::run(&args),
        Command::Wait(session) => wait::run(&session),
        Command::Exec(args) => exec::run(args),
        Command::Push(args) => transfer::push(args),
        Command::Pull(args) => transfer::pull(args),
        Command::Info(args) => info::run(&args),
        Command::Disconnect(session) => disconnect::run(&session),
        Command::Audit(AuditCommand::Verify { file }) => audit::verify(&file),
        Command::SessionDaemon(args) => daemon::run(args),
    }
}

/// Runs a helper command. What is still blocked when it is done, such as a read
/// of standard input, is left behind.
fn block_on(work: impl Future<Output = ExitCode>) -> ExitCode {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => {
            let code = runtime.block_on(work);
            runtime.shutdown_background();
            code
        }
        Err(error) => output::fail(format_args!("the program cannot start: {error}")),
    }
}

/// What to say when there is no active session to ask.
fn not_active(name: &str, message: &str) -> String {
    format!(
        "session \"{name}\" is not active: {message}; wait for approval with `reachshell wait -s \
         {name}`, or connect with a new invite"
    )
}

/// The session a command is for, and the one reply to a request of it.
async fn ask(name: Option<&str>, request: Request) -> Result<(String, Reply), IpcError> {
    let sockets = paths::sockets()?;
    let name = sockets.resolve(name)?;
    let mut replies = sockets.request(&name, request).await?;
    let reply = replies.next().await.ok_or(IpcError::Lost)??;
    Ok((name, reply))
}
