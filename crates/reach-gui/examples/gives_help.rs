//! For the tests in `tests/life.rs` and `tests/program.rs`: an app that gives help, with
//! the sessions it has as it is built, and without its window. Its arguments are the path
//! of the app's own file, and the directories of its settings and of its logs.
//!
//! It presses "Connect" with a made-up invite, says whether that was offered and which
//! screen it leads to, and then does what the test says: `exit`, `panic`, `gone`, as when
//! the system takes the window, or `close` as often as it is told. To `sentence` it says
//! what the agent is told. An elevated app offers no help, and the runner of our tests on
//! Windows is elevated: there it has its sessions start one without the app's model.
#![allow(clippy::expect_used)] // A helper program of a test.

use std::io::BufRead as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use reach_app::{Action, Control, Driver, Effect, Helpers as _, Screen, SessionName, Store};
use reach_proto::ids::{HostKeyFingerprint, OneTimeSecret, RelayUrl, SessionId};
use reach_proto::invite::Invite;
use reach_proto::setup::RelaySetup;
use tokio::runtime::Runtime;
use tokio::sync::mpsc::Receiver;

/// Longest anything here waits. The test gives up earlier.
const PATIENCE: Duration = Duration::from_secs(120);

/// How long an order that the end of the app gave has to get to a session process, before
/// the app is gone and the order with it. None should be on its way.
const ORDERS_ARRIVE_WITHIN: Duration = Duration::from_millis(500);

fn relay() -> RelayUrl {
    RelayUrl::parse("wss://relay.example").expect("a relay")
}

fn main() {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let mut next = || arguments.next().expect("app, settings and logs");
    let (app, config_dir, state_dir) = (next(), next(), next());
    let setup = RelaySetup {
        relay: relay(),
        access_token: None,
    };
    let store = Store::new(Some(config_dir.clone()), None);
    store.store(&setup.encode()).expect("stored");

    let invite = Invite {
        relay: relay(),
        access_token: None,
        session_id: SessionId::from_bytes([1; 16]),
        host_key: HostKeyFingerprint([2; 32]),
        secret: OneTimeSecret::from_bytes([3; 32]),
    };
    let invite = invite.encode();

    let runtime = Runtime::new().expect("a runtime");
    if reach_host::is_elevated() {
        let (_, _, helpers) = reach_gui::testing::app_of_a_helper(&app, &config_dir, &state_dir);
        let name = SessionName::parse("made-up-by-a-test").expect("a name");
        let started = runtime.block_on(helpers.start(name, None, &invite));
        println!("can connect: false");
        println!(
            "{}",
            if started.is_ok() {
                "elevated"
            } else {
                "not started"
            }
        );
        let _ = std::io::stdin().lock().lines().next();
        return;
    }
    let (driver, mut effects) = {
        let _inside = runtime.enter();
        reach_gui::testing::gives_help(&app, &config_dir, &state_dir).expect("an app")
    };
    driver.act(Action::GiveHelp);
    let offers = driver.frame(0..0).offers;
    let connect = offers.iter().find(|one| one.control == Control::Connect);
    println!("can connect: {}", connect.is_some_and(|one| one.enabled));
    // Pressed all the same: that it is disabled is not all there is.
    driver.act(Action::Connect { invite });
    println!("{}", settled(&driver));

    for line in std::io::stdin().lock().lines() {
        match line.expect("a line").as_str() {
            "exit" => std::process::exit(0),
            "panic" => {
                let _ = std::thread::spawn(panics).join();
                println!("still there");
            }
            "sentence" => match driver.frame(0..0).screen {
                Screen::Work(screen) => println!("{}", screen.sentence.expect("a sentence")),
                _ => println!("none"),
            },
            "gone" => return ends(driver, effects, runtime),
            "close" => {
                driver.act(Action::CloseWindow);
                let exits = std::iter::from_fn(|| effects.try_recv().ok())
                    .any(|effect| matches!(effect, Effect::Exit));
                if exits {
                    return ends(driver, effects, runtime);
                }
                println!("{}", name_of(&driver));
            }
            _ => {}
        }
    }
}

/// As the app ends when its window is gone.
fn ends(driver: Driver, effects: Receiver<Effect>, runtime: Runtime) {
    {
        let _inside = runtime.enter();
        reach_gui::testing::ends_with_its_window(driver, effects).expect("a thread");
    }
    std::thread::sleep(ORDERS_ARRIVE_WITHIN);
    runtime.shutdown_background();
    println!("closed");
}

#[allow(clippy::panic)] // What the panic does to the program is the question.
fn panics() {
    panic!("planted");
}

/// The screen that a start leads to.
fn settled(driver: &Driver) -> &'static str {
    let end = Instant::now() + PATIENCE;
    loop {
        let name = name_of(driver);
        // The code is there until the approval is heard of.
        let on_its_way = name == "connecting" || (cfg!(unix) && name == "code");
        if !on_its_way {
            return name;
        }
        assert!(Instant::now() < end, "it stays at {name}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn name_of(driver: &Driver) -> &'static str {
    match driver.frame(0..0).screen {
        Screen::Prepare(_) => "prepare",
        Screen::Connecting(_) => "connecting",
        Screen::Code(_) => "code",
        Screen::Work(_) => "work",
        Screen::LeaveRunning(_) => "the question",
        Screen::HelperEnded(_) => "ended",
        _ => "another screen",
    }
}
