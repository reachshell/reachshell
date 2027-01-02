//! Where `reachshell` keeps its files. Each place can be set by an environment
//! variable; without it, it is the user's usual one.
//!
//! For root on Unix there is no usual one, and no variable: under `sudo`,
//! `HOME` and these variables may still be the caller's, and root would leave
//! directories of its own where that person says. Root's files are in
//! directories of the system. The one place it can be told is the host's
//! `--audit-dir`, which has to be root's alone all the way down.
//!
//! An elevated host on Windows is told its one place, that of its audit logs, by
//! `--audit-dir` alone too: a program of the same user without administrator rights
//! can set the variables of the next elevated one. A helper there reads them.

use std::io;
use std::path::PathBuf;

use reach_client::ipc::{IpcError, LocalSockets};
use reach_client::places::{usual_audit_dir, usual_device_key, usual_sockets};
use reach_host::{
    SystemDirectories, config_dir, is_elevated, prepare_chosen_directory, prepare_system_directory,
    state_dir, system_directories,
};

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
/// only from its command line. So does an elevated one on Windows, whose variables any
/// program of the user can have set; its own place is in the user's profile.
fn host_audit_source(
    root: Option<SystemDirectories>,
    elevated: bool,
    flag: Option<PathBuf>,
    env: Option<PathBuf>,
) -> Source {
    match (flag, root) {
        (Some(chosen), _) => Source::Chosen(chosen),
        (None, Some(system)) => Source::System(system.state.into()),
        (None, None) => env
            .filter(|_| !elevated)
            .map_or(Source::User, Source::Chosen),
    }
}

/// A place of a helper, which has no flags for them. `system` is the directory
/// of the system for it, if this process is root's.
fn helper_source(system: Option<&str>, env: Option<PathBuf>) -> Source {
    match (system, env) {
        (Some(system), _) => Source::System(system.into()),
        (None, Some(chosen)) => Source::Chosen(chosen),
        (None, None) => Source::User,
    }
}

fn ignored_note(root: bool, set: &[&str]) -> Option<String> {
    (root && !set.is_empty()).then(|| {
        let named = set.join(", ");
        format!(
            "run as root, this program does not read {named}: it uses directories of the system"
        )
    })
}

/// What to say once about variables that are set and not read.
pub(crate) fn not_read() -> Option<String> {
    let variables = [RUNTIME_DIR, DEVICE_KEY, AUDIT_DIR];
    let named: Vec<_> = variables
        .into_iter()
        .filter(|name| set(name).is_some())
        .collect();
    ignored_note(system_directories().is_some(), &named)
}

/// What root is told to use has to be its alone, with everything above it. The
/// directory itself is checked for every user by the host and helper cores.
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
        // Sockets in a directory that was named have their place for notes.
        // For the usual ones on Windows it is beside the device key, also if that was
        // named; on Unix the notes are with the sockets and this changes nothing.
        Source::User => match set(DEVICE_KEY) {
            Some(key) => {
                let sockets = usual_sockets(None)?;
                match key.parent() {
                    Some(beside) => sockets.notes_in(&beside.join("sessions")),
                    None => sockets,
                }
            }
            None => usual_sockets(config_dir().as_deref())?,
        },
    })
}

/// `reachshell/device_key` in the per-user configuration directory.
pub(crate) fn device_key() -> io::Result<PathBuf> {
    let system = system_directories().map(|system| system.state);
    match helper_source(system, set(DEVICE_KEY)) {
        Source::Chosen(path) => Ok(path),
        Source::System(state) => Ok(prepare_system_directory(&state, "keys")?.join("device_key")),
        Source::User => config_dir()
            .map(|dir| usual_device_key(&dir))
            .ok_or_else(unknown),
    }
}

fn audit_at(source: Source) -> io::Result<PathBuf> {
    match source {
        Source::Chosen(directory) => chosen(directory),
        Source::System(state) => prepare_system_directory(&state, "audit"),
        // `reachshell/audit` in the per-user state directory.
        Source::User => state_dir()
            .map(|dir| usual_audit_dir(&dir))
            .ok_or_else(unknown),
    }
}

/// Where a helper's audit logs go.
pub(crate) fn audit_dir() -> io::Result<PathBuf> {
    let system = system_directories().map(|system| system.state);
    audit_at(helper_source(system, set(AUDIT_DIR)))
}

/// Whether a host says where its log is: that is not where this person would look for
/// it. `named` is whether its command line names the directory.
pub(crate) fn host_says_where(named: bool) -> bool {
    let root = system_directories().is_some();
    says_where(root, is_elevated(), named, set(AUDIT_DIR).is_some())
}

fn says_where(root: bool, elevated: bool, named: bool, is_set: bool) -> bool {
    root || (elevated && !named && is_set)
}

/// Where a host's audit logs go; `flag` is what its command line names.
pub(crate) fn host_audit_dir(flag: Option<PathBuf>) -> io::Result<PathBuf> {
    audit_at(host_audit_source(
        system_directories(),
        is_elevated(),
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
            host_audit_source(Some(SYSTEM), true, None, env.clone()),
            Source::System(PathBuf::from("/system/state"))
        );
        assert_eq!(
            host_audit_source(Some(SYSTEM), true, dir("/srv/logs"), env.clone()),
            Source::Chosen(PathBuf::from("/srv/logs"))
        );
        assert_eq!(
            host_audit_source(None, false, None, env.clone()),
            Source::Chosen(PathBuf::from("/home/anna/audit"))
        );
        assert_eq!(
            host_audit_source(None, false, dir("/srv/logs"), env),
            Source::Chosen(PathBuf::from("/srv/logs"))
        );
        assert_eq!(host_audit_source(None, false, None, None), Source::User);
    }

    /// Windows: a program without administrator rights can have set the variable for
    /// the next elevated program of its user, and would choose where the log goes.
    #[test]
    fn an_elevated_host_takes_no_place_from_the_environment() {
        let env = dir("/planted/audit");
        let of = |flag| host_audit_source(None, true, flag, env.clone());
        assert_eq!(of(None), Source::User);
        assert_eq!(
            of(dir("/srv/logs")),
            Source::Chosen(PathBuf::from("/srv/logs"))
        );
    }

    #[test]
    fn a_host_says_where_its_log_is_if_it_passed_over_the_variable() {
        // Root, whatever was asked for: nobody would look there.
        for (named, is_set) in [(false, false), (false, true), (true, true)] {
            assert!(says_where(true, true, named, is_set));
        }
        assert!(says_where(false, true, false, true));
        for (elevated, named, is_set) in [
            (true, false, false),
            (true, true, true),
            (false, false, true),
        ] {
            assert!(!says_where(false, elevated, named, is_set));
        }
    }

    /// A helper has no flags for its places, and `sudo -E` keeps the caller's
    /// variables: root takes none of them.
    #[test]
    fn roots_helper_takes_no_place_from_the_environment() {
        for env in [None, dir("/home/anna/key")] {
            assert_eq!(
                helper_source(Some(SYSTEM.state), env),
                Source::System(PathBuf::from("/system/state"))
            );
        }
        assert_eq!(
            helper_source(None, dir("/srv/key")),
            Source::Chosen(PathBuf::from("/srv/key"))
        );
        assert_eq!(helper_source(None, None), Source::User);
    }

    #[test]
    fn root_says_which_variables_it_does_not_read() {
        assert_eq!(ignored_note(false, &["REACHSHELL_AUDIT_DIR"]), None);
        assert_eq!(ignored_note(true, &[]), None);
        let said =
            ignored_note(true, &["REACHSHELL_AUDIT_DIR", "REACHSHELL_DEVICE_KEY"]).expect("a note");
        assert!(
            said.contains("REACHSHELL_AUDIT_DIR, REACHSHELL_DEVICE_KEY"),
            "{said}"
        );
        assert!(!said.contains('\n'));
    }
}
