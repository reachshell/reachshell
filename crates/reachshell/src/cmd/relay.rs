//! `relay`: the relay library behind flags, with its connection metadata logged
//! to standard error.

use std::fmt::{self, Write as _};
use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use reach_proto::ids::AccessToken;
use reach_relay::{Admission, ClientAddress, OpenAdmission, Relay, RelayLimits, TokenAdmission};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Metadata, Subscriber};

use crate::cli::{RELAY_TOKEN, RelayArgs};
use crate::output;

pub(crate) fn run(args: RelayArgs) -> ExitCode {
    let admission: Arc<dyn Admission> = match &args.token {
        Some(token) => match AccessToken::parse(token.expose()) {
            Ok(token) => Arc::new(TokenAdmission(token)),
            Err(error) => {
                return output::fail(format_args!("{error} (--token, {RELAY_TOKEN})"));
            }
        },
        None => Arc::new(OpenAdmission),
    };
    let limits = limits(&args);
    // Only the program's first subscriber, so it cannot be taken already.
    let _ = tracing::subscriber::set_global_default(Log);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build();
    let runtime = match runtime {
        Ok(runtime) => runtime,
        Err(error) => return output::fail(format_args!("the program cannot start: {error}")),
    };
    runtime.block_on(async {
        let relay = match Relay::bind(args.listen, admission, limits).await {
            Ok(relay) => relay,
            Err(error) => {
                return output::fail(format_args!("cannot listen on {}: {error}", args.listen));
            }
        };
        if args.token.is_none() {
            output::complain("no access token: anyone who reaches this relay can use it");
        }
        output::say(format_args!("relay listening on {}", relay.local_addr()));
        match relay.run(std::future::pending()).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => output::fail(format_args!("the relay stopped: {error}")),
        }
    })
}

/// The limits of the command line, and the usual ones for the rest.
fn limits(args: &RelayArgs) -> RelayLimits {
    let defaults = RelayLimits::default();
    RelayLimits {
        max_session: args
            .max_session_secs
            .map_or(defaults.max_session, Duration::from_secs),
        max_bytes: args.max_bytes.unwrap_or(defaults.max_bytes),
        per_address: args.per_address.unwrap_or(defaults.per_address),
        max_connections: args.max_connections.unwrap_or(defaults.max_connections),
        client_address: if args.trust_forwarded_for {
            ClientAddress::ForwardedFor
        } else {
            ClientAddress::Peer
        },
        ..defaults
    }
}

/// The relay's log: its own events, `info` and above, one line each. Nothing of
/// any library is in it; those that log through `log` are not heard at all.
struct Log;

impl Subscriber for Log {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event()
            && *metadata.level() <= Level::INFO
            && metadata.target().starts_with("reach_relay")
    }

    fn event(&self, event: &Event<'_>) {
        let mut line = Line(event.metadata().level().to_string());
        event.record(&mut line);
        let _ = writeln!(std::io::stderr(), "{}", line.0);
    }

    // The relay opens no spans.
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        // Writing to a string does not fail.
        let _ = if field.name() == "message" {
            write!(self.0, " {value:?}")
        } else {
            write!(self.0, " {}={value:?}", field.name())
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_limit_of_the_command_line_is_the_relays() {
        let args = RelayArgs {
            listen: ([127, 0, 0, 1], 0).into(),
            token: None,
            max_session_secs: Some(11),
            max_bytes: Some(12),
            per_address: Some(13),
            max_connections: Some(14),
            trust_forwarded_for: true,
        };
        let given = limits(&args);
        assert_eq!(given.max_session, Duration::from_secs(11));
        assert_eq!(given.max_bytes, 12);
        assert_eq!(given.per_address, 13);
        assert_eq!(given.max_connections, 14);
        assert_eq!(given.client_address, ClientAddress::ForwardedFor);

        let usual = limits(&RelayArgs {
            max_session_secs: None,
            max_bytes: None,
            per_address: None,
            max_connections: None,
            trust_forwarded_for: false,
            ..args
        });
        // As the help says. A header is believed only if that is asked for.
        assert_eq!(usual.max_session, Duration::from_secs(8 * 60 * 60));
        assert_eq!(usual.max_bytes, 1024 * 1024 * 1024);
        assert_eq!(usual.per_address, 20);
        assert_eq!(usual.max_connections, 4096);
        assert_eq!(usual.client_address, ClientAddress::Peer);
    }
}
