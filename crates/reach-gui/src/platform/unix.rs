//! macOS and Linux.

use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reach_app::ShowsFolder;

/// Nothing to do: neither system looks beside the program for a library that is
/// asked for by its bare name.
pub(crate) fn search_system_libraries_only() {}

/// Whether there is something to open a window on. Only Linux can lack it in a
/// way that shows beforehand: neither X11 nor Wayland is named. A connection that
/// a parent hands over in `WAYLAND_SOCKET` alone does not count, though the
/// toolkit would take it: the app then refuses to start, which is the safe side.
pub(crate) fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// The toolkit's options around `viewport`: OpenGL, as it is set up by default.
pub(crate) fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

/// For the tests: here the renderer is not set up in code.
pub(crate) fn renderer_setup_printed() -> String {
    String::from("the toolkit's own")
}

/// The program that shows a folder in the file manager the person has chosen.
const OPENER: &str = if cfg!(target_os = "macos") {
    "/usr/bin/open"
} else {
    "/usr/bin/xdg-open"
};

/// How long to wait for it to say that it failed. Some file managers run on in
/// its place.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// Whether [`show_folder`] has a program to do it with.
#[cfg_attr(not(test), expect(dead_code, reason = "no model is started yet"))]
pub(crate) fn shows_folder() -> ShowsFolder {
    if Path::new(OPENER).is_file() {
        ShowsFolder::Yes
    } else {
        ShowsFolder::NoProgram
    }
}

/// Shows a folder in the file manager. Takes up to [`ANSWERS_WITHIN`].
pub(crate) fn show_folder(folder: &Path) -> io::Result<()> {
    run(command(folder)?, ANSWERS_WITHIN)
}

/// No shell, one argument, and only a folder: these programs start what they are
/// given if it is something else.
fn command(folder: &Path) -> io::Result<Command> {
    // From the root, so that it cannot be taken for an option.
    if !folder.is_absolute() || !folder.symlink_metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let mut command = Command::new(OPENER);
    command
        .arg(folder)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

fn run(mut command: Command, at_most: Duration) -> io::Result<()> {
    let mut child = command.spawn()?;
    let start = Instant::now();
    while start.elapsed() < at_most {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(status.to_string()))
            };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // It is the file manager by now. Somebody has to take its end, or it stays in
    // the list of processes; if there is no thread for that, it stays there.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    Ok(())
}

/// None of these opens a file manager.
#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_folder_is_shown_by_the_programs_full_path_with_one_argument() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().join("-a name; $(it) \u{202e}'\"");
        std::fs::create_dir(&folder).unwrap();
        let command = command(&folder).unwrap();
        let program = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "/usr/bin/xdg-open"
        };
        assert_eq!(command.get_program(), OsStr::new(program));
        assert_eq!(command.get_args().collect::<Vec<_>>(), [folder.as_os_str()]);
        assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        let is_there = Path::new(program).is_file();
        assert_eq!(shows_folder() == ShowsFolder::Yes, is_there);
    }

    #[test]
    fn what_is_no_folder_is_not_handed_to_the_program() {
        let place = tempfile::tempdir().unwrap();
        let file = place.path().join("file");
        std::fs::write(&file, "").unwrap();
        let link = place.path().join("link");
        std::os::unix::fs::symlink(place.path(), &link).unwrap();
        let gone = place.path().join("gone");
        for path in [&file, &link, &gone, Path::new("."), Path::new("")] {
            assert!(command(path).is_err(), "{}", path.display());
            assert!(show_folder(path).is_err(), "{}", path.display());
        }
    }

    #[test]
    fn a_program_that_fails_is_told_and_one_that_stays_is_not_waited_for() {
        let shell = |line: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", line]);
            command
        };
        let long = Duration::from_secs(60);
        assert!(run(shell("exit 0"), long).is_ok());
        let failed = run(shell("exit 4"), long).unwrap_err().to_string();
        assert!(failed.contains('4'), "{failed}");
        assert!(run(Command::new("/nowhere/open"), long).is_err());
        let start = Instant::now();
        assert!(run(shell("sleep 20"), Duration::from_millis(50)).is_ok());
        assert!(start.elapsed() < Duration::from_secs(15));
    }
}
