//! Where `reachshell` keeps its files. Each place can be set by an environment
//! variable; without it, it is the user's usual one.
//!
//! For root on Unix there is no usual one: under `sudo`, `HOME` may still be the
//! caller's, and root would leave directories of its own in it. Root's files are
//! in directories of the system, and a place it is told to use has to be its
//! alone.

use std::io;
use std::path::{Path, PathBuf};

use reach_client::ipc::{IpcError, LocalSockets};
use reach_host::{
    SystemDirectories, prepare_chosen_directory, prepare_system_directory, system_directories,
};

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

/// Where a directory or file comes from.
#[derive(Debug, PartialEq)]
enum Source {
    /// Named to this program.
    Chosen(PathBuf),
    /// A directory of the system, for root.
    System(PathBuf),
    /// The usual place of this user.
    User,
}

/// The audit directory of a host: root's takes no place from the environment,
/// only from its command line.
fn host_audit_source(
    root: Option<SystemDirectories>,
    flag: Option<PathBuf>,
    env: Option<PathBuf>,
) -> Source {
    match (flag, root) {
        (Some(chosen), _) => Source::Chosen(chosen),
        (None, Some(system)) => Source::System(system.state.into()),
        (None, None) => env.map_or(Source::User, Source::Chosen),
    }
}

/// A place of a helper, which has no flags for them. `system` is the directory
/// of the system for it, if this process is root's.
fn helper_source(system: Option<&str>, env: Option<PathBuf>) -> Source {
    match (env, system) {
        (Some(chosen), _) => Source::Chosen(chosen),
        (None, Some(system)) => Source::System(system.into()),
        (None, None) => Source::User,
    }
}

/// What root is told to use has to be its alone. Others are not checked here.
fn chosen(directory: PathBuf) -> io::Result<PathBuf> {
    if system_directories().is_some() {
        prepare_chosen_directory(&directory)?;
    }
    Ok(directory)
}

/// The local sockets of the session processes.
pub(crate) fn sockets() -> Result<LocalSockets, IpcError> {
    let system = system_directories().map(|system| system.run);
    Ok(match helper_source(system, set(RUNTIME_DIR)) {
        // Checked like the usual one before it is used.
        Source::Chosen(directory) => LocalSockets::at(&directory),
        Source::System(run) => LocalSockets::at(&prepare_system_directory(&run, "sessions")?),
        Source::User => LocalSockets::user()?,
    })
}

/// `reachshell/device_key` in the per-user configuration directory.
pub(crate) fn device_key() -> io::Result<PathBuf> {
    let system = system_directories().map(|system| system.state);
    match helper_source(system, set(DEVICE_KEY)) {
        Source::Chosen(path) => {
            let directory = path.parent().filter(|dir| !dir.as_os_str().is_empty());
            chosen(directory.unwrap_or(Path::new(".")).to_owned())?;
            Ok(path)
        }
        Source::System(state) => Ok(prepare_system_directory(&state, "keys")?.join("device_key")),
        Source::User => platform::config_dir()
            .map(|dir| dir.join("reachshell").join("device_key"))
            .ok_or_else(unknown),
    }
}

fn audit_at(source: Source) -> io::Result<PathBuf> {
    match source {
        Source::Chosen(directory) => chosen(directory),
        Source::System(state) => prepare_system_directory(&state, "audit"),
        // `reachshell/audit` in the per-user state directory.
        Source::User => platform::state_dir()
            .map(|dir| dir.join("reachshell").join("audit"))
            .ok_or_else(unknown),
    }
}

/// Where a helper's audit logs go.
pub(crate) fn audit_dir() -> io::Result<PathBuf> {
    let system = system_directories().map(|system| system.state);
    audit_at(helper_source(system, set(AUDIT_DIR)))
}

/// Where a host's audit logs go; `flag` is what its command line names.
pub(crate) fn host_audit_dir(flag: Option<PathBuf>) -> io::Result<PathBuf> {
    audit_at(host_audit_source(
        system_directories(),
        flag,
        set(AUDIT_DIR),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: SystemDirectories = SystemDirectories {
        state: "/system/state",
        run: "/system/run",
    };

    fn dir(path: &str) -> Option<PathBuf> {
        Some(PathBuf::from(path))
    }

    /// Under `sudo` the environment may be the caller's: root's host takes its
    /// audit directory from its command line or from the system.
    #[test]
    fn roots_host_takes_no_place_from_the_environment() {
        let env = dir("/home/anna/audit");
        assert_eq!(
            host_audit_source(Some(SYSTEM), None, env.clone()),
            Source::System(PathBuf::from("/system/state"))
        );
        assert_eq!(
            host_audit_source(Some(SYSTEM), dir("/srv/logs"), env.clone()),
            Source::Chosen(PathBuf::from("/srv/logs"))
        );
        assert_eq!(
            host_audit_source(None, None, env.clone()),
            Source::Chosen(PathBuf::from("/home/anna/audit"))
        );
        assert_eq!(
            host_audit_source(None, dir("/srv/logs"), env),
            Source::Chosen(PathBuf::from("/srv/logs"))
        );
        assert_eq!(host_audit_source(None, None, None), Source::User);
    }

    /// A helper has no flags: what is named to reachshell itself counts for root
    /// too, and the home does not.
    #[test]
    fn roots_helper_takes_only_what_is_named_to_reachshell() {
        assert_eq!(
            helper_source(Some(SYSTEM.state), None),
            Source::System(PathBuf::from("/system/state"))
        );
        assert_eq!(
            helper_source(Some(SYSTEM.state), dir("/srv/key")),
            Source::Chosen(PathBuf::from("/srv/key"))
        );
        assert_eq!(helper_source(None, None), Source::User);
    }
}
