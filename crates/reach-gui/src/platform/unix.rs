//! macOS and Linux.

use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::future::poll_fn;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::task::Poll;
use std::time::{Duration, Instant};

use reach_app::{Elevation, SearchPath, ShowsFolder, Text};
use tokio::signal::unix::{Signal, SignalKind, signal};

use super::Launch;

/// Nothing to do: neither system looks beside the program for a library that is
/// asked for by its bare name.
pub(crate) fn search_system_libraries_only() {}

/// Says on standard error why there is no window. Whoever starts the app without a
/// terminal finds nothing there, but sees that no window came.
pub(crate) fn say_no_window(reason: &'static str) {
    reach_host::say_on_standard_error(reason.to_owned());
}

/// Whether the program runs as root, as the host core sees it.
pub(crate) fn is_root() -> bool {
    reach_host::system_directories().is_some()
}

/// Whether the app can be restarted as administrator. It refuses to run as root.
pub(crate) fn can_elevate() -> bool {
    false
}

/// Nothing asks for it: [`can_elevate`] says no.
pub(crate) fn launch(_launch: &Launch) -> Elevation {
    Elevation::Failed(io::Error::from(io::ErrorKind::Unsupported).to_string())
}

/// What [`at_exit`] was given.
static AT_EXIT: OnceLock<fn()> = OnceLock::new();

extern "C" fn runs_at_exit() {
    if let Some(run) = AT_EXIT.get() {
        run();
    }
}

/// Has this run when the process calls `exit`, from wherever that is, without a
/// return to `main`: "Quit" of macOS and a lost connection to an X server do so.
/// Not for a signal that nobody handles, nor for an abort. Once in a program.
///
/// # Errors
///
/// It will not run.
#[allow(unsafe_code)]
pub(crate) fn at_exit(run: fn()) -> io::Result<()> {
    if AT_EXIT.set(run).is_err() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    // SAFETY: `runs_at_exit` has the signature that `atexit` asks for, is in the
    // program for as long as it runs, and does not unwind into its caller: a panic
    // that reaches the end of an `extern "C"` function aborts the process.
    if unsafe { libc::atexit(runs_at_exit) } == 0 {
        Ok(())
    } else {
        Err(io::ErrorKind::OutOfMemory.into())
    }
}

/// Takes the signals that end `reachshell host` too, so that none of them ends the
/// process by itself any more, which would leave the commands running. The stop
/// signal is among them: a program that stands still shows nothing.
///
/// # Errors
///
/// They could not be taken.
pub(crate) fn end_signals() -> io::Result<EndSignals> {
    let kinds = [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
        SignalKind::quit(),
        SignalKind::from_raw(libc::SIGTSTP),
    ];
    let signals: io::Result<Vec<Signal>> = kinds.into_iter().map(signal).collect();
    signals.map(EndSignals)
}

/// What [`end_signals`] took.
pub(crate) struct EndSignals(Vec<Signal>);

impl EndSignals {
    /// Waits for the next one. Several of one kind that come at once are one.
    pub(crate) async fn next(&mut self) {
        poll_fn(|context| {
            let came = |signal: &mut Signal| signal.poll_recv(context).is_ready();
            if self.0.iter_mut().any(came) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

/// Creates the directory, and any parent that is missing, for its owner only.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// The path of the app's own file without the links in it, through one of which it can
/// have been started. None if the file is not there any more.
pub(crate) fn resolved(app_path: &Path) -> Option<PathBuf> {
    app_path.canonicalize().ok()
}

/// Whether macOS runs the app from a place that it made for it: one that was downloaded
/// and not moved since. That place is gone when the app ends, and the program in it.
pub(crate) fn is_translocated(app_path: &Path) -> bool {
    cfg!(target_os = "macos") && app_path.iter().any(|part| part == "AppTranslocation")
}

/// Where the command-line program is that came with the app, whose own file is in this
/// folder: of a bundle the one within it, which holds both.
pub(crate) fn shipped_program(app_dir: &Path) -> PathBuf {
    app_dir.join("reachshell")
}

/// Where its copy goes. None if the system does not say where the home directory is.
pub(crate) fn command_line_target() -> Option<PathBuf> {
    let home = std::env::home_dir().filter(|home| home.is_absolute())?;
    Some(home.join(".local/bin/reachshell"))
}

/// The person adds a line to a file of their shell. Behind all other folders, so that
/// no program of another one is hidden.
pub(crate) fn search_path() -> SearchPath {
    SearchPath::ByHand {
        line: "export PATH=\"$PATH:$HOME/.local/bin\"",
        note: if cfg!(target_os = "macos") {
            Text::CommandLineAddLineMac
        } else {
            Text::CommandLineAddLineLinux
        },
    }
}

/// Where the system keeps the search path of this user: in no place of its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UserKey;

impl UserKey {
    pub(crate) const ENVIRONMENT: Self = Self;
}

/// Nothing stands in the way, since nothing is done.
///
/// # Errors
///
/// Never.
pub(crate) fn can_add_to_search_path(_key: UserKey, _folder: &Path) -> io::Result<()> {
    Ok(())
}

/// The same.
///
/// # Errors
///
/// Never.
pub(crate) fn can_take_from_search_path(_key: UserKey, _folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Nothing to do, see [`search_path`].
///
/// # Errors
///
/// Never.
pub(crate) fn add_to_search_path(_key: UserKey, _folder: &Path) -> io::Result<()> {
    Ok(())
}

/// The same: what the person added is theirs.
///
/// # Errors
///
/// Never.
pub(crate) fn take_from_search_path(_key: UserKey, _folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether the app has put it there.
pub(crate) fn is_in_search_path(_key: UserKey, _folder: &Path) -> bool {
    false
}

/// Lets everybody start this file, and its owner alone change it.
pub(crate) fn make_program(file: &File) -> io::Result<()> {
    file.set_permissions(Permissions::from_mode(0o755))
}

/// Opens a regular file to lock it, and no link to one, and makes it if it is
/// missing. Nothing is ever in it. It never waits for the other end of a pipe that has
/// the name.
pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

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

/// `eframe::App::on_exit`, which has another signature with each renderer: calls a
/// method of the app.
macro_rules! on_exit {
    ($method:path) => {
        fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
            $method(self);
        }
    };
}
pub(crate) use on_exit;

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
#[cfg(not(test))]
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// Whether [`show_folder`] has a program to do it with.
pub(crate) fn shows_folder() -> ShowsFolder {
    if Path::new(OPENER).is_file() {
        ShowsFolder::Yes
    } else {
        ShowsFolder::NoProgram
    }
}

/// Shows a folder in the file manager. Takes up to [`ANSWERS_WITHIN`].
#[cfg(not(test))]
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

/// As on Windows, where a test has a key of its own.
#[cfg(test)]
pub(crate) struct OwnKey(pub(crate) UserKey);

#[cfg(test)]
impl OwnKey {
    pub(crate) fn new(_name: &str) -> Self {
        Self(UserKey)
    }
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
        }
    }

    /// A pipe that nobody writes to would hold the start up for ever.
    #[test]
    fn a_pipe_in_the_place_of_the_lock_is_refused_at_once() {
        let place = tempfile::tempdir().unwrap();
        let pipe = place.path().join("pipe");
        let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        let (tell, told) = std::sync::mpsc::channel();
        let place_of_pipe = pipe.clone();
        std::thread::spawn(move || {
            let _ = tell.send(open_lock(&place_of_pipe).is_err());
        });
        assert!(
            told.recv_timeout(Duration::from_secs(60))
                .expect("it waits")
        );
        // With somebody at the other end it can be opened, and is no file still.
        let mut both = OpenOptions::new();
        let _other_end = both.read(true).write(true).open(&pipe).unwrap();
        assert!(open_lock(&pipe).is_err());
    }

    #[test]
    fn a_folder_that_is_made_is_its_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let place = tempfile::tempdir().unwrap();
        let made = place.path().join("a/b");
        create_private_dir(&made).unwrap();
        let mode = made.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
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
