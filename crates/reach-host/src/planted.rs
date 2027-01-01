//! A panic that a test plants in the task of one command, transfer or request
//! for information, to see what the session makes of it.
//!
//! Only a build with debug assertions has anything here: in a release there is no
//! way to plant one, and the places do nothing.

/// Where in the task of a request the panic comes.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanicAt {
    /// Before the request is in the audit log.
    Begin,
    /// Once a command has written something, or a transfer has moved a block of
    /// its file.
    Work,
    /// In a step on the disk of a push, on the thread of that step.
    Disk,
    /// Outside of what looks after the request, so that only the task is lost.
    Outside,
}

/// The panic that is planted in the next request of one host, if there is one.
#[derive(Clone, Default)]
pub(crate) struct Planted {
    #[cfg(debug_assertions)]
    at: std::sync::Arc<std::sync::Mutex<Option<PanicAt>>>,
}

impl Planted {
    /// Panics once the next request comes to this place.
    #[cfg(debug_assertions)]
    pub(crate) fn plant(&self, at: PanicAt) {
        *self.at.lock().unwrap_or_else(|held| held.into_inner()) = Some(at);
    }

    /// Goes off if a panic is planted here.
    #[cfg(debug_assertions)]
    #[allow(clippy::panic)] // What it is for.
    pub(crate) fn here(&self, at: PanicAt) {
        let goes_off = {
            let mut planted = self.at.lock().unwrap_or_else(|held| held.into_inner());
            planted.take_if(|planted| *planted == at).is_some()
        };
        if goes_off {
            panic!("a planted panic that quotes foreign-text-or-a-secret");
        }
    }

    #[cfg(not(debug_assertions))]
    #[allow(clippy::unused_self)]
    pub(crate) fn here(&self, _: PanicAt) {}
}
