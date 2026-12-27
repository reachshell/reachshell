//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::keep_standard_handles_private;
#[cfg(unix)]
pub(crate) use unix::{
    Listener, Place, create_private_dir, machine_name, open_to_others, user_name,
};

/// The Administrators group, which owns what an elevated process creates if
/// the system is set up so.
#[cfg(any(windows, test))]
const ADMINISTRATORS_SID: &str = "S-1-5-32-544";

/// Whether a named pipe owned by `owner` was made by somebody the process of
/// `user` may trust: that user, or for an elevated process the Administrators,
/// who can act as it anyway.
#[cfg(any(windows, test))]
fn pipe_owner_is_trusted(owner: &str, user: &str, elevated: bool) -> bool {
    owner == user || (elevated && owner == ADMINISTRATORS_SID)
}

#[cfg(windows)]
// The one module with `unsafe`: the owner of a pipe, the closing of one and
// keeping the standard handles from a child have no safe route.
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub use windows::keep_standard_handles_private;
#[cfg(windows)]
pub(crate) use windows::{
    Listener, Place, create_private_dir, machine_name, open_to_others, user_name,
};

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";
    const ADMINISTRATORS: &str = "S-1-5-32-544";

    #[test]
    fn a_pipe_is_trusted_by_its_owner() {
        for (owner, elevated, trusted) in [
            (USER, false, true),
            (USER, true, true),
            (OTHER, false, false),
            (OTHER, true, false),
            (ADMINISTRATORS, false, false),
            (ADMINISTRATORS, true, true),
            ("", false, false),
            ("", true, false),
        ] {
            assert_eq!(
                pipe_owner_is_trusted(owner, USER, elevated),
                trusted,
                "{owner} {elevated}"
            );
        }
    }
}
