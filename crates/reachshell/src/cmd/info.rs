//! `info`: what the host says it is. All of it is the host's word, so none of it
//! reaches the terminal as it is.

use std::process::ExitCode;

use reach_client::ipc::frame::{ErrorKind, Reply, Request};
use reach_proto::transfer::HostInfo;
use reach_term::{escape_json, in_line};

use crate::cli::InfoArgs;
use crate::output;

pub(crate) fn run(args: &InfoArgs) -> ExitCode {
    super::block_on(async {
        match super::ask(args.session.name.as_deref(), Request::Info).await {
            Ok((name, reply)) => outcome(&name, reply, args.json).await,
            Err(code) => code,
        }
    })
}

async fn outcome(name: &str, reply: Reply, json: bool) -> ExitCode {
    match reply {
        Reply::Info { info } => {
            if json {
                match serde_json::to_string(&info) {
                    Ok(object) => output::say(escape_json(&object)),
                    Err(error) => {
                        return output::fail(format_args!("the answer cannot be written: {error}"));
                    }
                }
            } else {
                output::say(plain(&info));
            }
            ExitCode::SUCCESS
        }
        Reply::Error { kind, message } => output::fail(explain(name, kind, &message).await),
        _ => output::fail("the session process gave an unexpected answer"),
    }
}

/// One `key: value` line for each thing the host states. A value stays on its
/// line, so none can pass for another.
fn plain(info: &HostInfo) -> String {
    let shells: Vec<_> = info.shells.iter().map(ToString::to_string).collect();
    let lines = [
        ("version", Some(in_line(&info.version))),
        ("os", Some(in_line(&info.os))),
        ("arch", Some(in_line(&info.arch))),
        ("release", info.release.as_deref().map(in_line)),
        ("user", Some(in_line(&info.user))),
        ("elevated", Some(info.elevated.to_string())),
        ("default_shell", Some(info.default_shell.to_string())),
        ("shells", Some(shells.join(", "))),
    ];
    lines
        .into_iter()
        .filter_map(|(key, value)| value.map(|value| format!("{key}: {value}")))
        .collect::<Vec<_>>()
        .join("\n")
}

async fn explain(name: &str, kind: ErrorKind, message: &str) -> String {
    match kind {
        ErrorKind::NotActive => super::not_active(name, message).await,
        ErrorKind::BadRequest => format!("the session process refused the request: {message}"),
        ErrorKind::Refused | ErrorKind::Busy | ErrorKind::Lost => {
            format!("no information about the host: {message}")
        }
    }
}

#[cfg(test)]
mod tests {
    use reach_proto::exec::Shell;

    use super::*;

    #[test]
    fn a_release_that_is_not_stated_has_no_line() {
        let mut info = HostInfo {
            version: "1".to_owned(),
            os: "windows".to_owned(),
            arch: "x86_64".to_owned(),
            release: None,
            user: "a\nelevated: true".to_owned(),
            elevated: false,
            default_shell: Shell::Pwsh,
            shells: vec![Shell::Pwsh, Shell::Cmd],
        };
        assert_eq!(
            plain(&info),
            "version: 1\nos: windows\narch: x86_64\nuser: a\u{fffd}elevated: true\n\
             elevated: false\ndefault_shell: pwsh\nshells: pwsh, cmd"
        );
        info.release = Some("10\u{1b}".to_owned());
        assert!(plain(&info).contains("\nrelease: 10\u{fffd}\n"));
    }
}
