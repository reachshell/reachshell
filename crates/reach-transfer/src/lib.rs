//! The files of a transfer, for both sides of it: [`Incoming`] writes one file,
//! [`Outgoing`] reads one, and [`Credit`] counts how much of the content may be
//! on the way.
//!
//! This is the one implementation of the rule that a transfer writes only the
//! path it names, and that this path changes only when the whole content arrived
//! with the size and the hash the sender stated.
//!
//! Everything here blocks on the disk, so asynchronous callers use
//! [`blocking`]. A failure is one of the closed set
//! [`Failure`](reach_proto::transfer::Failure): neither a path nor a text of the
//! operating system is in it.
//!
//! [`windows`] and [`blocking`] have no part in that: they are what the host and
//! the helper core share besides.
//!
//! This crate logs nothing.
// Not `forbid`: the Windows platform module has to allow it for itself.
#![deny(unsafe_code)]

mod incoming;
mod outgoing;
mod platform;
mod stream;

use std::io;
use std::path::{Path, PathBuf};

use reach_proto::transfer::Failure;

pub use incoming::Incoming;
pub use outgoing::Outgoing;
pub use platform::for_windows as windows;
pub use stream::Credit;

/// What the fuzz targets reach (docs/engineering/testing.md).
#[doc(hidden)]
pub mod fuzzing {
    /// The integrity labels in an access list of Windows, as the system gives it out;
    /// `None` if it is malformed. On every system: no call is made.
    pub fn labels_in(list: &[u8]) -> Option<Vec<crate::windows::Label>> {
        crate::platform::labels_in(list).ok()
    }
}

/// The path that `named` means: itself if it is absolute, otherwise under
/// `base`. Nothing in it is expanded, and `..` stays as it is written.
///
/// On Windows `\file` means the root of the drive `base` is on. `C:file` is not
/// joined to `base` and comes back as it is: the system would take it from the
/// directory this process is in on that drive, so both [`Incoming::create`] and
/// [`Outgoing::open`] refuse it.
pub fn resolve(base: &Path, named: &str) -> PathBuf {
    base.join(named)
}

/// Runs a step that can wait for the disk on a thread for that, at once and not
/// only when the result is waited for. Needs a tokio runtime.
///
/// It is the one place that calls `spawn_blocking` for such a step: `clippy.toml`
/// refuses every way of tokio to it in the product, unless an `expect` there says why
/// nothing takes the error.
///
/// # Errors
///
/// The step did not end by itself: it panicked, or the runtime was over. The text
/// is always the same. The runtime's own error is taken only to be dropped, since
/// it quotes what the panic said, and that can be anything, a helper's text or a
/// secret among it.
pub fn blocking<T: Send + 'static>(
    step: impl FnOnce() -> T + Send + 'static,
) -> impl Future<Output = io::Result<T>> + Send {
    #[expect(clippy::disallowed_methods, reason = "its error goes no further")]
    let step = tokio::task::spawn_blocking(step);
    async move {
        let unfinished = |_| io::Error::other("a step on the disk did not finish");
        step.await.map_err(unfinished)
    }
}

/// What an error of the operating system is to the other side.
fn failure(error: &io::Error) -> Failure {
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Failure::NotFound,
        io::ErrorKind::AlreadyExists => Failure::Exists,
        io::ErrorKind::IsADirectory => Failure::IsADirectory,
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Failure::Denied,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Failure::NoSpace,
        _ => Failure::Io,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_step_that_panics_is_an_error_that_does_not_quote_it() {
        assert_eq!(blocking(|| 7).await.unwrap(), 7);
        let step = || panic!("a panic that quotes foreign-text-or-a-secret");
        let error = blocking::<()>(step).await.unwrap_err();
        assert_eq!(error.to_string(), "a step on the disk did not finish");
        assert!(!format!("{error:?}").contains("foreign-text"), "{error:?}");
    }

    /// A fuzz target that does not reach its parser finds nothing.
    #[test]
    fn the_entry_point_of_the_fuzz_target_reaches_the_parser() {
        let seed = include_bytes!("../../../fuzz/seeds/access_list/two_labels");
        let found = fuzzing::labels_in(seed).unwrap();
        let levels: Vec<u32> = found.iter().map(|label| label.level).collect();
        assert_eq!(levels, [12288, 8192]);
        assert!(fuzzing::labels_in(&seed[..seed.len() - 1]).is_none());
    }

    #[test]
    fn an_error_of_the_system_becomes_one_of_the_closed_set() {
        for (kind, expected) in [
            (io::ErrorKind::NotFound, Failure::NotFound),
            (io::ErrorKind::NotADirectory, Failure::NotFound),
            (io::ErrorKind::AlreadyExists, Failure::Exists),
            (io::ErrorKind::IsADirectory, Failure::IsADirectory),
            (io::ErrorKind::PermissionDenied, Failure::Denied),
            (io::ErrorKind::ReadOnlyFilesystem, Failure::Denied),
            (io::ErrorKind::StorageFull, Failure::NoSpace),
            (io::ErrorKind::QuotaExceeded, Failure::NoSpace),
            (io::ErrorKind::TimedOut, Failure::Io),
        ] {
            assert_eq!(failure(&kind.into()), expected, "{kind}");
        }
    }
}
