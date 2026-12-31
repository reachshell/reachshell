//! For the tests in `tests/life.rs`: an app with a host, which ends by a call of
//! `exit` that never returns to `main`, or by a signal.
//!
//! The third argument is `starting` (ends as soon as the host was asked for),
//! `waiting` (stays there), `session` (ends once a session is active and the test
//! says so) or `stuck` (has a host that does not close, and says when it was told
//! to).

mod support;

fn main() {
    let (_runtime, driver, what) = support::with_host();
    match what.as_str() {
        "starting" => {}
        "waiting" => {
            support::told();
        }
        "stuck" => {
            support::closing(&driver);
            support::told();
        }
        _ => {
            support::session(&driver);
            support::told();
        }
    }
    std::process::exit(0);
}
