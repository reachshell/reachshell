//! A person at the app without its window, for the tests in `tests/life.rs`: what
//! they would read is written to standard output, one line each, and what they are
//! told comes from standard input.
#![allow(clippy::expect_used)] // A helper program of a test.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use reach_app::{
    Action, Driver, Events, FRAME_ROWS, Hosts, InviteState, Presence, RealHosts, Screen,
};
use reach_host::{HostError, HostEvent, HostEvents, HostHandle};
use reach_proto::ids::RelayUrl;
use reach_proto::setup::RelaySetup;

/// Longest anything here waits. The test gives up earlier.
const PATIENCE: Duration = Duration::from_secs(120);

/// Hosts whose start never comes to an end. Told to end, they do not close.
struct Stuck;

struct NoEvents;

impl Events for NoEvents {
    async fn next_event(&mut self) -> Option<HostEvent> {
        None
    }
}

impl Hosts for Stuck {
    type Events = NoEvents;

    async fn start(&mut self, _: &RelaySetup) -> Result<(HostHandle, NoEvents), HostError> {
        std::future::pending().await
    }
}

/// The host of the app, once it has started.
pub static HOST: OnceLock<HostHandle> = OnceLock::new();

/// Real hosts, of which [`HOST`] has the first.
struct Kept(RealHosts);

impl Hosts for Kept {
    type Events = HostEvents;

    async fn start(&mut self, setup: &RelaySetup) -> Result<(HostHandle, HostEvents), HostError> {
        let (handle, events) = self.0.start(setup).await?;
        let _ = HOST.set(handle.clone());
        Ok((handle, events))
    }
}

/// The app at the relay of the first argument, with its audit logs in the folder of
/// the second and "Get help" pressed, and the third argument. Its hosts are real
/// ones, unless that is `stuck`.
pub fn with_host() -> (tokio::runtime::Runtime, Driver, String) {
    let mut arguments = std::env::args_os().skip(1);
    let mut next = || arguments.next().expect("relay, folder and what to do");
    let relay = next().into_string().expect("a relay");
    let audit_dir = PathBuf::from(next());
    let what = next().into_string().expect("what to do");
    let setup = RelaySetup {
        relay: RelayUrl::parse(&relay).expect("a relay"),
        access_token: None,
    };
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    let driver = {
        let _inside = runtime.enter();
        if what == "stuck" {
            reach_gui::testing::run_without_a_window(setup, audit_dir, |_| Stuck)
        } else {
            let hosts = |app: &_| Kept(RealHosts::of(app));
            reach_gui::testing::run_without_a_window(setup, audit_dir, hosts)
        }
    };
    let draws = driver.clone();
    // In the place of the window, which the driver would miss after 10 seconds.
    std::thread::spawn(move || {
        loop {
            let frame = draws.frame(0..FRAME_ROWS);
            draws.drawn(frame.revision, Presence::Asked);
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    driver.act(Action::GetHelp);
    println!("started");
    (runtime, driver, what)
}

/// From the invite, which goes to the test, to an active session.
pub fn session(driver: &Driver) {
    let invite = until(driver, |screen| match screen {
        Screen::Invite(invite) => match &invite.state {
            InviteState::Ready { invite, .. } => Some(invite.to_string()),
            _ => None,
        },
        _ => None,
    });
    println!("{invite}");
    until(driver, |screen| {
        matches!(screen, Screen::Approval(_)).then_some(())
    });
    driver.act(Action::ClickInWindow);
    driver.act(Action::PasteCode(told()));
    driver.act(Action::Allow);
    until(driver, |screen| {
        matches!(screen, Screen::Live(_)).then_some(())
    });
}

/// Waits until the app has been told to end, and says so.
#[allow(dead_code)] // Not in every helper program.
pub fn closing(driver: &Driver) {
    until(driver, |screen| {
        matches!(screen, Screen::Closing).then_some(())
    });
    println!("closing");
}

/// Waits until the app says that the session has ended, and says with which
/// sentence.
#[allow(dead_code)] // Not in every helper program.
pub fn ended(driver: &Driver) {
    let sentence = until(driver, |screen| match screen {
        Screen::Ended(ended) => Some(ended.sentence),
        _ => None,
    });
    println!("{sentence:?}");
}

/// The next line of the test.
pub fn told() -> String {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).expect("a line");
    line.trim().to_owned()
}

fn until<T>(driver: &Driver, shows: impl Fn(&Screen) -> Option<T>) -> T {
    let end = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = shows(&driver.frame(0..0).screen) {
            return value;
        }
        assert!(Instant::now() < end, "the screen did not come");
        std::thread::sleep(Duration::from_millis(10));
    }
}
