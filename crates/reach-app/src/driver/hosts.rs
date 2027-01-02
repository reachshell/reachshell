//! Where the driver gets its hosts from.

use std::path::PathBuf;

use reach_host::{Host, HostConfig, HostError, HostEvent, HostEvents, HostHandle};
use reach_proto::ids::AccessToken;
use reach_proto::setup::RelaySetup;

use crate::App;

/// The events of one host.
pub trait Events: Send {
    /// The next event; `None` once the host has stopped and all are taken.
    /// Cancel safe.
    fn next_event(&mut self) -> impl Future<Output = Option<HostEvent>> + Send;
}

impl Events for HostEvents {
    fn next_event(&mut self) -> impl Future<Output = Option<HostEvent>> + Send {
        self.recv()
    }
}

/// What starts a host. A [`HostHandle`] is always one of a real host.
pub trait Hosts: Send + 'static {
    /// Its events.
    type Events: Events;

    /// Starts a host with this setup text.
    ///
    /// # Errors
    ///
    /// The host did not start; nothing of it is running.
    fn start(
        &mut self,
        setup: &RelaySetup,
    ) -> impl Future<Output = Result<(HostHandle, Self::Events), HostError>> + Send;
}

/// No host, and none that can be started: for a test that is about the helper's side.
#[doc(hidden)]
pub struct NoHosts;

impl Hosts for NoHosts {
    type Events = HostEvents;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, HostEvents), HostError> {
        std::future::pending().await
    }
}

/// Starts hosts of the host core at the relay of the setup text.
pub struct RealHosts {
    audit_dir: PathBuf,
}

impl RealHosts {
    /// Hosts that write their audit logs to the folder this app shows. There is
    /// no other way to name one, so the two cannot differ.
    #[must_use]
    pub fn of(app: &App) -> Self {
        Self {
            audit_dir: app.log_folder().to_owned(),
        }
    }

    fn config(&self, setup: &RelaySetup) -> HostConfig {
        // A second zeroizing copy, which is all a token can be parsed to.
        let token = setup.access_token.as_ref();
        HostConfig {
            relay: setup.relay.clone(),
            access_token: token.and_then(|token| AccessToken::parse(token.expose()).ok()),
            audit_dir: self.audit_dir.clone(),
            command_files: None,
        }
    }
}

impl Hosts for RealHosts {
    type Events = HostEvents;

    fn start(
        &mut self,
        setup: &RelaySetup,
    ) -> impl Future<Output = Result<(HostHandle, HostEvents), HostError>> + Send {
        Host::start(self.config(setup))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use reach_proto::ids::RelayUrl;

    use super::*;
    use crate::Start;
    use crate::model::tests::start;

    #[test]
    fn a_host_logs_to_the_folder_the_app_shows() {
        let start = Start {
            log_folder: PathBuf::from("/the/logs"),
            command_line: crate::CommandLine::NotShipped,
            search_path: crate::SearchPath::Changed,
            ..start()
        };
        let app = App::new(start, Instant::now());
        let setup = RelaySetup {
            relay: RelayUrl::parse("wss://relay.example").unwrap(),
            access_token: AccessToken::parse("a-token-of-a-test").ok(),
        };
        let config = RealHosts::of(&app).config(&setup);
        assert_eq!(config.audit_dir, PathBuf::from("/the/logs"));
        assert!(config.command_files.is_none(), "not the user's own");
        assert!(config.relay == setup.relay, "another relay");
        assert!(config.access_token == setup.access_token, "another token");
    }
}
