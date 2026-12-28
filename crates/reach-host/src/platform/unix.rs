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
use std::path::{Path, PathBuf};

use super::SystemDirectories;

/// What root keeps.
const STATE_DIR: &str = if cfg!(target_os = "linux") {
    "/var/lib/reachshell"
} else {
    "/var/db/reachshell"
};

/// What root needs only while it runs.
const RUN_DIR: &str = if cfg!(target_os = "linux") {
    "/run/reachshell"
} else {
    "/var/db/reachshell"
};

/// Creates the directory, and any parent that is missing, for its owner only.
/// One that exists is left as it is.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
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

/// Why a directory, as `lstat` describes it, is not one of `euid`'s own that
/// others have no more access to than `open` allows.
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

/// Why the directory above one of root's is not one in which only `trusted`,
/// which is root, can write.
fn refusal_above(owner: u32, mode: u32, trusted: u32) -> Option<String> {
    (owner != trusted || mode & 0o022 != 0).then(|| {
        format!(
            "others than root can write in the directory above (user {owner}, mode {:o})",
            mode & 0o777
        )
    })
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

fn below(base: &Path, name: &str, euid: u32) -> io::Result<PathBuf> {
    let above = base.parent().unwrap_or(base);
    let found = fs::metadata(above).map_err(|error| unusable(above, error))?;
    if let Some(why) = refusal_above(found.uid(), found.mode(), euid) {
        return Err(unusable(base, why));
    }
    own_directory(base, euid, 0)?;
    let directory = base.join(name);
    own_directory(&directory, euid, 0)?;
    Ok(directory)
}

/// The directory `name` in the directory of the system `base`, both created if
/// need be and checked: root's alone, in a directory only root can write.
///
/// # Errors
///
/// Names the directory and the reason.
pub fn prepare_system_directory(base: &Path, name: &str) -> io::Result<PathBuf> {
    below(base, name, effective_user())
}

/// Checks a directory that root was told to use, creating it if it is missing:
/// root's, not a link, and no other user can write in it.
///
/// # Errors
///
/// Names the directory and the reason.
pub fn prepare_chosen_directory(directory: &Path) -> io::Result<()> {
    own_directory(directory, effective_user(), 0o055)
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
            ("/var/db/reachshell", "/var/db/reachshell")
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

    /// The directory above root's: no other user may be able to write in it.
    #[test]
    fn roots_directory_is_in_one_that_only_root_can_write() {
        assert_eq!(refusal_above(ROOT, 0o755, ROOT), None);
        for refused in [
            refusal_above(PERSON, 0o755, ROOT),
            refusal_above(ROOT, 0o775, ROOT),
            refusal_above(ROOT, 0o757, ROOT),
        ] {
            assert!(refused.is_some());
        }
    }

    #[test]
    fn a_directory_of_the_system_is_made_private_below_one_that_is_checked() {
        let temp = tempfile::tempdir().expect("a directory");
        let above = temp.path().join("var");
        create_private_dir(&above).expect("made");
        let base = above.join("reachshell");
        let made = below(&base, "audit", me()).expect("made");
        assert_eq!(made, base.join("audit"));
        for directory in [&base, &made] {
            let found = fs::metadata(directory).expect("it is there");
            assert_eq!(found.mode() & 0o777, 0o700);
        }
        for open in [&above, &base, &made] {
            mode(open, 0o720);
            let refused = below(&base, "audit", me()).expect_err("open to the group");
            let said = refused.to_string();
            assert!(said.contains("reachshell"), "{said}");
            assert!(said.contains("mode 720"), "{said}");
            mode(open, 0o700);
        }
    }

    #[test]
    fn a_chosen_directory_is_one_that_only_its_owner_can_write_and_no_link() {
        let temp = tempfile::tempdir().expect("a directory");
        let chosen = temp.path().join("logs");
        prepare_chosen_directory(&chosen).expect("made");
        // Others may read it: that is the choice of whoever named it.
        mode(&chosen, 0o755);
        prepare_chosen_directory(&chosen).expect("readable by others");
        for writable in [0o720, 0o702] {
            mode(&chosen, writable);
            let said = prepare_chosen_directory(&chosen)
                .expect_err("writable by others")
                .to_string();
            assert!(
                said.contains("logs") && said.contains("others have access"),
                "{said}"
            );
        }
        mode(&chosen, 0o700);
        let refused = |directory: &Path, euid, says: &str| {
            let said = own_directory(directory, euid, 0o055)
                .expect_err(says)
                .to_string();
            assert!(said.contains("logs") && said.contains(says), "{said}");
        };
        refused(&chosen, me() + 1, "belongs to user");
        let link = temp.path().join("logs-by-link");
        std::os::unix::fs::symlink(&chosen, &link).expect("a link");
        refused(&link, me(), "is a link");
        refused(&link.join(""), me(), "is a link");
    }
}
