//! For the tests in `tests/program.rs`, Windows: starts the program of its first
//! argument with the other arguments and without any standard handle, as a
//! double-click does, looks for a box of the system's that this program shows,
//! closes it as a person does, and prints what was in it and the exit code.
//!
//! Every wait has an end, and the program goes with this one.

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Console::{
        STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW,
        SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE, WM_GETTEXT,
    };

    /// Starts it with no handle in the place of all three. This program has none
    /// itself afterwards.
    pub fn start(mut command: Command) -> std::io::Result<Child> {
        for handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: the call takes two values and keeps the second, which names
            // nothing. What the handle was before stays open.
            unsafe { SetStdHandle(handle, std::ptr::null_mut()) };
        }
        // What the child inherits is then nothing, and nothing is handed to it.
        command.spawn()
    }

    /// The boxes of this process.
    pub fn boxes(process: u32) -> Vec<HWND> {
        let mut found = (process, Vec::new());
        let to: *mut (u32, Vec<HWND>) = &raw mut found;
        // SAFETY: `of_process` gets the pointer back while the call runs, which is
        // as long as `found` lives, and on this thread alone.
        unsafe { EnumWindows(Some(of_process), to as LPARAM) };
        found.1
    }

    unsafe extern "system" fn of_process(window: HWND, to: LPARAM) -> i32 {
        // SAFETY: `boxes` passed this pointer, to something that lives until its
        // call returns and that nobody else uses meanwhile.
        let (process, found) = unsafe { &mut *(to as *mut (u32, Vec<HWND>)) };
        let mut owner = 0;
        // SAFETY: `owner` may be written, and a window that is gone writes nothing.
        unsafe { GetWindowThreadProcessId(window, &raw mut owner) };
        // The class of every dialog of the system.
        if owner == *process && class(window) == "#32770" {
            found.push(window);
        }
        1
    }

    fn class(window: HWND) -> String {
        let mut name = [0_u16; 64];
        // SAFETY: the pointer is to 64 units that may be written, as is said.
        let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), 64) };
        let length = usize::try_from(length).unwrap_or(0);
        String::from_utf16_lossy(name.get(..length).unwrap_or_default())
    }

    /// The title of a box and the words on everything in it.
    pub fn words(window: HWND) -> Vec<String> {
        let mut found = vec![text(window)];
        let to: *mut Vec<String> = &raw mut found;
        // SAFETY: as in `boxes`.
        unsafe { EnumChildWindows(window, Some(with_words), to as LPARAM) };
        found
    }

    unsafe extern "system" fn with_words(window: HWND, to: LPARAM) -> i32 {
        // SAFETY: as in `of_process`, with what `words` passed.
        let found = unsafe { &mut *(to as *mut Vec<String>) };
        found.push(text(window));
        1
    }

    fn text(window: HWND) -> String {
        let mut words = [0_u16; 1024];
        let mut length = 0;
        // SAFETY: the pointer is to 1024 units that may be written, as is said, and
        // the system copies into them within the call, which ends after a second.
        let answered = unsafe {
            SendMessageTimeoutW(
                window,
                WM_GETTEXT,
                1024,
                words.as_mut_ptr() as LPARAM,
                SMTO_ABORTIFHUNG,
                1000,
                &raw mut length,
            )
        };
        let length = if answered == 0 { 0 } else { length };
        String::from_utf16_lossy(words.get(..length).unwrap_or_default())
    }

    /// As its close button does.
    pub fn close(window: HWND) {
        // SAFETY: the call takes values only, and any of them.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

#[cfg(windows)]
#[allow(clippy::expect_used)] // A helper program of a test.
fn main() {
    use std::io::Write as _;
    use std::os::windows::io::AsHandle as _;
    use std::process::Command;
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(20);

    // Kept from before `start` takes it away.
    let out = std::io::stdout().as_handle().try_clone_to_owned();
    let mut out = std::fs::File::from(out.expect("standard output"));

    let mut arguments = std::env::args_os().skip(1);
    let mut command = Command::new(arguments.next().expect("a program"));
    command.args(arguments);
    let mut child = platform::start(command).expect("started");

    let end = Instant::now() + PATIENCE;
    let mut shown = Vec::new();
    let code = loop {
        if let Some(status) = child.try_wait().expect("its state") {
            break status.code();
        }
        for window in platform::boxes(child.id()) {
            let words = platform::words(window);
            // One that is not filled yet, or that goes, has no words.
            if words.iter().any(|words| words.contains("reachshell-app")) && shown.is_empty() {
                shown = words;
                platform::close(window);
            }
        }
        if Instant::now() > end {
            child.kill().expect("killed");
            child.wait().expect("ended");
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    for words in shown {
        writeln!(out, "box: {words}").expect("a line");
    }
    writeln!(out, "exit: {code:?}").expect("a line");
}

/// The question is one about Windows.
#[cfg(not(windows))]
fn main() {}
