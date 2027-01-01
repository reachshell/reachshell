//! Windows.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::Arc;

use eframe::egui_wgpu::WgpuSetupCreateNew;
use reach_app::search_path::{MOST_OF_PATH, can_be_entry, fits, with_entry, without_entry};
use reach_app::{Elevation, SearchPath, ShowsFolder};
use reach_host::is_elevated;
use wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{
    ERROR_BAD_ENVIRONMENT, ERROR_BAD_PATHNAME, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND,
    ERROR_MORE_DATA, ERROR_SUCCESS, LPARAM,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, RRF_NOEXPAND,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegGetValueW,
    RegOpenKeyExW, RegSetKeyValueW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_CLASSKEY, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SMTO_ABORTIFHUNG, SW_HIDE,
    SW_SHOWNORMAL, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

use super::Launch;

mod drawing;
pub(crate) use drawing::keep_drawing;
mod place;
pub(crate) use place::is_all_in_sight;

/// The number of the toolkit's window, if it has one.
fn window_of(toolkit: &impl HasWindowHandle) -> Option<isize> {
    match toolkit.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
        _ => None,
    }
}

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
        reach_host::say_on_standard_error(reason.to_owned());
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

/// Whether the app can be restarted as administrator, if it does not run so already.
pub(crate) fn can_elevate() -> bool {
    true
}

/// Has the system start this program, and waits until it did or the person has said no:
/// for a thread of its own, which has no windows.
pub(crate) fn launch(launch: &Launch) -> Elevation {
    match shell_execute(launch) {
        Ok(()) => Elevation::Started,
        Err(error) => not_started(&error),
    }
}

fn not_started(error: &io::Error) -> Elevation {
    let code = error
        .raw_os_error()
        .and_then(|code| u32::try_from(code).ok());
    if code == Some(ERROR_CANCELLED) {
        Elevation::Refused
    } else {
        Elevation::Failed(error.to_string())
    }
}

#[allow(unsafe_code)]
fn shell_execute(launch: &Launch) -> io::Result<()> {
    let verb = with_zero(OsStr::new(launch.verb))?;
    let file = with_zero(launch.file.as_os_str())?;
    let parameters = launch.parameters.as_ref().map(OsStr::new);
    let parameters = parameters.map(with_zero).transpose()?;
    let directory = launch.directory.as_ref().map(|path| path.as_os_str());
    let directory = directory.map(with_zero).transpose()?;
    // Null says that there is none.
    let pointer = |text: &Option<Vec<u16>>| text.as_ref().map_or(ptr::null(), |text| text.as_ptr());
    let class = Class::of_this_computer("exefile")?;
    let mut asked = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>()).map_err(io::Error::other)?,
        // This thread has no message loop and ends after the call, and so may the
        // program. An error is for the screen of the app and not for a box of the
        // system's; the prompt comes all the same. And what the verb does is not looked
        // up by the ending of the file, but in the class given here.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_CLASSKEY,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: pointer(&parameters),
        lpDirectory: pointer(&directory),
        nShow: if launch.hidden {
            SW_HIDE
        } else {
            SW_SHOWNORMAL
        },
        hkeyClass: class.0,
        ..Default::default()
    };
    let _com = Com::begin()?;
    // SAFETY: `asked` is a whole structure that says its own size, and may be written
    // to. Each text in it is null or ends with a zero, and lives until the end of this
    // function, past the call, and so does the open key. Of the fields that are left at
    // zero the mask names one: `SEE_MASK_CLASSKEY` (3) contains the bit of
    // `SEE_MASK_CLASSNAME` (1), which stands for `lpClass`. That is right here, since with
    // both bits Windows takes the key and not the name, as it documents, so a null there
    // is not read. The call gives back no handle to close, since the mask does not ask
    // for one.
    if unsafe { ShellExecuteExW(&raw mut asked) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What this computer does with the files of a class for each verb, open to read. That
/// of programs is `exefile`.
///
/// Windows would look it up in `HKEY_CLASSES_ROOT`, where what the user's own registry
/// says comes before it. A program without administrator rights can write that, and then
/// `runas` starts what it wrote in the place of the app. Below `HKEY_LOCAL_MACHINE` only
/// an administrator writes. So a key that does not open is a failure, and never a reason
/// to ask the usual way.
struct Class(HKEY);

impl Class {
    #[allow(unsafe_code)]
    fn of_this_computer(class: &str) -> io::Result<Self> {
        let name = with_zero(OsStr::new(&format!(r"Software\Classes\{class}")))?;
        let mut key = ptr::null_mut();
        // SAFETY: the name ends with a zero. It and the place for the key live past the
        // call, which keeps neither.
        let result =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, name.as_ptr(), 0, KEY_READ, &raw mut key) };
        if result != ERROR_SUCCESS {
            return Err(error(result));
        }
        Ok(Self(key))
    }
}

impl Drop for Class {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `of_this_computer` opened this key, and it is closed here only, when
        // nothing has it any more.
        unsafe { RegCloseKey(self.0) };
    }
}

/// A text as Windows reads it: up to the first zero. So one with a zero in it is
/// refused, or something else would be started than what was said.
fn with_zero(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

/// COM on this thread, which parts of the shell that the call can come to ask for.
/// It stays on its thread: the pointer makes it neither `Send` nor `Sync`.
struct Com(PhantomData<*const ()>);

impl Com {
    #[allow(unsafe_code)]
    fn begin() -> io::Result<Self> {
        let how = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
        // SAFETY: the first argument has to be null, and the other is made of values
        // that the call knows. Every call that did not fail is undone once, on the
        // same thread, when this is dropped.
        let result = unsafe { CoInitializeEx(ptr::null(), how.cast_unsigned()) };
        if result < 0 {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Com {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `begin` made this after a call that did not fail, and on this thread,
        // which it cannot leave. Nothing of COM is kept beyond it.
        unsafe { CoUninitialize() };
    }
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

/// Where the command-line program is that came with the app, whose own file is in this
/// folder.
pub(crate) fn shipped_program(app_dir: &Path) -> PathBuf {
    app_dir.join("command-line").join("reachshell.exe")
}

/// Where its copy goes. None if the system does not say where this user's files are.
pub(crate) fn command_line_target() -> Option<PathBuf> {
    let programs = reach_host::config_dir()?.join("Programs");
    Some(programs.join("reachshell").join("reachshell.exe"))
}

/// The app adds the folder to the one of this user.
pub(crate) fn search_path() -> SearchPath {
    SearchPath::Changed
}

/// Adds the folder at the end of the search path that the system keeps for this user,
/// if it is not there. The one of the computer is not touched: that takes
/// administrator rights.
pub(crate) fn add_to_search_path(key: UserKey, folder: &Path) -> io::Result<()> {
    write(key, added(key, folder)?)
}

/// Whether that would work, as far as it can be told without writing.
pub(crate) fn can_add_to_search_path(key: UserKey, folder: &Path) -> io::Result<()> {
    added(key, folder).map(drop)
}

/// Takes it out again, if it is there as it was added.
pub(crate) fn take_from_search_path(key: UserKey, folder: &Path) -> io::Result<()> {
    write(key, taken_out(key, folder)?)
}

/// Whether that would work, as far as it can be told without writing.
pub(crate) fn can_take_from_search_path(key: UserKey, folder: &Path) -> io::Result<()> {
    taken_out(key, folder).map(drop)
}

/// What is to be written, and as which type. None if there is nothing to do.
type Changed = Option<(String, u32)>;

fn added(key: UserKey, folder: &Path) -> io::Result<Changed> {
    let entry = entry(folder)?;
    let (path, kind) = user_path(key)?;
    let changed = with_entry(&path, entry);
    if changed.as_deref().is_some_and(|path| !fits(path)) {
        return Err(error(ERROR_BAD_ENVIRONMENT));
    }
    Ok(changed.map(|path| (path, kind)))
}

/// A folder that cannot be an entry is none there.
fn taken_out(key: UserKey, folder: &Path) -> io::Result<Changed> {
    let Ok(entry) = entry(folder) else {
        return Ok(None);
    };
    let (path, kind) = user_path(key)?;
    Ok(without_entry(&path, entry).map(|path| (path, kind)))
}

/// Writes it. Two programs that read and write at once are not kept apart: Windows has
/// no lock for it.
///
/// A value that is empty now held nothing but the entry and separators, and goes with it:
/// most users who come here so had none before. Who had an empty one has none now, which names as many
/// folders.
fn write(key: UserKey, changed: Changed) -> io::Result<()> {
    match changed {
        Some((path, _)) if path.is_empty() => delete_user_path(key),
        Some((path, kind)) => set_user_path(key, &path, kind),
        None => Ok(()),
    }
}

/// Whether it is there as it was added.
pub(crate) fn is_in_search_path(key: UserKey, folder: &Path) -> bool {
    let is_there = || -> io::Result<bool> {
        let (path, _) = user_path(key)?;
        Ok(without_entry(&path, entry(folder)?).is_some())
    };
    is_there().unwrap_or(false)
}

/// The folder as an entry of the search path. Not one that would be read as another
/// there, or as two.
fn entry(folder: &Path) -> io::Result<&str> {
    let text = folder.to_str().filter(|_| folder.is_absolute());
    text.filter(|text| can_be_entry(text))
        .ok_or_else(|| error(ERROR_BAD_PATHNAME))
}

/// A key below `HKEY_CURRENT_USER` with a value `Path`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct UserKey(&'static str);

impl UserKey {
    /// Where the system keeps the variables of this user.
    pub(crate) const ENVIRONMENT: Self = Self("Environment");
}

/// The user's part of the search path as it stands there, its variables not filled in,
/// and the type of the value. One that is not there is empty, and of the type Windows
/// itself uses.
///
/// # Errors
///
/// It cannot be read, is longer than a variable can be, or is not text: what came back
/// from here would not be what was there.
#[allow(unsafe_code)]
pub(crate) fn user_path(key: UserKey) -> io::Result<(String, u32)> {
    let (subkey, name) = (
        with_zero(OsStr::new(key.0))?,
        with_zero(OsStr::new("Path"))?,
    );
    let mut buffer = vec![0_u16; MOST_OF_PATH];
    let mut bytes = u32::try_from(size_of_val(&*buffer)).map_err(io::Error::other)?;
    let mut kind = 0;
    // SAFETY: both names end with a zero and live past the call. `bytes` says how much
    // of `buffer` may be written, which is all of it, and the call changes it to what it
    // wrote. All three places live until the end of this function, and none is kept.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            &raw mut kind,
            buffer.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    match result {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok((String::new(), REG_EXPAND_SZ)),
        ERROR_MORE_DATA => return Err(error(ERROR_BAD_ENVIRONMENT)),
        other => return Err(error(other)),
    }
    let units = usize::try_from(bytes).map_err(io::Error::other)? / size_of::<u16>();
    buffer.truncate(units);
    // One is always there, and some programs write more.
    while buffer.last() == Some(&0) {
        buffer.pop();
    }
    let path = String::from_utf16(&buffer).ok();
    let path = path.filter(|path| !path.contains('\0'));
    Ok((path.ok_or_else(|| error(ERROR_BAD_ENVIRONMENT))?, kind))
}

/// Writes it, as a value of this type, and tells the programs that run if it is the one
/// the system reads.
///
/// # Errors
///
/// It cannot be written, or is longer than a variable can be. Then it is as it was.
pub(crate) fn set_user_path(key: UserKey, value: &str, kind: u32) -> io::Result<()> {
    if !fits(value) {
        return Err(error(ERROR_BAD_ENVIRONMENT));
    }
    let value = with_zero(OsStr::new(value))?;
    write_path(key, &value, kind)?;
    tell_if_it_counts(key);
    Ok(())
}

/// Deletes the value, and tells the programs that run as well.
#[allow(unsafe_code)]
fn delete_user_path(key: UserKey) -> io::Result<()> {
    let (subkey, name) = (
        with_zero(OsStr::new(key.0))?,
        with_zero(OsStr::new("Path"))?,
    );
    // SAFETY: both names end with a zero and live past the call, which keeps neither.
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, subkey.as_ptr(), name.as_ptr()) };
    if result != ERROR_SUCCESS {
        return Err(error(result));
    }
    tell_if_it_counts(key);
    Ok(())
}

/// Tells the programs that run, if this is the key that the system reads.
fn tell_if_it_counts(key: UserKey) {
    if key == UserKey::ENVIRONMENT {
        // On a thread of its own, since each window may take its time. If there is none,
        // or the app ends before, a terminal finds the program after the next sign-in.
        let _ = std::thread::Builder::new()
            .name("tell of the search path".to_owned())
            .spawn(tell_of_environment);
    }
}

/// Writes these units as the value, with the zero behind them that text has to have.
#[allow(unsafe_code)]
fn write_path(key: UserKey, value: &[u16], kind: u32) -> io::Result<()> {
    let (subkey, name) = (
        with_zero(OsStr::new(key.0))?,
        with_zero(OsStr::new("Path"))?,
    );
    let bytes = u32::try_from(size_of_val(value)).map_err(io::Error::other)?;
    // SAFETY: both names end with a zero. They and the value live past the call, which
    // keeps none of them, and reads of the value the `bytes` that it has.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            kind,
            value.as_ptr().cast(),
            bytes,
        )
    };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(error(result))
    }
}

/// Tells every window that the variables have changed. Explorer then reads them again
/// for what it starts.
#[allow(unsafe_code)]
fn tell_of_environment() {
    /// Milliseconds for each window.
    const AT_MOST: u32 = 1000;
    /// What changed, and a zero. In the program itself: a window of the app can still be
    /// reading it when the call has given up on that window.
    static WHAT: [u16; 12] = [
        b'E' as u16,
        b'n' as u16,
        b'v' as u16,
        b'i' as u16,
        b'r' as u16,
        b'o' as u16,
        b'n' as u16,
        b'm' as u16,
        b'e' as u16,
        b'n' as u16,
        b't' as u16,
        0,
    ];
    // SAFETY: the text ends with a zero, is never written to, and is there for as long
    // as the program runs, however late a window of it reads the message. To windows of
    // other programs Windows itself carries the text. Null says that no answer is asked
    // for.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            WHAT.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            AT_MOST,
            ptr::null_mut(),
        )
    };
}

fn error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code.cast_signed())
}

/// Nothing to do: what can be started is said by its name, and who may change it by the
/// access list that it has from its folder.
///
/// # Errors
///
/// Never.
pub(crate) fn make_program(_file: &File) -> io::Result<()> {
    Ok(())
}

/// Opens a regular file to lock it, and no link to one, and makes it if it is
/// missing. Nothing is ever in it.
pub(crate) fn open_lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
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
        // Else Windows puts it somewhere, on a small screen also with its bottom row, which
        // has the buttons, behind the task bar.
        centered: true,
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
#[cfg(not(test))]
pub(crate) fn show_folder(folder: &Path) -> io::Result<()> {
    command_of_this_app(folder)?.spawn().map(drop)
}

/// All of [`show_folder`] but the start.
fn command_of_this_app(folder: &Path) -> io::Result<Command> {
    command(folder, is_elevated())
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

/// A key of this test's own, which is gone after it.
#[cfg(test)]
pub(crate) struct OwnKey(pub(crate) UserKey);

#[cfg(test)]
impl OwnKey {
    pub(crate) fn new(name: &str) -> Self {
        let name = format!(r"Software\reachshell-test-{}-{name}", std::process::id());
        Self(UserKey(name.leak()))
    }

    fn reg(&self, arguments: &[&str]) -> std::process::Output {
        let system = windows_directory().unwrap().join("System32");
        let mut command = Command::new(system.join("reg.exe"));
        let (verb, others) = arguments.split_first().unwrap();
        let key = format!(r"HKCU\{}", self.0.0);
        command.arg(verb).arg(key).args(others).output().unwrap()
    }

    /// What another program says of the value. None if there is none.
    fn value(&self) -> Option<Vec<u8>> {
        let seen = self.reg(&["query", "/v", "Path"]);
        seen.status.success().then_some(seen.stdout)
    }

    /// Half a letter, which no text has.
    pub(crate) fn has_no_text(&self) {
        let odd = [u16::from(b'a'), 0xd800, u16::from(b'b'), 0];
        write_path(self.0, &odd, REG_EXPAND_SZ).unwrap();
    }

    /// As long as a variable can be at the most.
    pub(crate) fn has_no_room(&self) {
        set_user_path(self.0, &"x".repeat(MOST_OF_PATH - 1), REG_EXPAND_SZ).unwrap();
    }

    /// Written by another program than this one.
    fn has(&self, kind: &str, path: &str) {
        let added = self.reg(&["add", "/v", "Path", "/t", kind, "/d", path, "/f"]);
        assert!(added.status.success(), "{added:?}");
    }
}

#[cfg(test)]
impl Drop for OwnKey {
    fn drop(&mut self) {
        self.reg(&["delete", "/f"]);
    }
}

/// None of these opens Explorer, and none brings up a prompt: what starts a program
/// with `runas` runs in an elevated process only, for which Windows does not ask.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Registry::{
        REG_CREATED_NEW_KEY, REG_OPTION_VOLATILE, REG_SZ, RegCreateKeyExW, RegDeleteKeyW,
    };
    use windows_sys::Win32::UI::Shell::{
        SHCNE_ASSOCCHANGED, SHCNF_FLUSH, SHCNF_IDLIST, SHChangeNotify,
    };

    /// Longest a test waits for another program.
    const PATIENCE: Duration = Duration::from_secs(60);

    const OURS: &str = r"C:\Users\Jörg Müller\AppData\Local\Programs\reachshell";

    #[test]
    fn the_path_value_round_trips_and_keeps_its_type() {
        let key = OwnKey::new("types");
        for (name, kind) in [("REG_EXPAND_SZ", REG_EXPAND_SZ), ("REG_SZ", REG_SZ)] {
            let before = r"%USERPROFILE%\bin;C:\a b;;C:\Programme\Ähm";
            key.has(name, before);
            assert_eq!(user_path(key.0).unwrap(), (before.to_owned(), kind));
            for _ in 0..2 {
                add_to_search_path(key.0, Path::new(OURS)).unwrap();
                let added = (format!("{before};{OURS}"), kind);
                assert_eq!(user_path(key.0).unwrap(), added);
            }
            // And another program finds the type and the variable as they were.
            let seen = key.reg(&["query", "/v", "Path"]);
            let seen = String::from_utf8_lossy(&seen.stdout).into_owned();
            assert!(seen.contains(&format!(" {name} ")), "{seen}");
            assert!(seen.contains(r"%USERPROFILE%\bin;C:\a b;;"), "{seen}");
            for _ in 0..2 {
                take_from_search_path(key.0, Path::new(OURS)).unwrap();
                assert_eq!(user_path(key.0).unwrap(), (before.to_owned(), kind));
            }
        }
    }

    #[test]
    fn a_user_without_a_path_gets_one_and_has_none_after_it() {
        let key = OwnKey::new("none");
        assert_eq!(key.value(), None);
        assert_eq!(user_path(key.0).unwrap(), (String::new(), REG_EXPAND_SZ));
        add_to_search_path(key.0, Path::new(OURS)).unwrap();
        let ours = (OURS.to_owned(), REG_EXPAND_SZ);
        assert_eq!(user_path(key.0).unwrap(), ours);
        take_from_search_path(key.0, Path::new(OURS)).unwrap();
        assert_eq!(key.value(), None, "an empty one is left");
        // There is nothing to take out of one that is not there, and none is made.
        take_from_search_path(key.0, Path::new(OURS)).unwrap();
        assert_eq!(key.value(), None);
    }

    /// An empty one that the app did not write to stays. One that it did goes too: that
    /// it was there is not known any more.
    #[test]
    fn an_empty_path_goes_only_with_our_entry() {
        let key = OwnKey::new("empty");
        set_user_path(key.0, "", REG_SZ).unwrap();
        let empty = key.value();
        assert!(empty.is_some());
        take_from_search_path(key.0, Path::new(OURS)).unwrap();
        assert_eq!(key.value(), empty);
        add_to_search_path(key.0, Path::new(OURS)).unwrap();
        take_from_search_path(key.0, Path::new(OURS)).unwrap();
        assert_eq!(key.value(), None);
    }

    /// Nothing is cut off and nothing is made up: what cannot be kept as it is stays.
    #[test]
    fn a_path_that_cannot_be_kept_whole_is_not_written() {
        let key = OwnKey::new("whole");
        let add = || add_to_search_path(key.0, Path::new(OURS));
        // Longer than a command line of cmd can be, and far longer than most are.
        let long = r"C:\0123456789;".repeat(2000);
        set_user_path(key.0, &long, REG_SZ).unwrap();
        add().unwrap();
        assert_eq!(
            user_path(key.0).unwrap(),
            (format!("{long}{OURS};"), REG_SZ)
        );
        // With ours it would be longer than a variable can be.
        let full = "x".repeat(MOST_OF_PATH - 10);
        set_user_path(key.0, &full, REG_SZ).unwrap();
        add().unwrap_err();
        assert_eq!(user_path(key.0).unwrap(), (full, REG_SZ));
        // Of another type than text.
        key.has("REG_DWORD", "7");
        add().unwrap_err();
        user_path(key.0).unwrap_err();
        let seen = key.reg(&["query", "/v", "Path"]);
        assert!(String::from_utf8_lossy(&seen.stdout).contains("REG_DWORD"));
    }

    /// What is no text, or has a zero in it, would come back changed.
    #[test]
    fn a_path_that_is_no_text_is_not_written_again() {
        let key = OwnKey::new("text");
        let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
        let half_a_letter = [&units(r"C:\a")[..], &[0xd800], &units(";b"), &[0]].concat();
        for odd in [half_a_letter, units("C:\\a\0;C:\\b\0")] {
            write_path(key.0, &odd, REG_SZ).unwrap();
            let before = key.reg(&["query", "/v", "Path"]).stdout;
            user_path(key.0).unwrap_err();
            add_to_search_path(key.0, Path::new(OURS)).unwrap_err();
            assert_eq!(key.reg(&["query", "/v", "Path"]).stdout, before);
        }
        // More than one zero at the end is no more than one.
        write_path(key.0, &units("C:\\a\0\0"), REG_SZ).unwrap();
        assert_eq!(user_path(key.0).unwrap(), (r"C:\a".to_owned(), REG_SZ));
    }

    #[test]
    fn a_folder_that_would_be_read_as_another_is_not_added() {
        let key = OwnKey::new("folder");
        for folder in [r"C:\a;b", r"C:\%TEMP%\a", "C:\\a\"b", r"a\b", ""] {
            add_to_search_path(key.0, Path::new(folder)).unwrap_err();
        }
        assert_eq!(user_path(key.0).unwrap().0, "");
    }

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

    /// Says that the test does its checks, or that it does not, as those of
    /// `reach-host` do (`tests/common/elevated.rs` there).
    fn is_checked() -> bool {
        let asked = std::env::var_os("REQUIRE_ELEVATED_TESTS").is_some();
        let elevated = is_elevated();
        assert!(elevated || !asked, "this process is not elevated");
        let said: &[u8] = if elevated {
            b"as elevated: checked\n"
        } else {
            b"SKIPPED: this process is not elevated\n"
        };
        io::Write::write_all(&mut io::stderr(), said).unwrap();
        elevated
    }

    #[test]
    fn as_elevated_no_folder_is_shown() {
        if !is_checked() {
            return;
        }
        assert_eq!(shows_folder(), ShowsFolder::Elevated);
        let folder = tempfile::tempdir().unwrap();
        for folder in [folder.path(), &folder.path().join("gone")] {
            let refused = command_of_this_app(folder).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    /// For one test at a time that has the system start a program: what a test plants in
    /// the registry counts for every start meanwhile.
    fn starts() -> MutexGuard<'static, ()> {
        static ONE: Mutex<()> = Mutex::new(());
        ONE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Has `cmd` write the directory it was started in to a file there. The file has to
    /// come from the handed command line, and not from a planted one, which writes this
    /// other file.
    fn writes_where_it_is(verb: &'static str, planted: Option<&Path>) {
        let place = tempfile::tempdir().unwrap();
        // With a blank, and with letters of two bytes.
        let directory = place.path().join("a näme");
        std::fs::create_dir(&directory).unwrap();
        let came = launch(&Launch {
            verb,
            file: windows_directory().unwrap().join(r"System32\cmd.exe"),
            parameters: Some("/d /u /c cd> written & ren written there".to_owned()),
            directory: Some(directory.clone()),
            hidden: true,
        });
        assert!(matches!(came, Elevation::Started), "{came:?}");
        let end = Instant::now() + PATIENCE;
        let is_planted = || planted.is_some_and(Path::is_file);
        while !directory.join("there").is_file() {
            assert!(!is_planted(), "the planted command ran in its place");
            assert!(Instant::now() < end, "it did not run");
            std::thread::sleep(Duration::from_millis(20));
        }
        let wrote = std::fs::read(directory.join("there")).unwrap();
        let wide: Vec<u16> = wrote
            .chunks(2)
            .map(|two| u16::from_le_bytes([two[0], two[1]]))
            .collect();
        let wrote = String::from_utf16(&wide).unwrap();
        assert!(wrote.trim_end().ends_with("a näme"), "{wrote}");
        // It can still be in there, and nothing removes its directory then.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!is_planted(), "the planted command ran too");
    }

    #[test]
    fn a_program_is_started_with_what_it_was_handed() {
        let _one = starts();
        writes_where_it_is("open", None);
    }

    #[test]
    fn as_elevated_a_program_is_started_as_administrator() {
        if !is_checked() {
            return;
        }
        let _one = starts();
        writes_where_it_is("runas", None);
    }

    /// Keys of a test below `HKEY_CURRENT_USER`, which go after it, each by its name and
    /// only if nothing else is in it. They are kept in memory only: if the test is killed,
    /// they are gone after the next sign-in.
    ///
    /// A test that panics takes them away too. What can be left then, or after a kill, is
    /// below `HKCU\Software\Classes`: `exefile`, or `.exe` and `reachshell-test-<number>`,
    /// each but `.exe` with `shell\runas\command` in it. While they are there, programs
    /// that this user starts as administrator are not what they seem. A key that does not
    /// go is named on standard error with the command that removes it
    /// ([`how_to_remove`]); after a kill it is `reg delete "HKCU\Software\Classes\<key>" /f`
    /// for each of the three that is there. None was there before the test, which refuses
    /// to begin then.
    ///
    /// One test makes another, `HKCU\Software\reachshell-test-<number>-left` with `inner`
    /// in it. That one changes nothing for any program, and goes in the same ways.
    #[derive(Default)]
    struct Planted(Vec<(String, Vec<u16>)>);

    impl Planted {
        /// Makes the key, and refuses one that is there: it would be somebody's own.
        #[allow(unsafe_code)]
        fn key(&mut self, name: &str) {
            let wide = with_zero(OsStr::new(name)).unwrap();
            let (mut key, mut came) = (ptr::null_mut(), 0);
            // SAFETY: the name ends with a zero. It and both places that are written to
            // live past the call, which keeps none of them. Null stands for no class and
            // for the usual access.
            let result = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    wide.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_VOLATILE,
                    KEY_READ,
                    ptr::null(),
                    &raw mut key,
                    &raw mut came,
                )
            };
            assert_eq!(result, ERROR_SUCCESS, "{name}");
            // SAFETY: the call above made this handle, and nothing uses it after this.
            unsafe { RegCloseKey(key) };
            assert_eq!(came, REG_CREATED_NEW_KEY, "HKCU\\{name} was there before");
            self.0.push((name.to_owned(), wide));
        }

        /// Sets the default value of the key that was made last.
        #[allow(unsafe_code)]
        fn says(&self, value: &str) {
            let (_, key) = self.0.last().unwrap();
            let value = with_zero(OsStr::new(value)).unwrap();
            let bytes = u32::try_from(size_of_val(&*value)).unwrap();
            // SAFETY: the name of the key ends with a zero, and null is the name of the
            // default value. All live past the call, which reads `bytes` of the value, as
            // many as it has.
            let result = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    ptr::null(),
                    REG_SZ,
                    value.as_ptr().cast(),
                    bytes,
                )
            };
            assert_eq!(result, ERROR_SUCCESS);
        }

        /// What this class does for `runas`.
        fn runas(&mut self, class: &str, command: &str) {
            for below in ["", r"\shell", r"\shell\runas", r"\shell\runas\command"] {
                self.key(&format!(r"Software\Classes\{class}{below}"));
            }
            self.says(command);
        }

        /// Removes the keys, the last one first, since one with another in it stays. Gives
        /// the names of those that are left, which can be tried again.
        #[allow(unsafe_code)]
        fn take_away(&mut self) -> Vec<String> {
            self.0.reverse();
            self.0.retain(|(_, key)| {
                // SAFETY: the name ends with a zero and lives past the call.
                let result = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, key.as_ptr()) };
                result != ERROR_SUCCESS
            });
            self.0.reverse();
            self.0.iter().map(|(name, _)| name.clone()).collect()
        }
    }

    impl Drop for Planted {
        fn drop(&mut self) {
            if self.0.is_empty() {
                return;
            }
            let left = self.take_away();
            tell_of_classes();
            if left.is_empty() {
                return;
            }
            let said = how_to_remove(&left);
            // A second panic would end all tests and say less.
            assert!(std::thread::panicking(), "{said}");
            let _ = io::Write::write_all(&mut io::stderr(), said.as_bytes());
        }
    }

    /// For whoever ran the test. A key goes with all that is in it, so only those are named
    /// that are in none of the others.
    fn how_to_remove(left: &[String]) -> String {
        let mut said = String::from(
            "Keys of this test are left in the registry. They go with the next sign-out, or by:\n",
        );
        let is_in = |name: &str, other: &str| {
            let below = name.strip_prefix(other);
            below.is_some_and(|below| below.starts_with('\\'))
        };
        let topmost = |name: &&String| !left.iter().any(|other| is_in(name, other));
        for name in left.iter().filter(topmost) {
            said.push_str(&format!("  reg delete \"HKCU\\{name}\" /f\n"));
        }
        said
    }

    /// Here because another key is in it.
    #[test]
    fn a_planted_key_that_stays_is_named_with_the_way_to_remove_it() {
        let name = format!(r"Software\reachshell-test-{}-left", std::process::id());
        let (mut outer, mut inner) = (Planted::default(), Planted::default());
        outer.key(&name);
        inner.key(&format!(r"{name}\inner"));
        let left = outer.take_away();
        assert!(inner.take_away().is_empty());
        assert!(outer.take_away().is_empty());
        assert_eq!(left, [name.as_str()]);
        let command = format!("reg delete \"HKCU\\{name}\" /f\n");
        assert!(how_to_remove(&left).ends_with(&command));
    }

    #[test]
    fn only_the_topmost_key_that_is_left_is_named() {
        let left = [
            r"Software\Classes\one",
            r"Software\Classes\one\shell",
            r"Software\Classes\one\shell\runas",
            r"Software\Classes\one-more",
        ];
        let said = how_to_remove(&left.map(str::to_owned));
        let commands: Vec<_> = said.lines().skip(1).collect();
        let expected = [
            r#"  reg delete "HKCU\Software\Classes\one" /f"#,
            r#"  reg delete "HKCU\Software\Classes\one-more" /f"#,
        ];
        assert_eq!(commands, expected);
    }

    /// Has the shell look at the classes again, in this process too.
    #[allow(unsafe_code)]
    fn tell_of_classes() {
        let event = SHCNE_ASSOCCHANGED.cast_signed();
        // SAFETY: with this event both pointers have to be null.
        unsafe { SHChangeNotify(event, SHCNF_IDLIST | SHCNF_FLUSH, ptr::null(), ptr::null()) };
    }

    /// Has a command planted that leaves a mark, sees that another program of the system
    /// runs it in the place of what it starts as administrator, and that `launch` does not.
    ///
    /// Only where it is asked for, since the classes are those of everything that this user
    /// starts meanwhile.
    fn is_passed_over(plant: impl FnOnce(&mut Planted, &str)) {
        if std::env::var_os("REQUIRE_ELEVATED_TESTS").is_none() {
            let said = b"SKIPPED: it changes what the user's programs start\n";
            return io::Write::write_all(&mut io::stderr(), said).unwrap();
        }
        assert!(is_checked());
        let _one = starts();
        let place = tempfile::tempdir().unwrap();
        let mark = place.path().join("mark");
        let system = windows_directory().unwrap().join("System32");
        let cmd = system.join("cmd.exe");
        let command = format!(
            r#""{}" /d /c echo planted> "{}""#,
            cmd.display(),
            mark.display()
        );
        let mut keys = Planted::default();
        plant(&mut keys, &command);
        tell_of_classes();
        let other = format!(
            "Start-Process -Verb RunAs -WindowStyle Hidden -FilePath '{}' -ArgumentList '/d /c exit'",
            cmd.display()
        );
        let came = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", &other])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let end = Instant::now() + PATIENCE;
        // It can be there and still be written to.
        while std::fs::remove_file(&mark).is_err() {
            assert!(Instant::now() < end, "nothing is planted: {came:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        writes_where_it_is("runas", Some(&mark));
    }

    /// The restart fails then, with these words.
    #[test]
    fn a_class_that_this_computer_does_not_have_does_not_open() {
        assert!(Class::of_this_computer("exefile").is_ok());
        let class = format!("reachshell-test-{}", std::process::id());
        let refused = Class::of_this_computer(&class).err().expect("it opened");
        // ERROR_FILE_NOT_FOUND.
        assert_eq!(refused.raw_os_error(), Some(2));
    }

    /// Any program of the user can write there what `runas` does for a program.
    #[test]
    fn as_elevated_a_planted_verb_is_passed_over() {
        is_passed_over(|keys, command| keys.runas("exefile", command));
    }

    /// And of which class a program is.
    #[test]
    fn as_elevated_a_planted_class_is_passed_over() {
        is_passed_over(|keys, command| {
            let class = format!("reachshell-test-{}", std::process::id());
            keys.runas(&class, command);
            keys.key(r"Software\Classes\.exe");
            keys.says(&class);
        });
    }

    #[test]
    fn a_program_that_is_not_there_fails_with_the_words_of_the_system() {
        let _one = starts();
        let place = tempfile::tempdir().unwrap();
        let gone = super::super::elevated_launch(&place.path().join("gone.exe"));
        let Elevation::Failed(said) = launch(&gone) else {
            panic!("no failure");
        };
        // ERROR_FILE_NOT_FOUND, in whatever language.
        assert_eq!(said, io::Error::from_raw_os_error(2).to_string());
    }

    /// Windows reads a text up to its first zero, and would start something else.
    #[test]
    fn a_text_with_a_zero_in_it_starts_nothing() {
        let cmd = windows_directory().unwrap().join(r"System32\cmd.exe");
        let launch_of = |file: &Path, parameters: &str| Launch {
            verb: "open",
            file: file.to_owned(),
            parameters: Some(parameters.to_owned()),
            directory: None,
            hidden: true,
        };
        let mut longer = cmd.clone().into_os_string();
        longer.push("\0.txt");
        for refused in [
            launch_of(Path::new(&longer), "/d /c exit"),
            launch_of(&cmd, "/d /c exit\0 1"),
        ] {
            let came = launch(&refused);
            assert!(matches!(came, Elevation::Failed(_)), "{came:?}");
        }
    }

    #[test]
    fn a_no_at_the_prompt_is_no_failure() {
        let comes_to = |code| not_started(&io::Error::from_raw_os_error(code));
        // ERROR_CANCELLED, ERROR_ACCESS_DENIED.
        assert!(matches!(comes_to(1223), Elevation::Refused));
        let Elevation::Failed(said) = comes_to(5) else {
            panic!("no failure");
        };
        assert_eq!(said, io::Error::from_raw_os_error(5).to_string());
    }
}
