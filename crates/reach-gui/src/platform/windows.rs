//! Windows.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use eframe::egui_wgpu::WgpuSetupCreateNew;
use reach_app::ShowsFolder;
use reach_host::is_elevated;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
};

/// From here on a library that is asked for by its bare name comes from the
/// system directory or not at all. Without it Windows looks first in the
/// program's own directory, which for a download is a folder that others can put
/// files into. The libraries the program file itself names are covered by its
/// link flag (`build.rs`); one asked for by its path is covered by neither.
#[allow(unsafe_code)]
pub(crate) fn search_system_libraries_only() {
    // SAFETY: the call takes a number and no pointer, and may be made from any
    // thread at any time.
    let done = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if done == 0 {
        // Windows refuses only a value it does not know, and every version the
        // app runs on knows this one: no test can bring this about. It ends the
        // program all the same, for going on would be the open door.
        std::process::exit(2);
    }
}

/// Says why there is no window: in a box of the system's, since the program has no
/// console and whoever started it by a double-click would see nothing at all. Only
/// where standard error is a file or a pipe, for a script or a test to read, the
/// line goes there, and no box waits for somebody to close it. In a console or in
/// the null device nobody may be reading.
///
/// The text is one of the program's own, by its type: no argument, no path and no
/// error can be in it.
pub(crate) fn say_no_window(reason: &'static str) {
    if somebody_reads_errors() {
        let _ = writeln!(io::stderr(), "{reason}");
    } else {
        show_box(reason);
    }
}

/// Whether standard error is a file on a disk or a pipe.
#[allow(unsafe_code)]
fn somebody_reads_errors() -> bool {
    let errors = io::stderr().as_raw_handle();
    // SAFETY: the call reads the kind of what a handle names and takes any value: of
    // one that names nothing, null among them, it says that it does not know.
    let kind = unsafe { GetFileType(errors) };
    matches!(kind, FILE_TYPE_DISK | FILE_TYPE_PIPE)
}

#[allow(unsafe_code)]
fn show_box(reason: &'static str) {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let (reason, title) = (wide(reason), wide(crate::window::TITLE));
    let looks = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;
    // SAFETY: both texts end with a zero and live until the call returns, which is
    // when the box is closed; no window owns the box, for which null stands.
    unsafe { MessageBoxW(std::ptr::null_mut(), reason.as_ptr(), title.as_ptr(), looks) };
}

/// Root is of the other systems. An app that runs elevated says so on its screens.
pub(crate) fn is_root() -> bool {
    false
}

/// Nothing to do: every command is in a job that closes with the program, however
/// it ends.
///
/// # Errors
///
/// Never.
pub(crate) fn at_exit(_run: fn()) -> io::Result<()> {
    Ok(())
}

/// None comes: a window has no console, whose events these would be.
///
/// # Errors
///
/// Never.
pub(crate) fn end_signals() -> io::Result<EndSignals> {
    Ok(EndSignals)
}

/// What [`end_signals`] took: nothing.
pub(crate) struct EndSignals;

impl EndSignals {
    /// Waits for ever.
    pub(crate) async fn next(&mut self) {
        std::future::pending().await
    }
}

/// Creates the directory, and any parent that is missing. The access list it
/// inherits is what protects it.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Opens a regular file to read, and no link to one.
pub(crate) fn open_no_link(path: &Path) -> io::Result<File> {
    open_file(OpenOptions::new().read(true), path)
}

/// Opens a regular file to lock it, as [`open_no_link`] opens one, and makes it if
/// it is missing. Nothing is ever in it.
pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    open_file(
        OpenOptions::new().create(true).write(true).truncate(false),
        path,
    )
}

fn open_file(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    let file = options
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

/// The folder in which a person sees the app.
pub(crate) fn folder_of(program: &Path) -> Option<&Path> {
    program.parent()
}

/// Windows always has something to open a window on.
pub(crate) fn has_display() -> bool {
    true
}

/// The toolkit's options around `viewport`, with the renderer set up here. The
/// toolkit's default makes a setup of its own first, which reads variables. That
/// one loads nothing and is dropped here; everything else of the default stays.
pub(crate) fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    options.wgpu_options.wgpu_setup = renderer_setup().into();
    options
}

/// Direct3D 12, made from nothing but this code and the plain `Default` of
/// `wgpu`'s types, which reads no variable. The toolkit's own setup, and every
/// constructor of it, reads `WGPU_` ones, among them
/// `WGPU_DX12_AGILITY_SDK_PATH`: a directory for Direct3D to load its runtime
/// from. A program without elevation can set that for an elevated app too, so no
/// field here may come from the environment.
pub(crate) fn renderer_setup() -> WgpuSetupCreateNew {
    WgpuSetupCreateNew {
        instance_descriptor: wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::from_build_config(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            backend_options: wgpu::BackendOptions {
                dx12: wgpu::Dx12BackendOptions {
                    // Part of Windows; the other one would have to be shipped.
                    shader_compiler: wgpu::Dx12Compiler::Fxc,
                    agility_sdk: None,
                    ..Default::default()
                },
                ..Default::default()
            },
            display: None,
        },
        display_handle: None,
        // A window of text.
        power_preference: wgpu::PowerPreference::LowPower,
        native_adapter_selector: None,
        device_descriptor: Arc::new(|_| wgpu::DeviceDescriptor {
            label: Some("reachshell"),
            required_limits: wgpu::Limits {
                // A window as large as a 4K screen or larger.
                max_texture_dimension_2d: 8192,
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

/// `eframe::App::on_exit`, which has another signature with each renderer: calls a
/// method of the app.
macro_rules! on_exit {
    ($method:path) => {
        fn on_exit(&mut self) {
            $method(self);
        }
    };
}
pub(crate) use on_exit;

/// For the tests: as the window gets it, not only as it is written above.
pub(crate) fn renderer_setup_printed() -> String {
    let options = native_options(egui::ViewportBuilder::default());
    format!("{:?}", options.wgpu_options.wgpu_setup)
}

/// The directory Windows is in, as the system says it. The variables that name it
/// can be set by a program without elevation, for an elevated app too.
#[allow(unsafe_code)]
fn windows_directory() -> io::Result<PathBuf> {
    // As long as a path to a directory can be here.
    let mut buffer = [0_u16; 260];
    let size = u32::try_from(buffer.len()).map_err(io::Error::other)?;
    // SAFETY: the pointer is to `size` units that may be written, which live until
    // the end of this function, and the call keeps none of them.
    let written = unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), size) };
    // 0 is a failure, and more than there is room for says how much it needs.
    match usize::try_from(written).ok().and_then(|n| buffer.get(..n)) {
        Some(path) if !path.is_empty() => Ok(OsString::from_wide(path).into()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Whether [`show_folder`] shows anything. Not for an app that runs elevated:
/// Explorer takes its variables from the app, and a program without elevation can
/// set them for one that has it, and so decide what runs elevated. That is asked
/// as the host core asks it, which counts as elevated if the system does not say.
pub(crate) fn shows_folder() -> ShowsFolder {
    shows(is_elevated())
}

fn shows(elevated: bool) -> ShowsFolder {
    if elevated {
        return ShowsFolder::Elevated;
    }
    let windows = windows_directory();
    if windows.is_ok_and(|windows| windows.join("explorer.exe").is_file()) {
        ShowsFolder::Yes
    } else {
        ShowsFolder::NoProgram
    }
}

/// Shows a folder in Explorer. What comes of it nobody is told: Explorer hands the
/// folder to the one that runs already, and ends with 1 if all went well.
pub(crate) fn show_folder(folder: &Path) -> io::Result<()> {
    command(folder, is_elevated())?.spawn().map(drop)
}

/// No shell and one argument.
fn command(folder: &Path, elevated: bool) -> io::Result<Command> {
    if elevated {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // No path has a quotation mark in it, and one would end the argument.
    let has_quote = folder
        .as_os_str()
        .encode_wide()
        .any(|c| c == u16::from(b'"'));
    if has_quote || !folder.is_absolute() || !folder.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let windows = windows_directory()?;
    // Explorer reads its command line itself, and takes a comma that is not in
    // quotation marks for the end of the path.
    let mut quoted = OsString::from("\"");
    quoted.push(folder);
    quoted.push("\"");
    let mut command = Command::new(windows.join("explorer.exe"));
    command
        .raw_arg(quoted)
        // The app's own is often the folder of downloads, where a web page can put
        // a file, and a library is looked for there too.
        .current_dir(windows.join("System32"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// None of these opens Explorer.
#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_folder_is_shown_by_the_explorer_of_the_system_with_one_argument() {
        let place = tempfile::tempdir().unwrap();
        let folder = place.path().join("a name, %PATH% & more");
        std::fs::create_dir(&folder).unwrap();
        let command = command(&folder, false).unwrap();
        let program = Path::new(command.get_program());
        assert!(program.is_absolute() && program.is_file());
        assert_eq!(program.file_name(), Some(OsStr::new("explorer.exe")));
        let windows = program.parent().unwrap();
        assert!(windows.join("System32").join("kernel32.dll").is_file());
        let quoted = format!("\"{}\"", folder.display());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [OsStr::new(&quoted)]
        );
        let system = windows.join("System32");
        assert_eq!(command.get_current_dir(), Some(system.as_path()));
    }

    #[test]
    fn what_is_no_folder_is_not_handed_to_explorer() {
        let place = tempfile::tempdir().unwrap();
        let file = place.path().join("file");
        std::fs::write(&file, "").unwrap();
        let gone = place.path().join("gone");
        let quoted = place.path().join("a\" /select,\"b");
        for path in [&file, &gone, &quoted, Path::new("."), Path::new("")] {
            assert!(command(path, false).is_err(), "{}", path.display());
        }
        let refused = command(&quoted, false).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::NotADirectory);
    }

    /// What the app without elevation gets, on a runner that is elevated too.
    #[test]
    fn an_app_that_is_not_elevated_can_show_a_folder() {
        assert_eq!(shows(false), ShowsFolder::Yes);
        let folder = tempfile::tempdir().unwrap();
        assert!(command(folder.path(), false).is_ok());
        assert_eq!(shows_folder() == ShowsFolder::Yes, !is_elevated());
    }

    /// Says that it did its checks, or that it did not, as those of `reach-host` do
    /// (`tests/common/elevated.rs` there).
    #[test]
    fn as_elevated_no_folder_is_shown() {
        let asked = std::env::var_os("REQUIRE_ELEVATED_TESTS").is_some();
        let elevated = is_elevated();
        assert!(elevated || !asked, "this process is not elevated");
        let said: &[u8] = if elevated {
            b"as elevated: checked\n"
        } else {
            b"SKIPPED: this process is not elevated\n"
        };
        io::Write::write_all(&mut io::stderr(), said).unwrap();
        if !elevated {
            return;
        }
        assert_eq!(shows_folder(), ShowsFolder::Elevated);
        // One that is not there, so that nothing opens if the refusal is missing.
        let folder = tempfile::tempdir().unwrap();
        let refused = show_folder(&folder.path().join("gone")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        let refused = command(folder.path(), is_elevated()).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
    }
}
