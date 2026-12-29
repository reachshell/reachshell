//! `sessions`: the sessions that are running, with what each session process
//! says of its own, and those that ended while nobody watched.

use std::process::ExitCode;

use futures_util::StreamExt;
use futures_util::future::join_all;
use reach_client::ipc::frame::{ErrorKind, Reply, Request, State};
use reach_client::ipc::{IpcError, LocalSockets};
use reach_term::{escape_json, in_line};
use serde_json::{Value, json};

use crate::cli::SessionsArgs;
use crate::{output, paths};

const PENDING: &str = "pending";
const ACTIVE: &str = "active";
const ENDED: &str = "ended";
const BUSY: &str = "busy";
/// Windows: its session process has a higher integrity level than this command,
/// which it therefore serves nothing.
const ELEVATED: &str = "elevated";
const NOT_ANSWERING: &str = "not answering";

/// One session, as it is printed. The texts are as they were received.
struct Listed {
    name: String,
    state: &'static str,
    code: Option<String>,
    message: Option<String>,
}

pub(crate) fn run(args: &SessionsArgs) -> ExitCode {
    super::block_on(async {
        match list().await {
            Ok(listed) => {
                if args.json {
                    output::say(escape_json(&array(&listed).to_string()));
                } else {
                    output::say(plain(&listed));
                }
                ExitCode::SUCCESS
            }
            Err(error) => output::fail(error),
        }
    })
}

/// The running sessions, then the ended ones, whose notes are gone with that.
async fn list() -> Result<Vec<Listed>, IpcError> {
    let sockets = paths::sockets()?;
    let names = sockets.list_sessions()?;
    // Side by side: one that does not answer costs its time limit only once.
    let asked = names.into_iter().map(|name| ask(&sockets, name));
    let mut listed: Vec<_> = join_all(asked).await.into_iter().flatten().collect();
    // Read after the answers: a session that ended meanwhile has its note now.
    for (name, _, _) in sockets.notes() {
        // While a session process is there, whatever it answers, a note of its
        // name is that of an earlier one: only one that says its session has
        // ended is on the way out.
        let there = |session: &Listed| session.name == name && session.state != ENDED;
        if listed.iter().any(there) {
            continue;
        }
        if let Some((_, message)) = sockets.take_note(&name) {
            // What a session process that is on its way out says is less.
            listed.retain(|session| session.name != name);
            listed.push(Listed {
                name,
                state: ENDED,
                code: None,
                message: Some(message),
            });
        }
    }
    Ok(listed)
}

/// What the session process `name` says of its session; `None` if there is no
/// such process any more.
async fn ask(sockets: &LocalSockets, name: String) -> Option<Listed> {
    let reply = match sockets.request(&name, Request::Status).await {
        Ok(mut replies) => replies.next().await,
        Err(IpcError::NoSession) => return None,
        Err(error) => Some(Err(error)),
    };
    let (state, code) = match reply {
        Some(Ok(Reply::Status { state, code, .. })) => match state {
            State::Pending => (PENDING, Some(code)),
            State::Active => (ACTIVE, None),
            State::Ended => (ENDED, None),
        },
        Some(Ok(Reply::Error {
            kind: ErrorKind::Busy,
            ..
        })) => (BUSY, None),
        Some(Err(IpcError::Elevated(_))) => (ELEVATED, None),
        _ => (NOT_ANSWERING, None),
    };
    Some(Listed {
        name,
        state,
        code,
        message: None,
    })
}

/// One line for each session, or one that says there is none. Nothing in it
/// steers the terminal or starts a line of its own.
fn plain(listed: &[Listed]) -> String {
    if listed.is_empty() {
        return "no sessions".to_owned();
    }
    let lines = listed.iter().map(|session| {
        let mut line = format!("{}  {}", in_line(&session.name), session.state);
        if let Some(code) = &session.code {
            line.push_str("  code ");
            line.push_str(&spoken(code));
        }
        if let Some(message) = &session.message {
            line.push_str("  ");
            line.push_str(&in_line(message));
        }
        line
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// One object for each session, with `code` and `message` where it has one.
fn array(listed: &[Listed]) -> Value {
    let objects = listed.iter().map(|session| {
        let mut object = json!({ "name": session.name, "state": session.state });
        if let Some(fields) = object.as_object_mut() {
            let more = [("code", &session.code), ("message", &session.message)];
            for (key, value) in more {
                if let Some(value) = value {
                    fields.insert(key.to_owned(), Value::from(value.as_str()));
                }
            }
        }
        object
    });
    objects.collect()
}

/// The verification code in the two halves it is told in.
fn spoken(code: &str) -> String {
    match code.split_at_checked(3) {
        Some((first, second))
            if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            format!("{first} {second}")
        }
        _ => in_line(code),
    }
}
