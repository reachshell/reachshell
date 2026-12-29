//! What differs between operating systems.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    Listener, Place, create_private_dir, machine_name, open_own_file, open_to_others, user_name,
};

/// Whether a named pipe owned by `owner` was made by somebody the process of
/// `user` may trust: that user and nobody else. A session process names the user
/// as the owner of its pipe also where the system would make it the
/// Administrators group, so an elevated process needs no exception.
#[cfg(any(windows, test))]
fn pipe_owner_is_trusted(owner: &str, user: &str) -> bool {
    owner == user
}

#[cfg(windows)]
// The one module with `unsafe`: the owner of a pipe and the closing of one have
// no safe route.
#[allow(unsafe_code)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    Listener, Place, create_private_dir, machine_name, open_own_file, open_to_others, user_name,
};

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "S-1-5-21-1-2-3-1001";
    const OTHER: &str = "S-1-5-21-1-2-3-1002";
    const ADMINISTRATORS: &str = "S-1-5-32-544";

    #[test]
    fn a_pipe_is_trusted_by_its_owner() {
        for (owner, trusted) in [
            (USER, true),
            (OTHER, false),
            // What an elevated process creates belongs to this group if nobody
            // says otherwise; a session process does.
            (ADMINISTRATORS, false),
            ("", false),
        ] {
            assert_eq!(pipe_owner_is_trusted(owner, USER), trusted, "{owner}");
        }
    }
}
