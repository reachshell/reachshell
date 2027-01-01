//! Windows, in an elevated process: the folder of an elevated host, and what a
//! program that is not elevated can do around it. These need a step of the
//! product held back or variables of their own; the others are in
//! `tests/elevated.rs` of the crate.

use std::fs::{self, File};
use std::os::windows::fs::MetadataExt as _;
use std::path::PathBuf;

use reach_proto::limits::CLEAN_UP_LIMIT;

use super::super::platform::{
    AFTER_CHECK, OperatingSystem as _, Os, UserFolders, default_parent_in,
};
use super::held::{cmd, marking};
use super::*;
use common::{elevated, junction};

#[path = "../../../tests/common/elevated.rs"]
mod common;

/// A user's profile of the test's own.
struct Profile {
    _temp: tempfile::TempDir,
    /// Without a link in it, and in the form of an ordinary path.
    path: PathBuf,
}

impl Profile {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let resolved = temp.path().canonicalize().unwrap();
        let path = resolved.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
        let path = PathBuf::from(path).join("user");
        fs::create_dir_all(path.join("Local")).unwrap();
        Self { _temp: temp, path }
    }

    /// What is above the folders of both kinds of host.
    fn own(&self) -> PathBuf {
        self.path.join("Local").join("reachshell")
    }

    fn folder(&self) -> PathBuf {
        self.own().join("run-elevated")
    }

    /// What [`Runner::new`] does where these are the folders of the user.
    fn runner(&self) -> Result<Runner, RunError> {
        let folders = UserFolders {
            profile: self.path.canonicalize().unwrap(),
            local: self.path.join("Local"),
        };
        let prepared = default_parent_in(&folders, super::super::is_elevated());
        Runner::open_prepared(
            prepared.map_err(RunError::CommandFiles)?,
            File::try_lock,
            CLEAN_UP_LIMIT,
        )
    }
}

/// Between the check of the folder and the making of the run directory a
/// program that may write above the folder tries to put another in its place.
#[test]
fn as_elevated_the_folder_cannot_be_swapped_after_it_was_checked() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let (folder, away) = (profile.folder(), profile.own().join("away"));
    let tried = Arc::new(Mutex::new(None));
    let swap = {
        let (tried, away) = (Arc::clone(&tried), away.clone());
        move |checked: &Path| {
            let renamed = fs::rename(checked, &away);
            if renamed.is_ok() {
                fs::create_dir(checked).unwrap();
            }
            *tried.lock().unwrap() = Some(renamed);
        }
    };
    AFTER_CHECK.set(Some(Box::new(swap)));
    let runner = profile.runner();
    AFTER_CHECK.set(None);
    let renamed = tried.lock().unwrap().take().expect("it was tried");
    assert!(renamed.is_err(), "the folder was swapped");
    let runner = runner.unwrap();
    assert_eq!(runner.scripts.path().parent(), Some(folder.as_path()));
    assert!(runner.scripts.path().is_dir());
    assert!(!away.exists());
}

/// The whole of what a junction above the folder is good for: it stands when
/// the host starts, and is switched when the command file is held and the
/// shell not started yet. There a file of the same name with another text
/// waits.
#[tokio::test]
async fn as_elevated_a_junction_above_the_folder_that_is_switched_changes_nothing() {
    const REPARSE_POINT: u32 = 0x400;
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let [first, second] = ["first", "second"].map(|name| profile.path.join(name));
    let [given, planted] = ["given", "planted"].map(|name| profile.path.join(name));
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    junction(&profile.own(), &first);
    let runner = profile.runner().unwrap();

    let started_with = Arc::new(Mutex::new(None));
    let switch = {
        let (started_with, own) = (Arc::clone(&started_with), profile.own());
        let (second, other) = (second.clone(), marking(&planted));
        move |script: &Path| {
            let run = script.parent().unwrap();
            let there = second.join("run-elevated").join(run.file_name().unwrap());
            fs::create_dir_all(&there).unwrap();
            fs::write(there.join(script.file_name().unwrap()), &other).unwrap();
            fs::remove_dir(&own).unwrap();
            junction(&own, &second);
            *started_with.lock().unwrap() = Some(script.to_owned());
        }
    };
    BEFORE_SPAWN.set(Some(Arc::new(switch)));
    let (out, _chunks) = mpsc::channel(64);
    let ended = runner.run(cmd(marking(&given)), out).await;
    BEFORE_SPAWN.set(None);
    assert!(!planted.exists(), "the planted command ran");
    assert_eq!(ended.unwrap(), Exit::Code(0));
    assert!(given.exists(), "the given command did not run");

    let script = started_with.lock().unwrap().take().unwrap();
    assert!(script.starts_with(&first), "{}", script.display());
    // The file itself is gone by now.
    for above in script.ancestors().skip(1) {
        let found = fs::symlink_metadata(above).unwrap();
        let is_link = found.file_attributes() & REPARSE_POINT != 0;
        assert!(!is_link, "{}", above.display());
    }
}

/// The path in use has no link in it, and stays what it is only as long as no
/// real folder in it can be exchanged, also while no command runs. Tried at
/// the level of the host itself, which may do more than those below.
#[test]
fn as_elevated_no_folder_above_can_be_renamed_while_the_host_is_idle() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let runner = profile.runner().unwrap();
    let folder = profile.folder();
    let above: Vec<&Path> = folder
        .ancestors()
        .take_while(|above| above.starts_with(&profile.path))
        .collect();
    assert_eq!(above.len(), 4, "{above:?}");
    for path in &above {
        let away = path.with_file_name("away");
        assert!(fs::rename(path, away).is_err(), "{}", path.display());
        assert!(fs::remove_dir(path).is_err(), "{}", path.display());
    }
    drop(runner);
    fs::rename(profile.own(), profile.path.join("away")).unwrap();
}

/// Where the folder really is has to be inside the profile, whatever was
/// said of the path before.
#[test]
fn as_elevated_a_junction_out_of_the_profile_is_refused() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let outside = profile.path.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    junction(&profile.own(), &outside);
    let refused = profile.runner().err().expect("refused").to_string();
    assert!(
        refused.contains("not inside the user's profile"),
        "{refused}"
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

/// What is made in a folder has its label only if the folder hands it down.
#[test]
fn as_elevated_a_run_directory_without_the_label_is_not_used() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let plain = profile.path.join("plain");
    fs::create_dir(&plain).unwrap();
    let held = reach_transfer::windows::hold_dir(&plain).unwrap();
    let made = Os::create_run_dir(&Some(held), &plain.join("run"));
    assert!(made.is_err());
    assert_eq!(fs::read_dir(&plain).unwrap().count(), 0, "it stays");
}

/// A host clears away with its own rights, so an elevated one does it only
/// where nobody with fewer can have put anything.
#[test]
fn as_elevated_nothing_is_removed_from_the_folder_of_other_levels() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    drop(profile.runner().unwrap());
    let others = profile.own().join("run");
    let left = [others, profile.folder()].map(|parent| {
        let dir = parent.join("run-aaaaaaaaaaaaaaaa");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("command"), "text").unwrap();
        dir
    });
    let runner = profile.runner().unwrap();
    assert_eq!(runner.not_cleared(), None);
    let [others, own] = left;
    assert!(others.join("command").is_file(), "it was cleared");
    assert!(!own.exists(), "its own was not cleared");
}

/// A program without administrator rights can set both variables for the next
/// elevated program of its user, and would choose the place. Asks only, and makes
/// nothing in the profile of whoever runs this.
#[test]
fn invariant_11_the_folder_of_an_elevated_host_is_not_taken_from_the_environment() {
    const EXPECTED: &str = "REACH_HOST_TEST_USER_FOLDERS";
    let said = || {
        let folders = UserFolders::of(|name| std::env::var_os(name), true).unwrap();
        format!("{}|{}", folders.profile.display(), folders.local.display())
    };
    if let Some(expected) = std::env::var_os(EXPECTED) {
        assert_eq!(said(), expected.to_str().unwrap());
        return;
    }
    if !elevated(super::super::is_elevated()) {
        return;
    }
    // Nobody has changed them for this process.
    let usual = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let folders = UserFolders::of(|name| std::env::var_os(name), true).unwrap();
    let resolved = |path: &Path| path.canonicalize().unwrap();
    assert_eq!(folders.profile, resolved(&usual("USERPROFILE")));
    assert_eq!(resolved(&folders.local), resolved(&usual("LOCALAPPDATA")));

    let planted = Profile::new();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "runner::tests::elevated::invariant_11_the_folder_of_an_elevated_host_is_not_taken_from_the_environment",
        ])
        .env(EXPECTED, said())
        .env("USERPROFILE", &planted.path)
        .env("LOCALAPPDATA", planted.path.join("Local"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{output:?}"
    );
}

/// Whoever runs the server at the other end of a share can say that a folder has any
/// label, and let others write what is held. This one is the computer itself.
#[test]
fn as_elevated_a_folder_on_a_share_is_refused() {
    if !elevated(super::super::is_elevated()) {
        return;
    }
    let profile = Profile::new();
    let path = profile.path.to_str().unwrap();
    let (drive, rest) = path.split_once(r":\").unwrap();
    let share = PathBuf::from(format!(r"\\localhost\{drive}$\{rest}"));
    assert!(share.is_dir(), "{} cannot be reached", share.display());
    let refused = Runner::in_directory(&share.join("folder"));
    let refused = refused.err().expect("refused").to_string();
    assert!(
        refused.contains("not on a drive of this computer with NTFS"),
        "{refused}"
    );
}
