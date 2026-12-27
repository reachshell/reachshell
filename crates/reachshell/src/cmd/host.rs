//! `host --no-gui`. Refuses (exit 2) before anything is started unless the
//! live view and the disconnect control will work; then hands the host core to
//! the terminal front end. Exit 0 once that has closed in order, 1 if it
//! failed.
//!
//! Nothing here installs a subscriber or logger: what the libraries log goes
//! nowhere, so that no line of it can appear inside the live view.

use std::io::ErrorKind;
use std::process::ExitCode;

use reach_host::{Host, HostConfig};
use reach_proto::ids::{AccessToken, RelayUrl};
use reach_term::{CLOSE_TIMEOUT, check_terminal, require_width, run as front_end};
use tokio::io::BufReader;
use tokio::time::timeout;

use crate::cli::{HostArgs, RELAY_TOKEN};
use crate::platform::Signals;
use crate::{output, paths};

const NO_WINDOW: &str = "The windowed host arrives in a later version; use --no-gui.";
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
    let audit_dir = match args.audit_dir {
        Some(dir) => dir,
        None => paths::audit_dir().map_err(|error| error.to_string())?,
    };
    Ok(HostConfig {
        relay,
        access_token,
        audit_dir,
    })
}

async fn serve(config: HostConfig) -> ExitCode {
    // Before the invite exists: from here on a signal ends the host in order,
    // which kills its commands, instead of ending the process.
    let mut signals = match Signals::host() {
        Ok(signals) => signals,
        Err(error) => return failed(format_args!("signals cannot be handled: {error}")),
    };
    let (handle, events) = match Host::start(config).await {
        Ok(started) => started,
        Err(error) => return failed(error),
    };
    let ran = front_end(
        handle.clone(),
        events,
        BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
        signals.received(),
    )
    .await;
    // The front end has done both; the process must not exit with a command
    // still running.
    handle.disconnect().await;
    let closed = timeout(CLOSE_TIMEOUT, handle.closed()).await;
    match (ran, closed) {
        (Ok(()), Ok(())) => ExitCode::SUCCESS,
        // The screen has said why, if it still takes text; nothing goes over
        // that line.
        (Err(error), _) if error.kind() == ErrorKind::TimedOut => ExitCode::from(1),
        (Err(error), _) => failed(format_args!("the session was ended: {error}")),
        (_, Err(_)) => failed("the host did not close in time"),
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
