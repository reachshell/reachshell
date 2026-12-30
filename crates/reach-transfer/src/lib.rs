//! The files of a transfer, for both sides of it: [`Incoming`] writes one file,
//! [`Outgoing`] reads one, and [`Credit`] counts how much of the content may be
//! on the way.
//!
//! This is the one implementation of the rule that a transfer writes only the
//! path it names, and that this path changes only when the whole content arrived
//! with the size and the hash the sender stated.
//!
//! Everything here blocks on the disk, so asynchronous callers use
//! `spawn_blocking`. A failure is one of the closed set
//! [`Failure`](reach_proto::transfer::Failure): neither a path nor a text of the
//! operating system is in it.
//!
//! [`windows`] has no part in that: it is the code for Windows that the host and
//! the helper core share.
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
