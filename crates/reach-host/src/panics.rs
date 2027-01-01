//! What is done about a panic in the host program (the threat model says what each
//! role does, "What a panic does").
//!
//! One in the task of a command, a transfer or a request for information is caught
//! there and ends the session, like a disconnect: it is known what is missing, and
//! what the session owes the log, the person and the helper can still be done. The
//! hook of the program kills first, through [`what_this_panic_ends`], since everything
//! after that takes a moment.

use std::cell::{Cell, RefCell};
use std::future::{Future, poll_fn};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::{Arc, OnceLock};

use crate::runner::Runner;

/// A piece of work panicked. What the panic said is dropped: it can quote anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panicked;

/// Drives `work` to its end, or to its panic, after which it is not used again.
///
/// # Errors
///
/// It panicked.
pub async fn caught<T>(work: impl Future<Output = T>) -> Result<T, Panicked> {
    let mut work = pin!(work);
    // Nothing of it is looked at after a panic but what the caller kept outside.
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(polled) => polled.map(Ok),
            Err(_) => std::task::Poll::Ready(Err(Panicked)),
        },
    )
    .await
}

thread_local! {
    /// The runner of the session whose request this thread works for right now.
    static WORKS_FOR: RefCell<Option<Arc<Runner>>> = const { RefCell::new(None) };
}

/// Says for as long as it is there that this thread works for a session.
struct Works;

impl Works {
    fn for_session_of(runner: &Arc<Runner>) -> Self {
        WORKS_FOR.set(Some(runner.clone()));
        Self
    }
}

impl Drop for Works {
    fn drop(&mut self) {
        WORKS_FOR.set(None);
    }
}

/// [`caught`], for the work of a request of the session with this runner.
pub(crate) async fn caught_for<T>(
    runner: &Arc<Runner>,
    work: impl Future<Output = T>,
) -> Result<T, Panicked> {
    let mut work = pin!(work);
    caught(poll_fn(|cx| {
        let _works = Works::for_session_of(runner);
        work.as_mut().poll(cx)
    }))
    .await
}

thread_local! {
    /// Whether this thread is at a step that [`blocking`] gave it.
    static AT_A_STEP: Cell<bool> = const { Cell::new(false) };
}

/// [`reach_transfer::blocking`] for the steps of the host core. What becomes of one
/// that panicked is up to whoever waits for it, as for one that failed: the host
/// does not start, the transfer or the command fails, or the session ends, if it was
/// a record of the audit log.
pub(crate) fn blocking<T: Send + 'static>(
    step: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = io::Result<T>> + Send {
    struct AtAStep;
    impl Drop for AtAStep {
        fn drop(&mut self) {
            AT_A_STEP.set(false);
        }
    }
    reach_transfer::blocking(move || {
        AT_A_STEP.set(true);
        let _at_a_step = AtAStep;
        step()
    })
}

/// What a panic ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ends {
    /// One step of the host core on the disk. The host core treats it as one that
    /// failed.
    Step,
    /// The session: it was the task of a command, a transfer or a request for
    /// information. Everything the session started is killed already, and no command
    /// is started any more. The rest follows when the panic is caught.
    Session,
    /// The program: a part of it is missing, and nobody knows which.
    Program,
}

/// For a panic hook, before anything else it does: what the panic ends, with the
/// kill if that is the session. Unless it is the program, the hook has to return.
#[must_use]
pub fn what_this_panic_ends() -> Ends {
    // A thread that is ending works for nobody.
    if AT_A_STEP.try_with(Cell::get) == Ok(true) {
        return Ends::Step;
    }
    let runner = WORKS_FOR.try_with(|runner| runner.try_borrow().ok()?.clone());
    let Ok(Some(runner)) = runner else {
        return Ends::Program;
    };
    runner.kill_all();
    Ends::Session
}

/// Whether there was a panic that ends the session, and under what: `command 2`. That
/// is known only of the task of a request, if it had a record with no end yet and was
/// not lost. The first stays.
#[derive(Clone, Default)]
pub(crate) struct Failed(Arc<OnceLock<Option<String>>>);

impl Failed {
    pub(crate) fn set(&self, under: Option<String>) {
        let _ = self.0.set(under);
    }

    pub(crate) fn is_set(&self) -> bool {
        self.0.get().is_some()
    }

    pub(crate) fn under(&self) -> Option<&str> {
        self.0.get()?.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn work_that_panics_is_over_and_the_rest_goes_on() {
        assert_eq!(caught(async { 7 }).await, Ok(7));
        let late = async {
            tokio::task::yield_now().await;
            panic!("foreign text");
        };
        assert_eq!(caught::<()>(late).await, Err(Panicked));
    }

    /// Only while the work of a request is driven. A hook that took another panic
    /// for one of a session would let the program go on without a part of it.
    #[tokio::test]
    async fn only_the_work_of_a_request_ends_just_its_session() {
        let place = tempfile::tempdir().unwrap();
        let runner = Runner::in_directory(&place.path().join("files")).unwrap();
        let runner = Arc::new(runner);
        assert_eq!(what_this_panic_ends(), Ends::Program);
        let work = async {
            tokio::task::yield_now().await;
            assert_eq!(what_this_panic_ends(), Ends::Session);
            panic!("foreign text");
        };
        let mut ended = pin!(caught_for::<()>(&runner, work));
        let pending = poll_fn(|cx| std::task::Poll::Ready(ended.as_mut().poll(cx).is_pending()));
        assert!(pending.await);
        assert_eq!(what_this_panic_ends(), Ends::Program, "between two polls");
        assert_eq!(ended.await, Err(Panicked));
        assert_eq!(what_this_panic_ends(), Ends::Program, "after its panic");
    }

    /// A thread for steps does other work afterwards.
    #[test]
    fn only_a_step_of_the_host_core_ends_just_itself() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(blocking(what_this_panic_ends).await.unwrap(), Ends::Step);
            assert!(blocking(|| panic!("foreign text")).await.is_err());
            let other = reach_transfer::blocking(what_this_panic_ends);
            assert_eq!(other.await.unwrap(), Ends::Program);
        });
    }
}
