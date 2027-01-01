//! One file per subcommand.

mod audit;
mod connect;
mod daemon;
mod disconnect;
mod exec;
mod host;
mod info;
mod relay;
mod sessions;
mod setup_text;
mod transfer;
mod wait;

use std::future::Future;
use std::process::ExitCode;

use futures_util::StreamExt;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State};
use reach_client::ipc::{IpcError, LocalSockets, Replies};
use reach_proto::limits::EXIT_REACHSHELL_ERROR;
use reach_term::in_line;

use crate::cli::{AuditCommand, Command};
use crate::{output, paths};

pub(crate) fn run(command: Command) -> ExitCode {
    // Said by the commands a person or an agent runs, which have places.
    let has_places = !matches!(
        command,
        Command::Relay(_) | Command::SetupText(_) | Command::Audit(_) | Command::SessionDaemon(_)
    );
    if has_places && let Some(note) = paths::not_read() {
        output::complain(note);
    }
    match command {
        Command::Host(args) => host::run(args),
        Command::Relay(args) => relay::run(args),
        Command::SetupText(args) => setup_text::run(args),
        Command::Connect(args) => connect::run(&args),
        Command::Wait(session) => wait::run(&session),
        Command::Exec(args) => exec::run(args),
        Command::Push(args) => transfer::push(args),
        Command::Pull(args) => transfer::pull(args),
        Command::Info(args) => info::run(&args),
        Command::Sessions(args) => sessions::run(&args),
        Command::Disconnect(session) => disconnect::run(&session),
        Command::Audit(AuditCommand::Verify { file }) => audit::verify(&file),
        Command::Audit(AuditCommand::Compare { mine, theirs }) => audit::compare(&mine, &theirs),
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

/// What to say when the session process has no active session to ask, for the
/// reason `message`. It gives that answer before the approval and after the end,
/// and only before the end is there anything to wait for: so it is asked which.
async fn not_active(name: &str, message: &str) -> String {
    if !approval_can_come(name).await {
        return format!("session \"{name}\" has ended: {message}; connect with a new invite");
    }
    format!(
        "session \"{name}\" is not active: {message}; wait for approval with `reachshell wait -s \
         {name}`, or connect with a new invite"
    )
}

/// Whether the session process `name` waits for the approval, or has it by now.
/// One that ends does not answer for long, so no answer is a no.
async fn approval_can_come(name: &str) -> bool {
    let Ok(sockets) = paths::sockets() else {
        return false;
    };
    let Ok(mut replies) = sockets.request(name, Request::Status).await else {
        return false;
    };
    matches!(
        replies.next().await,
        Some(Ok(Reply::Status {
            state: State::Pending | State::Active,
            ..
        } | Reply::Error {
            kind: ErrorKind::Busy,
            ..
        }))
    )
}

/// Sends `request` to the session a command is for: the one `name`s, or the
/// only one. A session that has ended unasked says why here, once. Otherwise
/// says why there is none to ask, and the exit code of that.
async fn reach(name: Option<&str>, request: Request) -> Result<(String, Replies), ExitCode> {
    let waits = matches!(request, Request::Wait);
    let sockets = paths::sockets().map_err(output::fail)?;
    let name = match sockets.resolve(name) {
        Ok(name) => name,
        Err(IpcError::NoSession) => return Err(none_runs(&sockets, waits)),
        Err(error) => return Err(output::fail(error)),
    };
    match sockets.request(&name, request).await {
        Ok(replies) => Ok((name, replies)),
        Err(IpcError::NoSession) => Err(gone(&sockets, &name, waits)),
        Err(error) => Err(output::fail(error)),
    }
}

/// What to say when no name was given and no session is running.
fn none_runs(sockets: &LocalSockets, waits: bool) -> ExitCode {
    let names: Vec<_> = sockets.notes().into_iter().map(|note| note.0).collect();
    match names.as_slice() {
        [] => output::fail(IpcError::NoSession),
        [name] => gone(sockets, name, waits),
        _ => output::fail(format_args!(
            "no session is running; several have ended, name one of them: {}",
            names.join(", ")
        )),
    }
}

/// What to say of the session `name`, which nothing serves: why it ended, if it
/// left that. A refusal is 1 to `wait`, as when it hears of it itself. Every
/// other command has not run, which is 125: the status of `exec` is otherwise
/// the host command's own.
fn gone(sockets: &LocalSockets, name: &str, waits: bool) -> ExitCode {
    let Some((kind, message)) = sockets.take_note(name) else {
        return output::fail(IpcError::NoSession);
    };
    output::complain(format_args!(
        "session \"{}\" ended: {}",
        in_line(name),
        in_line(&message)
    ));
    match kind {
        ErrorKind::Refused if waits => ExitCode::from(1),
        _ => ExitCode::from(EXIT_REACHSHELL_ERROR),
    }
}

/// The session a command is for, and the one reply to a request of it; see
/// [`reach`].
async fn ask(name: Option<&str>, request: Request) -> Result<(String, Reply), ExitCode> {
    let (name, mut replies) = reach(name, request).await?;
    match replies.next().await {
        Some(Ok(reply)) => Ok((name, reply)),
        Some(Err(error)) => Err(output::fail(error)),
        None => Err(output::fail(IpcError::Lost)),
    }
}
