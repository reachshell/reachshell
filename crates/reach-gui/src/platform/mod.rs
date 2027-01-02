//! What differs between operating systems, and the only place with `unsafe`.

use std::path::{Path, PathBuf};

use reach_app::Shipped;

/// What is handed to `ShellExecuteExW`, as plain data, so that a test can read it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Launch {
    /// What to do with the file. `runas` starts it as administrator, for which
    /// Windows asks the person.
    pub(crate) verb: &'static str,
    /// The program, by its whole path.
    pub(crate) file: PathBuf,
    /// Its command line, without the program.
    pub(crate) parameters: Option<String>,
    /// The directory it starts in.
    pub(crate) directory: Option<PathBuf>,
    /// Whether its first window is not to be seen. Never so for the app: only the tests
    /// start programs that nobody needs to see.
    pub(crate) hidden: bool,
}

/// Has this program started as administrator, and hands it nothing of the app's own. It
/// is the same for every user and every relay: what came from here, a program without
/// the rights could have chosen, and on a command line the relay's token would be there
/// to read. With no directory given, Windows uses the caller's current one.
pub(crate) fn elevated_launch(program: &Path) -> Launch {
    Launch {
        verb: "runas",
        file: program.to_owned(),
        parameters: None,
        directory: None,
        hidden: false,
    }
}

/// The command-line program that came with the app, whose own file has this path: the
/// one that every session of a helper is started with. It is in one place, beside that
/// file, and no search path, no variable and no copy in the profile is asked.
pub(crate) fn shipped(app_path: &Path) -> Shipped {
    let Some(app) = resolved(app_path) else {
        return Shipped::Missing;
    };
    if is_translocated(&app) {
        return Shipped::Translocated;
    }
    let program = app.parent().map(shipped_program);
    let program = program.filter(|program| program.is_file());
    program.map_or(Shipped::Missing, Shipped::At)
}

/// Where a session process starts: the home directory of this user. None if there is
/// none, or the system would start no program in it.
pub(crate) fn home_dir() -> Option<PathBuf> {
    usable_home(std::env::home_dir())
}

fn usable_home(home: Option<PathBuf>) -> Option<PathBuf> {
    home.filter(|home| home.is_absolute() && home.is_dir())
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::{
    UserKey, add_to_search_path, at_exit, can_add_to_search_path, can_elevate,
    can_take_from_search_path, command_line_target, create_private_dir, end_signals, has_display,
    is_in_search_path, is_root, is_translocated, launch, make_program, native_options, on_exit,
    open_lock, renderer_setup_printed, resolved, say_no_window, search_path,
    search_system_libraries_only, shipped_program, shows_folder, take_from_search_path,
};

#[cfg(all(unix, not(test)))]
pub(crate) use unix::show_folder;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{
    UserKey, add_to_search_path, at_exit, can_add_to_search_path, can_elevate,
    can_take_from_search_path, command_line_target, create_private_dir, end_signals, has_display,
    is_in_search_path, is_root, is_translocated, launch, make_program, native_options, on_exit,
    open_lock, renderer_setup_printed, resolved, say_no_window, search_path,
    search_system_libraries_only, shipped_program, shows_folder, take_from_search_path,
};

#[cfg(all(windows, not(test)))]
pub(crate) use windows::show_folder;

/// What a test build has in the place of the file manager. The real one is not
/// compiled into it, so that no test can open a window on the computer it runs on.
#[cfg(test)]
pub(crate) fn show_folder(_folder: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
pub(crate) mod testing {
    #[cfg(unix)]
    pub(crate) use super::unix::OwnKey;
    #[cfg(windows)]
    pub(crate) use super::windows::OwnKey;

    /// Makes a link to a file, where this user may.
    pub(crate) fn link(to: &std::path::Path, at: &std::path::Path) -> std::io::Result<()> {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(to, at);
        #[cfg(windows)]
        return std::os::windows::fs::symlink_file(to, at);
    }

    /// The toolkit's last call to an app, which has another form with each renderer.
    pub(crate) fn on_exit(app: &mut impl eframe::App) {
        #[cfg(unix)]
        app.on_exit(None);
        #[cfg(windows)]
        app.on_exit();
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use reach_app::Shipped;

    use super::{home_dir, shipped, shipped_program, usable_home};

    /// The file of an app in this folder, and that of the program that came with it.
    fn unpacked(folder: &Path) -> (PathBuf, PathBuf) {
        let program = shipped_program(folder);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "the program").unwrap();
        let app = folder.join("reachshell-app");
        std::fs::write(&app, "the app").unwrap();
        (app, program)
    }

    /// Without the links that are in it.
    fn real(path: &Path) -> PathBuf {
        if cfg!(windows) {
            path.to_owned()
        } else {
            path.canonicalize().unwrap()
        }
    }

    #[track_caller]
    fn assert_is_at(found: &Shipped, program: &Path) {
        assert!(
            matches!(found, Shipped::At(at) if at == program),
            "{found:?}"
        );
    }

    /// On Windows by the path that the app was started by: one that the system resolved
    /// begins with two backslashes, and no sentence for an agent can have it.
    #[test]
    fn the_shipped_program_is_the_one_beside_the_app() {
        let place = tempfile::tempdir().unwrap();
        let (app, program) = unpacked(place.path());
        let found = shipped(&app);
        assert_is_at(&found, &real(&program));
        let Shipped::At(at) = found else {
            unreachable!()
        };
        assert!(at.is_absolute());
        assert!(!at.to_str().unwrap().starts_with(r"\\"), "{at:?}");
    }

    #[test]
    fn what_is_not_there_or_no_file_is_not_shipped() {
        let place = tempfile::tempdir().unwrap();
        let (app, program) = unpacked(place.path());
        std::fs::remove_file(&program).unwrap();
        assert!(matches!(shipped(&app), Shipped::Missing));
        std::fs::create_dir(&program).unwrap();
        assert!(matches!(shipped(&app), Shipped::Missing));
        let gone = place.path().join("gone").join("reachshell-app");
        assert!(matches!(shipped(&gone), Shipped::Missing));
    }

    /// What is beside the link came with something else.
    #[cfg(unix)]
    #[test]
    fn an_app_that_was_started_through_a_link_has_the_program_beside_its_file() {
        let (here, there) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (app, program) = unpacked(here.path());
        unpacked(there.path());
        let link = there.path().join("link");
        super::testing::link(&app, &link).unwrap();
        assert_is_at(&shipped(&link), &real(&program));
    }

    /// Only macOS moves an app so. Elsewhere that is a folder like any other.
    #[test]
    fn an_app_that_macos_moved_has_a_program_that_will_be_gone() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("AppTranslocation").join("0B1C").join("d");
        let (app, program) = unpacked(&folder);
        let found = shipped(&app);
        if cfg!(target_os = "macos") {
            assert!(matches!(found, Shipped::Translocated), "{found:?}");
        } else {
            assert_is_at(&found, &real(&program));
        }
        // The name alone is not it.
        let (app, program) = unpacked(&place.path().join("My AppTranslocation"));
        assert_is_at(&shipped(&app), &real(&program));
    }

    /// The system starts no program in a directory that is not there.
    #[test]
    fn a_home_that_is_not_there_is_none() {
        let place = tempfile::tempdir().unwrap();
        let home = place.path().to_owned();
        assert_eq!(usable_home(Some(home.clone())), Some(home.clone()));
        assert_eq!(usable_home(Some(home.join("gone"))), None);
        assert_eq!(usable_home(Some(PathBuf::from("."))), None);
        assert_eq!(usable_home(None), None);
        assert_eq!(home_dir(), usable_home(std::env::home_dir()));
    }

    /// The real one is not in it. Asked with a folder that is not there, which the real
    /// one refuses too, and with another error.
    #[test]
    fn a_test_build_has_no_file_manager() {
        let place = tempfile::tempdir().unwrap();
        let refused = super::show_folder(&place.path().join("gone")).unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::Unsupported);
    }
}
