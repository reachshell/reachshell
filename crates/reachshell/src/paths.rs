//! Where `reachshell` keeps its files. Each place can be set by an environment
//! variable; without it, it is the user's usual one.

use std::io;
use std::path::PathBuf;

use reach_client::ipc::{IpcError, LocalSockets};

use crate::platform;

/// The directory of the local sockets (on Windows: tells their pipe names
/// apart).
const RUNTIME_DIR: &str = "REACHSHELL_RUNTIME_DIR";
/// The file of the device key.
const DEVICE_KEY: &str = "REACHSHELL_DEVICE_KEY";
/// The directory of the audit logs.
pub(crate) const AUDIT_DIR: &str = "REACHSHELL_AUDIT_DIR";

fn set(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn unknown() -> io::Error {
    io::Error::other("the system does not say where the home directory is")
}

/// The local sockets of the session processes.
pub(crate) fn sockets() -> Result<LocalSockets, IpcError> {
    match set(RUNTIME_DIR) {
        Some(dir) => Ok(LocalSockets::at(&dir)),
        None => LocalSockets::user(),
    }
}

/// `reachshell/device_key` in the per-user configuration directory.
pub(crate) fn device_key() -> io::Result<PathBuf> {
    match set(DEVICE_KEY) {
        Some(path) => Ok(path),
        None => platform::config_dir()
            .map(|dir| dir.join("reachshell").join("device_key"))
            .ok_or_else(unknown),
    }
}

/// `reachshell/audit` in the per-user state directory.
pub(crate) fn audit_dir() -> io::Result<PathBuf> {
    match set(AUDIT_DIR) {
        Some(dir) => Ok(dir),
        None => platform::state_dir()
            .map(|dir| dir.join("reachshell").join("audit"))
            .ok_or_else(unknown),
    }
}
