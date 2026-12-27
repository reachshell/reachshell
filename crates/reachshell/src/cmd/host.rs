//! `host --no-gui`. Refuses (exit 2) before anything is started unless the
//! live view and the disconnect control will work; then hands the host core to
//! the terminal front end. Exit 0 once that has closed in order, 1 if it
//! failed, and 2 for a host that never got going: it had no invite out,
//! because the relay was not reached, or the relay refused it.
//!
//! Nothing here installs a subscriber or logger: what the libraries log goes
//! nowhere, so that no line of it can appear inside the live view.

use std::io::{self, ErrorKind};
use std::process::ExitCode;
use std::time::Duration;

use reach_host::{Host, HostConfig, HostEvent, HostEvents};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_term::{CLOSE_TIMEOUT, Events, check_terminal, require_width, run as front_end};
use tokio::io::BufReader;
use tokio::task::unconstrained;
use tokio::time::timeout;

use crate::cli::{HostArgs, RELAY_TOKEN};
use crate::platform::Signals;
use crate::{output, paths};

const NO_WINDOW: &str = "The windowed host arrives in a later version; use --no-gui.";
const NOT_CLOSED: &str = "the host did not close in time; check that nothing the helper started \
is still running";
/// The exit code of a host that will not start.
const WILL_NOT_START: u8 = 2;

pub(crate) fn run(args: HostArgs) -> ExitCode {
    if !args.no_gui {
        eprint_line(NO_WINDOW);
        return ExitCode::from(WILL_NOT_START);
    }
    let config = match configure(args) {
        Ok(config) => config,
        Err(why) => {
            output::complain(why);
            return ExitCode::from(WILL_NOT_START);
        }
    };
    // Not where this person would look for it.
    if reach_host::system_directories().is_some() {
        let kept = config.audit_dir.display();
        output::say(format_args!(
            "The audit log of this host is kept in {kept}."
        ));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => return failed(format_args!("the program cannot start: {error}")),
    };
    let code = runtime.block_on(serve(config));
    // A read of the keyboard cannot be cancelled, and dropping the runtime
    // would wait for it.
    runtime.shutdown_background();
    code
}

/// The host's events, noting whether it got going.
struct Watched<'a> {
    events: HostEvents,
    reached: &'a mut Reached,
}

#[derive(Default)]
struct Reached {
    invited: bool,
    refused: bool,
}

impl Reached {
    fn note(&mut self, event: &HostEvent) {
        match event {
            HostEvent::InviteReady { .. } => self.invited = true,
            HostEvent::RelayFailed { .. } => self.refused = true,
            _ => {}
        }
    }

    /// Whether the host was what it was started to be: it showed an invite, and
    /// the relay did not turn it away, then or later.
    fn served(&self) -> bool {
        self.invited && !self.refused
    }
}

impl Events for Watched<'_> {
    async fn next_event(&mut self) -> Option<HostEvent> {
        let event = self.events.recv().await?;
        self.reached.note(&event);
        Some(event)
    }
}

/// Everything that has to hold before a host exists.
fn configure(args: HostArgs) -> Result<HostConfig, String> {
    check_terminal().map_err(|error| error.to_string())?;
    let columns = terminal_size::terminal_size().map(|(width, _)| width.0);
    require_width(columns).map_err(|error| error.to_string())?;
    let relay = args
        .relay
        .ok_or("name the relay with --relay or in REACHSHELL_RELAY")?;
    let relay = RelayUrl::parse(&relay).map_err(|error| error.to_string())?;
    let access_token = args
        .relay_token
        .map(|token| AccessToken::parse(token.expose()))
        .transpose()
        .map_err(|error| format!("{error} (--relay-token, {RELAY_TOKEN})"))?;
    let audit_dir = paths::host_audit_dir(args.audit_dir)
        .map_err(|error| format!("the folder for the audit log cannot be used: {error}"))?;
    Ok(HostConfig {
        relay,
        access_token,
        audit_dir,
        // The usual place of this user.
        command_files: None,
    })
}

async fn serve(config: HostConfig) -> ExitCode {
    // Before the invite exists: from here on a signal ends the host in order,
    // which kills its commands, instead of ending the process.
    let mut signals = match Signals::host() {
        Ok(signals) => signals,
        Err(error) => return failed(format_args!("signals cannot be handled: {error}")),
    };
    // Starting clears away what earlier hosts left, which may take a moment.
    let started = tokio::select! {
        started = Host::start(config) => started,
        () = signals.received() => return ExitCode::from(WILL_NOT_START),
    };
    let (handle, events) = match started {
        Ok(started) => started,
        Err(error) => return failed(error),
    };
    let mut reached = Reached::default();
    let ran = front_end(
        handle.clone(),
        Watched {
            events,
            reached: &mut reached,
        },
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        signals.received(),
    )
    .await;
    // `run` returns a host that is still open only if it did not close in
    // time. Unconstrained: a spent task budget must not read as "open".
    let closed_at_return = timeout(Duration::ZERO, unconstrained(handle.closed()))
        .await
        .is_ok();
    // The front end has done both; the process must not exit with a command
    // still running.
    handle.disconnect().await;
    let closed = timeout(CLOSE_TIMEOUT, handle.closed()).await.is_ok();
    let (code, why) = report(ran, reached.served(), closed_at_return, closed);
    if let Some(why) = why {
        output::complain(why);
    }
    ExitCode::from(code)
}

/// The exit code of a host that has run, and what there is still to say.
fn report(
    ran: io::Result<()>,
    served: bool,
    closed_at_return: bool,
    closed: bool,
) -> (u8, Option<String>) {
    if !closed_at_return || !closed {
        return (1, Some(NOT_CLOSED.to_owned()));
    }
    let (code, why) = ended(ran);
    (if served { code } else { WILL_NOT_START }, why)
}

fn ended(ran: io::Result<()>) -> (u8, Option<String>) {
    match ran {
        Ok(()) => (0, None),
        // The screen has said why, if it still takes text; nothing goes over
        // that line.
        Err(error) if error.kind() == ErrorKind::TimedOut => (1, None),
        Err(error) => (1, Some(format!("the session was ended: {error}"))),
    }
}

fn failed(why: impl std::fmt::Display) -> ExitCode {
    output::complain(why);
    ExitCode::from(1)
}

fn eprint_line(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_that_did_not_close_in_time_is_never_silent() {
        let report = |ran, at_return, in_the_end| report(ran, true, at_return, in_the_end);
        let ok = || Ok(());
        let late = || Err(std::io::Error::from(ErrorKind::TimedOut));
        assert_eq!(report(ok(), true, true), (0, None));
        // The screen fell behind; it has said so itself, and the host closed.
        assert_eq!(report(late(), true, true), (1, None));
        // Not closed when the front end gave up, or not closed at all.
        for (at_return, in_the_end) in [(false, true), (false, false), (true, false)] {
            for ran in [ok(), late()] {
                let (code, said) = report(ran, at_return, in_the_end);
                assert_eq!(code, 1);
                assert_eq!(
                    said.as_deref(),
                    Some(NOT_CLOSED),
                    "{at_return} {in_the_end}"
                );
            }
        }
        let (code, said) = report(Err(std::io::Error::other("broken")), true, true);
        assert_eq!(code, 1);
        assert!(said.is_some_and(|said| said.contains("broken")));
    }

    #[test]
    fn only_a_host_that_invited_and_was_not_turned_away_has_served() {
        let invite = || HostEvent::InviteReady {
            invite: zeroize::Zeroizing::new(String::new()),
            expires_in: std::time::Duration::ZERO,
        };
        let refusal = || HostEvent::RelayFailed {
            error: reach_host::ConnectorError::Unauthorized,
        };
        for (events, served) in [
            (vec![], false),
            (vec![invite()], true),
            (vec![refusal()], false),
            // Turned away when it came back for its place.
            (vec![invite(), refusal()], false),
        ] {
            let mut reached = Reached::default();
            events.iter().for_each(|event| reached.note(event));
            assert_eq!(reached.served(), served, "{events:?}");
        }
    }

    #[test]
    fn a_host_that_never_reached_its_relay_or_was_refused_did_not_start() {
        assert_eq!(report(Ok(()), false, true, true), (WILL_NOT_START, None));
        // What else went wrong is still said, and a command that may still run
        // matters more.
        let (code, said) = report(Err(std::io::Error::other("broken")), false, true, true);
        assert_eq!(code, WILL_NOT_START);
        assert!(said.is_some());
        assert_eq!(report(Ok(()), false, false, true).0, 1);
    }
}
