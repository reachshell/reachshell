//! Unix: private directories, and the directories root uses instead of those in
//! a home.
//!
//! Under `sudo`, `HOME` and the `XDG_` variables may still be those of the person
//! who called it, in which that person can rename, replace and read along. So
//! what root keeps is in directories of the system, whatever the environment
//! says, and a directory it is told to use has to be root's alone.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

use super::SystemDirectories;

/// What root keeps.
const STATE_DIR: &str = if cfg!(target_os = "linux") {
    "/var/lib/reachshell"
} else {
    // Not `/var/db`: `/var` is a link there, and a path of root's has none.
    "/private/var/db/reachshell"
};

/// What root needs only while it runs.
const RUN_DIR: &str = if cfg!(target_os = "linux") {
    "/run/reachshell"
} else {
    "/private/var/db/reachshell"
};

/// Creates the directory, and any parent that is missing, for its owner only.
/// One that exists is left as it is.
fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

fn effective_user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The directories of the system for this process, if it runs as root.
pub fn system_directories() -> Option<SystemDirectories> {
    (effective_user() == 0).then_some(SystemDirectories {
        state: STATE_DIR,
        run: RUN_DIR,
    })
}

fn home() -> Option<PathBuf> {
    std::env::home_dir().filter(|home| home.is_absolute())
}

fn absolute(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

/// The directory in which this user's programs keep their settings, for one that
/// does not run as root (see [`system_directories`]): `$XDG_CONFIG_HOME` or
/// `~/.config`, on macOS `~/Library/Application Support`. None if the system
/// does not say where the home directory is.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return home().map(|home| home.join("Library/Application Support"));
    }
    absolute("XDG_CONFIG_HOME").or_else(|| home().map(|home| home.join(".config")))
}

/// The directory in which this user's programs keep what they have recorded:
/// `$XDG_STATE_HOME` or `~/.local/state`, the same place under which the local
/// sockets are without `XDG_RUNTIME_DIR`. None and root as with [`config_dir`].
pub fn state_dir() -> Option<PathBuf> {
    absolute("XDG_STATE_HOME").or_else(|| home().map(|home| home.join(".local/state")))
}

/// Why a directory, as `lstat` describes it, is not one of `euid`'s own that
/// others have no more access to than `open` allows.
///
/// An access list shows here on Linux: its mask, the most it gives anyone but the
/// owner and the others, stands in place of the group's bits. On macOS a list is
/// beside the mode and is not seen; giving one takes the owner of the directory.
///
/// `open_directory` in the Unix module of `reach-audit` says the same of the
/// directory of the audit logs, about a link, a type and an owner in the same
/// words: change both.
fn refusal(
    is_link: bool,
    is_dir: bool,
    owner: u32,
    mode: u32,
    euid: u32,
    open: u32,
) -> Option<String> {
    if is_link {
        Some("it is a link".to_owned())
    } else if !is_dir {
        Some("it is not a directory".to_owned())
    } else if owner != euid {
        Some(format!(
            "it belongs to user {owner}, and this program runs as user {euid}"
        ))
    } else if mode & 0o077 & !open != 0 {
        Some(format!(
            "others have access to it (mode {:o})",
            mode & 0o777
        ))
    } else {
        None
    }
}

fn unusable(directory: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {why}", directory.display()))
}

/// Creates `directory` for `euid` alone if it is missing, and fails unless it is
/// its own, no link, and open to others no further than `open` allows.
fn own_directory(directory: &Path, euid: u32, open: u32) -> io::Result<()> {
    // Without a trailing separator, which would make a look at a link a look at
    // where it leads.
    let directory: PathBuf = directory.components().collect();
    // What is there already is judged by the check, not by this.
    let created = create_private_dir(&directory);
    let found = match fs::symlink_metadata(&directory) {
        Ok(found) => found,
        Err(error) => return Err(unusable(&directory, created.err().unwrap_or(error))),
    };
    let refused = refusal(
        found.is_symlink(),
        found.is_dir(),
        found.uid(),
        found.mode(),
        euid,
        open,
    );
    match refused {
        Some(why) => Err(unusable(&directory, why)),
        None => Ok(()),
    }
}

/// Creates the directory if need be. Fails unless it is this user's, not a link,
/// and closed to group and others.
pub(crate) fn private_directory(directory: &Path) -> io::Result<()> {
    own_directory(directory, effective_user(), 0)
}

/// Fails unless `directory` and everything above it, from `assumed` down, is a
/// directory of `trusted` that nobody else can write in, and no link: whoever
/// could write in one of them, or aim a link, would decide what the path names.
/// Nothing is resolved. With `create`, what is missing is made, for `trusted`
/// alone, below what has passed. The error names the component.
fn trusted_path(assumed: &Path, directory: &Path, trusted: u32, create: bool) -> io::Result<()> {
    let judge = |at: &Path| {
        let found = fs::symlink_metadata(at).map_err(|error| unusable(at, error))?;
        let refused = refusal(
            found.is_symlink(),
            found.is_dir(),
            found.uid(),
            found.mode(),
            trusted,
            // Others may read and search; writing is what counts.
            0o055,
        );
        refused.map_or(Ok(()), |why| Err(unusable(at, why)))
    };
    let below = directory
        .strip_prefix(assumed)
        .map_err(|error| unusable(directory, error))?;
    let mut at = assumed.to_owned();
    judge(&at)?;
    for component in below.components() {
        match component {
            Component::Normal(name) => at.push(name),
            _ => return Err(unusable(&at.join(component), "it leads back up the path")),
        }
        let missing =
            fs::symlink_metadata(&at).is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
        if create && missing {
            match DirBuilder::new().mode(0o700).create(&at) {
                // One that another host made meanwhile is judged below like any
                // other. No test: it takes another process between the look and
                // this call, and nothing that stays is seen by only one of them.
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                    return Err(unusable(&at, error));
                }
                _ => {}
            }
        }
        judge(&at)?;
    }
    Ok(())
}

fn below(assumed: &Path, base: &Path, name: &str, euid: u32) -> io::Result<PathBuf> {
    // What is above is the system's to make.
    trusted_path(assumed, base.parent().unwrap_or(base), euid, false)?;
    own_directory(base, euid, 0)?;
    let directory = base.join(name);
    own_directory(&directory, euid, 0)?;
    Ok(directory)
}

/// The directory `name` in the directory of the system `base`, both created if
/// need be and checked: root's alone, on a path only root can write.
///
/// # Errors
///
/// Names the directory and the reason.
pub fn prepare_system_directory(base: &Path, name: &str) -> io::Result<PathBuf> {
    below(Path::new("/"), base, name, effective_user())
}

/// Checks a directory that root was told to use, creating it if it is missing:
/// it and every component above it is root's, no other user can write in one,
/// and none is a link.
///
/// # Errors
///
/// Names the component and the reason.
pub fn prepare_chosen_directory(directory: &Path) -> io::Result<()> {
    // Not resolved: a link stays one, to be refused. The system gives the
    // working directory without any.
    let directory = if directory.is_absolute() {
        directory.to_owned()
    } else {
        std::env::current_dir()
            .map_err(|error| unusable(directory, error))?
            .join(directory)
    };
    trusted_path(Path::new("/"), &directory, effective_user(), true)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const ROOT: u32 = 0;
    const PERSON: u32 = 1000;

    fn mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("its mode");
    }

    /// The tests stand in for root: what is theirs counts as root's would.
    fn me() -> u32 {
        effective_user()
    }

    #[test]
    fn roots_directories_are_those_of_the_system() {
        let (state, run) = if cfg!(target_os = "linux") {
            ("/var/lib/reachshell", "/run/reachshell")
        } else {
            ("/private/var/db/reachshell", "/private/var/db/reachshell")
        };
        assert_eq!((STATE_DIR, RUN_DIR), (state, run));
    }

    /// A directory, by what `lstat` says of it.
    #[test]
    fn only_a_private_directory_of_this_user_is_used() {
        let said = |is_link, is_dir, owner, mode| refusal(is_link, is_dir, owner, mode, PERSON, 0);
        assert_eq!(said(false, true, PERSON, 0o700), None);
        for (refused, says) in [
            (said(true, false, PERSON, 0o777), "is a link"),
            (said(false, false, PERSON, 0o600), "is not a directory"),
            (said(false, true, ROOT, 0o700), "belongs to user 0"),
            (said(false, true, PERSON, 0o750), "others have access"),
        ] {
            let refused = refused.expect(says);
            assert!(refused.contains(says), "{refused}");
        }
    }

    /// Says why `directory` is refused below `assumed`, with `trusted` in root's
    /// place.
    fn refused(assumed: &Path, directory: &Path, trusted: u32) -> String {
        trusted_path(assumed, directory, trusted, true)
            .expect_err("refused")
            .to_string()
    }

    #[test]
    fn a_chosen_directory_is_made_and_may_be_read_by_others() {
        let temp = tempfile::tempdir().expect("a directory");
        let chosen = temp.path().join("srv/reach/logs");
        for _ in 0..2 {
            trusted_path(temp.path(), &chosen, me(), true).expect("usable");
            let found = fs::metadata(&chosen).expect("it is there");
            assert_eq!(found.mode() & 0o022, 0);
        }
        mode(&chosen, 0o755);
        trusted_path(temp.path(), &chosen, me(), true).expect("readable by others");
    }

    /// Whoever can write anywhere above it can put something else in its place.
    #[test]
    fn every_component_of_a_chosen_path_counts() {
        let temp = tempfile::tempdir().expect("a directory");
        let top = temp.path();
        let chosen = top.join("srv/reach/logs");
        trusted_path(top, &chosen, me(), true).expect("made");
        for component in [top, &top.join("srv"), &top.join("srv/reach"), &chosen] {
            for writable in [0o720, 0o702, 0o1777] {
                mode(component, writable);
                let said = refused(top, &chosen, me());
                let named = format!("{}: ", component.display());
                assert!(said.starts_with(&named), "{said}");
                assert!(said.contains("others have access"), "{said}");
                mode(component, 0o700);
            }
        }
        let said = refused(top, &chosen, me() + 1);
        assert!(said.contains("belongs to user"), "{said}");
    }

    #[test]
    fn no_component_of_a_chosen_path_is_a_link_or_a_file_or_a_way_back() {
        let temp = tempfile::tempdir().expect("a directory");
        let top = temp.path();
        create_private_dir(&top.join("real")).expect("made");
        std::os::unix::fs::symlink(top.join("real"), top.join("way")).expect("a link");
        fs::write(top.join("file"), "").expect("a file");
        for (path, names, says) in [
            ("way/planted", "way", "is a link"),
            ("way", "way", "is a link"),
            ("way/", "way", "is a link"),
            ("file/logs", "file", "is not a directory"),
            ("real/../logs", "real/..", "leads back"),
        ] {
            let said = refused(top, &top.join(path), me());
            let named = format!("{}: ", top.join(names).display());
            assert!(said.starts_with(&named) && said.contains(says), "{said}");
        }
        assert!(!top.join("real/planted").exists());
        assert!(!top.join("logs").exists());
    }

    /// Nothing is made below what is refused.
    #[test]
    fn nothing_is_made_below_a_component_that_is_refused() {
        let temp = tempfile::tempdir().expect("a directory");
        let open = temp.path().join("open");
        create_private_dir(&open).expect("made");
        mode(&open, 0o777);
        refused(temp.path(), &open.join("a/b"), me());
        assert!(!open.join("a").exists());
    }

    /// The walk starts at the root of the file system, which these tests do not
    /// own: unless they run as root, that is where they are turned back.
    #[test]
    fn roots_paths_are_walked_from_the_root_of_the_file_system() {
        if me() == ROOT {
            return;
        }
        let temp = tempfile::tempdir().expect("a directory");
        for said in [
            prepare_chosen_directory(&temp.path().join("logs")).map(|()| String::new()),
            prepare_chosen_directory(Path::new("logs")).map(|()| String::new()),
            prepare_system_directory(&temp.path().join("x"), "audit")
                .map(|made| made.display().to_string()),
        ] {
            let said = said.expect_err("not root's").to_string();
            assert!(said.starts_with("/: it belongs to user 0"), "{said}");
        }
    }

    #[test]
    fn a_directory_of_the_system_is_made_private_below_a_path_that_is_checked() {
        let temp = tempfile::tempdir().expect("a directory");
        let top = temp.path();
        let above = top.join("var/lib");
        let base = above.join("reachshell");
        // What the system should have is not made here.
        assert!(below(top, &base, "audit", me()).is_err());
        assert!(!top.join("var").exists());
        create_private_dir(&above).expect("made");
        let made = below(top, &base, "audit", me()).expect("made");
        assert_eq!(made, base.join("audit"));
        for directory in [&base, &made] {
            let found = fs::metadata(directory).expect("it is there");
            assert_eq!(found.mode() & 0o777, 0o700);
        }
        for open in [top, &top.join("var"), &above, &base, &made] {
            mode(open, 0o720);
            let said = below(top, &base, "audit", me())
                .expect_err("open to the group")
                .to_string();
            assert!(said.starts_with(&format!("{}: ", open.display())), "{said}");
            mode(open, 0o700);
        }
        // Those of root's own are for it alone.
        mode(&base, 0o755);
        assert!(below(top, &base, "audit", me()).is_err());
    }

    /// The reason is the one of the system, and not only that nothing is there.
    #[test]
    fn a_directory_that_cannot_be_made_is_refused_with_the_reason() {
        // Root makes one wherever it likes.
        if me() == ROOT {
            return;
        }
        let temp = tempfile::tempdir().expect("a directory");
        mode(temp.path(), 0o500);
        let said = refused(temp.path(), &temp.path().join("logs"), me());
        mode(temp.path(), 0o700);
        let denied = io::Error::from(rustix::io::Errno::ACCESS).to_string();
        assert!(said.ends_with(&denied), "{said}");
    }
}
