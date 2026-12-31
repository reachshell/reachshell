//! For the tests in `tests/life.rs`: an app with an active session, in which a
//! thread panics when the test says so. The third argument is which: `thread` for
//! one of its own, `task` for a worker of the runtime, where the panic is caught
//! and the program would go on.

mod support;

#[allow(clippy::panic)] // What the panic does to the program is the question.
fn panics() {
    panic!("a panic that quotes foreign-text-or-a-secret");
}

fn main() {
    let (runtime, driver, what) = support::with_host();
    support::session(&driver);
    support::told();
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
