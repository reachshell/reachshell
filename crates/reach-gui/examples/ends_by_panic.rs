//! For the tests in `tests/life.rs`: an app with an active session, in which a
//! thread panics when the test says so. The third argument is which: `thread` for
//! one of its own, `task` for a worker of the runtime, where the panic is caught
//! and the program would go on. `held` is `thread`, and the end of the program is
//! held up at its first step until the test says so. `request` is the task of the
//! next command, which ends the session and not the program, and `disk` a step of the
//! next push on the disk, which ends neither.

mod support;

#[allow(clippy::panic)] // What the panic does to the program is the question.
fn panics() {
    panic!("a panic that quotes foreign-text-or-a-secret");
}

/// The one call that has no safe form.
#[cfg(unix)]
mod platform {
    extern "C" fn waits() {
        super::support::told();
    }

    /// Has `exit` wait for the test before anything that was registered earlier,
    /// the app's own way to disconnect among it.
    #[allow(unsafe_code)]
    pub fn hold_the_exit() {
        // SAFETY: `waits` has the signature that `atexit` asks for and is there as
        // long as the program. A panic in it aborts and does not unwind out of it.
        let failed = unsafe { libc::atexit(waits) };
        assert_eq!(failed, 0, "not registered");
    }
}

/// On Windows no test runs this program.
#[cfg(not(unix))]
mod platform {
    pub fn hold_the_exit() {}
}

fn main() {
    let (runtime, driver, what) = support::with_host();
    if what == "held" {
        platform::hold_the_exit();
    }
    support::session(&driver);
    support::told();
    if what == "request" || what == "disk" {
        // No other panic can be planted in the host core, and none in a release.
        #[cfg(debug_assertions)]
        if let Some(host) = support::HOST.get() {
            host.plant_a_panic(if what == "disk" {
                reach_host::PanicAt::Disk
            } else {
                reach_host::PanicAt::Work
            });
        }
        println!("planted");
        if what == "request" {
            support::ended(&driver);
        }
        support::told();
        return;
    }
    if what == "task" {
        let task = runtime.spawn(async { panics() });
        let _ = runtime.block_on(task);
    } else {
        let _ = std::thread::spawn(panics).join();
    }
    // Not reached, unless the panic did not end the program.
    println!("still there");
    support::told();
}
