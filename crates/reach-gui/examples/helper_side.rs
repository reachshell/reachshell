//! For the tests in `tests/program.rs`: the app's side of a helper without its model, with
//! the rights that the test names. Its arguments are the path of the app's own file, the
//! directories of its settings and of its logs, and `elevated` or `plain`.
//!
//! It says whether the app offers to give help, whether a note of a session is read, and
//! what comes of a start that no screen asked for.
#![allow(clippy::expect_used)] // A helper program of a test.

use std::path::PathBuf;

use reach_app::{Control, Helpers as _, SessionName};
use reach_client::ipc::frame::ErrorKind;
use reach_client::places::usual_places;
use reach_client::start::StartError;
use zeroize::Zeroizing;

fn main() {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let mut next = || arguments.next().expect("app, settings, logs and rights");
    let (app, config_dir, state_dir, rights) = (next(), next(), next(), next());
    let elevated = rights.as_os_str() == "elevated";
    let (app, _, helpers) =
        reach_gui::testing::app_with_rights(&app, &config_dir, &state_dir, elevated);
    let offers = app.offers();
    let is_offered = offers.iter().any(|one| one.control == Control::GiveHelp);
    println!("offered: {is_offered}");

    let places = usual_places(&config_dir, &state_dir).expect("places");
    let noted = "a-made-up-note";
    places
        .sockets
        .leave_note(noted, ErrorKind::Lost, "why")
        .expect("a note");
    let noted = SessionName::parse(noted).expect("a name");
    println!("note read: {}", helpers.read_note(noted).is_some());

    let name = SessionName::parse("made-up-by-a-test").expect("a name");
    let invite = Zeroizing::new("a made-up text in the place of an invite".to_owned());
    let runtime = tokio::runtime::Runtime::new().expect("a runtime");
    match runtime.block_on(helpers.start(name, None, &invite)) {
        Ok(_) => println!("start: done"),
        Err(StartError::Program(why)) => println!("start: {:?}", why.kind()),
        Err(_) => println!("start: failed otherwise"),
    }
}
