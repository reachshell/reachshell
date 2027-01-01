//! The buttons of the title bar of the app itself, with the mouse of the desktop. It
//! starts the program as it is built, and presses where the buttons are drawn.
//!
//! It takes the mouse away from whoever sits there, so it runs only where it is asked for
//! with `REQUIRE_REAL_MOUSE_TESTS`, as the workflow does on Windows.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[allow(dead_code)] // The helper programs.
mod common;

use std::process::{Child, Command};
use std::time::{Duration, Instant};

use common::PROGRAM;
use platform::{Rect, Window};

const PATIENCE: Duration = Duration::from_secs(60);

/// How long a person's finger is down in a click.
const CLICK: Duration = Duration::from_millis(100);

/// Long enough for a command that should not come.
const SETTLED: Duration = Duration::from_millis(1500);

/// Until it is so, or the time is over.
fn comes(is_so: impl Fn() -> bool, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while !is_so() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// The app, which is ended with this.
struct App {
    program: Child,
    window: Window,
}

impl App {
    fn start() -> Self {
        let mut program = Command::new(PROGRAM).spawn().unwrap();
        let end = Instant::now() + PATIENCE;
        let window = loop {
            if let Some(window) = Window::of(program.id()) {
                break window;
            }
            if Instant::now() > end || program.try_wait().unwrap().is_some() {
                let _ = program.kill();
                panic!("the app has no window: {:?}", program.wait());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Its first frames decide how large it is.
        std::thread::sleep(Duration::from_secs(3));
        let app = Self { program, window };
        app.window.is_restored();
        // Whatever else is on this desktop must not lie over the buttons.
        app.window.is_kept_on_top();
        app.comes_to_the_front();
        app
    }

    /// By a click on the title, where no button is.
    fn comes_to_the_front(&self) {
        std::thread::sleep(Duration::from_millis(700));
        let title = self.window.place();
        platform::moves_to(title.left + 120, title.top + 16);
        platform::clicks(CLICK);
        assert!(comes(|| self.window.is_in_front(), PATIENCE), "in front");
        // Not the first press of a double click.
        std::thread::sleep(Duration::from_millis(700));
    }

    fn is_over(&mut self) -> bool {
        self.program.try_wait().unwrap().is_some()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

#[derive(Clone, Copy, Debug)]
enum Button {
    Minimise,
    /// Or restore.
    Maximise,
    Close,
}

impl Button {
    /// Where it is drawn: Windows says where the three are, which are equally wide.
    fn place(self, window: &Window) -> Rect {
        let all = window.buttons();
        let width = (all.right - all.left) / 3;
        let left = all.left + width * self as i32;
        Rect {
            left,
            right: left + width,
            ..all
        }
    }

    /// At so many sixths of its width.
    fn at(self, window: &Window, sixths: i32) -> (i32, i32) {
        let place = self.place(window);
        (
            place.left + (place.right - place.left) * sixths / 6,
            i32::midpoint(place.top, place.bottom),
        )
    }
}

/// The left third, the middle and the right third.
const SIXTHS: [i32; 3] = [1, 3, 5];

fn is_asked_for() -> bool {
    let is_so = std::env::var_os("REQUIRE_REAL_MOUSE_TESTS").is_some();
    if !is_so {
        println!("with a real mouse: skipped");
    }
    is_so
}

#[test]
fn every_part_of_a_button_of_the_title_bar_does_what_the_button_says() {
    if !is_asked_for() {
        return;
    }
    platform::sees_real_pixels();
    let mut wrong = Vec::new();
    let mut expect = |is_so: bool, what: String| {
        println!("{what}: {}", if is_so { "ok" } else { "WRONG" });
        if !is_so {
            wrong.push(what);
        }
    };
    let app = App::start();
    let clicks = |button: Button, sixths, held| {
        let (x, y) = button.at(&app.window, sixths);
        platform::moves_to(x, y);
        platform::clicks(held);
        // Off the buttons again, so that no tooltip and no layouts are over them.
        let title = app.window.place();
        platform::moves_to(title.left + 120, title.top + 16);
    };
    for (sixths, held) in SIXTHS
        .map(|sixths| (sixths, CLICK))
        .into_iter()
        .chain([(1, Duration::from_secs(30))])
    {
        let how = format!("at {sixths}/6, held {held:?}");
        clicks(Button::Minimise, sixths, held);
        expect(
            comes(|| app.window.is_minimised(), SETTLED),
            format!("minimise {how}"),
        );
        app.window.is_restored();
        app.comes_to_the_front();
        clicks(Button::Maximise, sixths, held);
        expect(
            comes(|| app.window.is_maximised(), SETTLED),
            format!("maximise {how}"),
        );
        app.window.is_made_maximised();
        app.comes_to_the_front();
        clicks(Button::Maximise, sixths, held);
        expect(
            comes(|| !app.window.is_maximised(), SETTLED),
            format!("restore {how}"),
        );
        app.window.is_restored();
        app.comes_to_the_front();
    }
    // Where the mouse stops if it is thrown there. That the click works, and not who
    // handled it: it also does if the press is left to Windows.
    app.window.is_made_maximised();
    app.comes_to_the_front();
    platform::moves_to(Button::Maximise.at(&app.window, 3).0, 0);
    platform::clicks(CLICK);
    expect(
        comes(|| !app.window.is_maximised(), SETTLED),
        "restore at the edge of the screen".to_owned(),
    );
    drop(app);
    for sixths in SIXTHS {
        let mut app = App::start();
        let (x, y) = Button::Close.at(&app.window, sixths);
        platform::moves_to(x, y);
        platform::clicks(CLICK);
        std::thread::sleep(SETTLED);
        expect(app.is_over(), format!("close at {sixths}/6"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    println!("with a real mouse: checked");
}

/// Windows would count it (seen in CI with every press passed on). So this also says that
/// the app takes the press itself, and that Windows said where the button is: a click works
/// either way. At the middle height of the buttons only.
#[test]
fn a_press_that_was_slid_off_its_button_and_back_is_not_counted() {
    if !is_asked_for() {
        return;
    }
    platform::sees_real_pixels();
    let mut app = App::start();
    for button in [Button::Minimise, Button::Maximise, Button::Close] {
        for sixths in SIXTHS {
            let how = format!("{button:?} at {sixths}/6");
            let (x, y) = button.at(&app.window, sixths);
            platform::moves_to(x, y);
            platform::presses();
            for down in [0, 200, 0] {
                platform::moves_to(x, y + down);
                std::thread::sleep(CLICK);
            }
            platform::lets_go();
            std::thread::sleep(SETTLED);
            assert!(!app.is_over(), "{how}");
            assert!(!app.window.is_minimised(), "{how}");
            assert!(!app.window.is_maximised(), "{how}");
        }
    }
    println!("with a real mouse: checked");
}

/// That a press is forgotten after Alt+Tab is tested with a stand-in, in
/// `platform/windows/drawing.rs`: on the desktop of the runner the button was not always in
/// sight after it.
#[test]
fn a_press_that_is_let_go_below_the_title_bar_does_nothing() {
    if !is_asked_for() {
        return;
    }
    platform::sees_real_pixels();
    let mut app = App::start();
    for button in [Button::Minimise, Button::Maximise, Button::Close] {
        for sixths in SIXTHS {
            let how = format!("{button:?} at {sixths}/6");
            let (x, y) = button.at(&app.window, sixths);
            platform::moves_to(x, y);
            platform::presses();
            std::thread::sleep(CLICK);
            platform::moves_to(x, y + 200);
            platform::lets_go();
            std::thread::sleep(SETTLED);
            assert!(!app.is_over(), "{how}");
            assert!(!app.window.is_minimised(), "{how}");
            assert!(!app.window.is_maximised(), "{how}");
        }
    }
    println!("with a real mouse: checked");
}

/// The calls of the system, which have no safe form.
#[allow(unsafe_code)]
mod platform {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_BUTTON_BOUNDS, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindowVisible, IsZoomed, SM_CXSCREEN,
        SM_CYSCREEN, SW_MAXIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
        ShowWindow,
    };
    use windows_sys::core::BOOL;

    /// On the screen, in its pixels.
    #[derive(Clone, Copy, Debug)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }

    /// Else Windows tells this program of other places than the app.
    pub fn sees_real_pixels() {
        // SAFETY: the value is one of the system's. The second call in a program fails,
        // which is as good.
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    }

    #[derive(Clone, Copy)]
    pub struct Window(isize);

    impl Window {
        /// The one that the process shows.
        pub fn of(process: u32) -> Option<Self> {
            struct Search {
                process: u32,
                found: Option<isize>,
            }
            unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
                // SAFETY: it is the one below, which waits for this; the other calls take
                // any value, and `process` may be written to.
                unsafe {
                    let search = &mut *(search as *mut Search);
                    let mut process = 0;
                    GetWindowThreadProcessId(window, &raw mut process);
                    let mut title = [0; 16];
                    let length = GetWindowTextW(window, title.as_mut_ptr(), 16);
                    let title = title.get(..length.unsigned_abs() as usize);
                    // The toolkit has another one, without a title, that nobody sees.
                    let is_the_apps = title.is_some_and(|title| {
                        String::from_utf16_lossy(title).starts_with("reachshell")
                    });
                    if process == search.process && is_the_apps && IsWindowVisible(window) != 0 {
                        search.found = Some(window as isize);
                    }
                    i32::from(search.found.is_none())
                }
            }
            let mut search = Search {
                process,
                found: None,
            };
            // SAFETY: `look` is called only until this returns, and `search` lives longer.
            unsafe { EnumWindows(Some(look), (&raw mut search) as LPARAM) };
            search.found.map(Self)
        }

        fn handle(self) -> HWND {
            self.0 as HWND
        }

        pub fn place(&self) -> Rect {
            let mut place = RECT::default();
            // SAFETY: `place` may be written to.
            assert_ne!(unsafe { GetWindowRect(self.handle(), &raw mut place) }, 0);
            Rect {
                left: place.left,
                top: place.top,
                right: place.right,
                bottom: place.bottom,
            }
        }

        /// Where Windows draws minimise, maximise and close, together.
        pub fn buttons(&self) -> Rect {
            let mut all = RECT::default();
            // SAFETY: `all` may be written to and is as large as is said.
            let answer = unsafe {
                DwmGetWindowAttribute(
                    self.handle(),
                    DWMWA_CAPTION_BUTTON_BOUNDS as u32,
                    (&raw mut all).cast(),
                    size_of::<RECT>() as u32,
                )
            };
            assert_eq!(answer, 0, "no place of the buttons");
            let window = self.place();
            Rect {
                left: window.left + all.left,
                top: window.top + all.top,
                right: window.left + all.right,
                bottom: window.top + all.bottom,
            }
        }

        pub fn is_in_front(&self) -> bool {
            // SAFETY: the call takes nothing.
            unsafe { GetForegroundWindow() == self.handle() }
        }

        pub fn is_kept_on_top(&self) {
            let how = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            // SAFETY: the call takes any value.
            unsafe { SetWindowPos(self.handle(), HWND_TOPMOST, 0, 0, 0, 0, how) };
        }

        pub fn is_minimised(&self) -> bool {
            // SAFETY: the call takes any value.
            unsafe { IsIconic(self.handle()) != 0 }
        }

        pub fn is_maximised(&self) -> bool {
            // SAFETY: the call takes any value.
            unsafe { IsZoomed(self.handle()) != 0 }
        }

        pub fn is_restored(&self) {
            // SAFETY: the call takes any value. A minimised window that was maximised
            // needs it twice.
            unsafe {
                ShowWindow(self.handle(), SW_RESTORE);
                if IsZoomed(self.handle()) != 0 {
                    ShowWindow(self.handle(), SW_RESTORE);
                }
            }
        }

        pub fn is_made_maximised(&self) {
            // SAFETY: the call takes any value.
            unsafe { ShowWindow(self.handle(), SW_MAXIMIZE) };
        }
    }

    fn mouse(how: u32, dx: i32, dy: i32) {
        let mi = MOUSEINPUT {
            dx,
            dy,
            dwFlags: how,
            ..Default::default()
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        };
        // SAFETY: one input is handed over, and it is as large as is said.
        let sent = unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) };
        assert_eq!(sent, 1, "no mouse to be had");
        std::thread::sleep(Duration::from_millis(50));
    }

    pub fn moves_to(x: i32, y: i32) {
        // SAFETY: the calls take a number.
        let (width, height) =
            unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        // The middle of the pixel, in parts of the screen.
        let part = |at: i32, of: i32| (at * 65536 + 32768) / of;
        mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
            part(x, width),
            part(y, height),
        );
    }

    pub fn presses() {
        mouse(MOUSEEVENTF_LEFTDOWN, 0, 0);
    }

    pub fn lets_go() {
        mouse(MOUSEEVENTF_LEFTUP, 0, 0);
    }

    pub fn clicks(held: Duration) {
        presses();
        std::thread::sleep(held);
        lets_go();
    }
}
