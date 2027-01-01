//! What is done about a panic in the host program (the threat model says what each
//! role does, "What a panic does").
//!
//! One in the task of a command, a transfer or a request for information is caught
//! there and ends the session, like a disconnect: it is known what is missing, and
//! what the session owes the log, the person and the helper can still be done. The
//! hook of the program kills first, through [`ends_its_session`], since everything
//! after that takes a moment.

use std::cell::RefCell;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;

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

/// For a panic hook, before anything else it does: whether the panic ends a
/// session, and not the program. That is so for the task of a command, a transfer
/// or a request for information. Everything that session started is killed then,
/// and nothing is started any more; the rest follows when the panic is caught, so
/// the hook has to return.
#[must_use]
pub fn ends_its_session() -> bool {
    // No runner can be had from a thread that is ending, which works for none.
    let runner = WORKS_FOR.try_with(|runner| runner.try_borrow().ok()?.clone());
    let Ok(Some(runner)) = runner else {
        return false;
    };
    runner.kill_all();
    true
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
        assert!(!ends_its_session());
        let work = async {
            tokio::task::yield_now().await;
            assert!(ends_its_session());
            panic!("foreign text");
        };
        let mut ended = pin!(caught_for::<()>(&runner, work));
        let pending = poll_fn(|cx| std::task::Poll::Ready(ended.as_mut().poll(cx).is_pending()));
        assert!(pending.await);
        assert!(!ends_its_session(), "said between two steps of it");
        assert_eq!(ended.await, Err(Panicked));
        assert!(!ends_its_session(), "said after its panic");
    }
}
