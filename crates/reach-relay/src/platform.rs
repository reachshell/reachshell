//! What differs between operating systems.

use std::io;

/// "Protocol not available": the system does not know the option of a socket.
/// The standard library has no kind of its own for it.
#[cfg(any(target_os = "linux", target_os = "android"))]
const NO_SUCH_OPTION: &[i32] = &[92];
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
const NO_SUCH_OPTION: &[i32] = &[42];
/// `WSAENOPROTOOPT`, and `WSAEOPNOTSUPP`, which has no kind either.
#[cfg(windows)]
const NO_SUCH_OPTION: &[i32] = &[10042, 10045];

/// Whether setting an option of a socket failed because this system does not
/// have it, rather than because of the connection.
pub(crate) fn is_no_such_option(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported
        || error
            .raw_os_error()
            .is_some_and(|code| NO_SUCH_OPTION.contains(&code))
}
