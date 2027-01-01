//! Where a helper's files and sockets usually are. The programs say which the
//! directories of this user are, and whether another place was named.

use std::path::{Path, PathBuf};

use crate::ipc::{IpcError, LocalSockets};

/// The usual places of one user, as [`usual_places`] gives them.
#[derive(Clone, Debug)]
pub struct Places {
    /// The file of the device key.
    pub device_key: PathBuf,
    /// The directory of the audit logs.
    pub audit_dir: PathBuf,
    /// The local sockets of the session processes, with their notes.
    pub sockets: LocalSockets,
}

/// `reachshell/device_key` in the per-user configuration directory.
pub fn usual_device_key(config_dir: &Path) -> PathBuf {
    config_dir.join("reachshell").join("device_key")
}

/// `reachshell/audit` in the per-user state directory.
pub fn usual_audit_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("reachshell").join("audit")
}

/// The local sockets of this user. On Windows, where named pipes are in no
/// directory, the notes of ended sessions go to `sessions`, beside the device key;
/// without a configuration directory none is kept there. On Unix they are with
/// the sockets.
///
/// # Errors
///
/// As [`LocalSockets::user`].
pub fn usual_sockets(config_dir: Option<&Path>) -> Result<LocalSockets, IpcError> {
    let sockets = LocalSockets::user()?;
    Ok(match config_dir {
        Some(directory) => {
            sockets.notes_in(&usual_device_key(directory).with_file_name("sessions"))
        }
        None => sockets,
    })
}

/// The three together.
///
/// # Errors
///
/// As [`usual_sockets`].
pub fn usual_places(config_dir: &Path, state_dir: &Path) -> Result<Places, IpcError> {
    Ok(Places {
        device_key: usual_device_key(config_dir),
        audit_dir: usual_audit_dir(state_dir),
        sockets: usual_sockets(Some(config_dir))?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_usual_places_are_those_the_command_line_program_uses() {
        let directory = tempfile::tempdir().unwrap();
        let (config, state) = (directory.path().join("c"), directory.path().join("s"));
        let places = usual_places(&config, &state).unwrap();
        let ours = config.join("reachshell");
        assert_eq!(places.device_key, ours.join("device_key"));
        assert_eq!(places.audit_dir, state.join("reachshell").join("audit"));
        assert_eq!(places.device_key, usual_device_key(&config));
        assert_eq!(places.audit_dir, usual_audit_dir(&state));

        // Elsewhere a note would go to this user's real directory.
        #[cfg(windows)]
        {
            let lost = crate::ipc::frame::ErrorKind::Lost;
            places.sockets.leave_note("usual", lost, "why").unwrap();
            assert!(ours.join("sessions").join("usual.ended").is_file());
        }
    }
}
