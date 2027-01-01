//! Keeps the window drawn where Windows would keep the toolkit's event loop from
//! turning, which it does in loops of its own inside the window's procedure.
//!
//! **The loop of a menu.** The toolkit asks for a frame with an *internal paint*, a
//! `WM_PAINT` for a window of which no part is invalid. `PeekMessage` takes such a message
//! off the queue also where it is told to leave it, so a loop that looks at a message
//! before it takes it never hands it to the window. What arrives there is a message that
//! another thread *sends*. So a thread sends one, to a window that nobody sees and that is
//! there for nothing else, and its procedure has Windows draw the app's window there and
//! then, by making it invalid. That is a whole frame of the toolkit's: the watch over the
//! frames is told of it because it was drawn, and if the thread of the window hangs,
//! nothing arrives and nothing is drawn.
//!
//! **The loop of a button of the title bar**, while the mouse is held on it, waits for the
//! mouse and lets nothing else through, sent or posted (seen on Windows in CI). Nothing can
//! be drawn from in there, so the window does not go in: it takes the press itself, holds
//! the mouse for as long, and does what the button says when it is let go on it.

use std::cell::Cell;
use std::io;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, GUI_INMENUMODE, GUI_POPUPMENUMODE,
    GUI_SYSTEMMENUMODE, GUITHREADINFO, GWLP_USERDATA, GWLP_WNDPROC, GetGUIThreadInfo,
    GetMessagePos, GetWindowLongPtrW, GetWindowThreadProcessId, HTCLOSE, HTMAXBUTTON, HTMINBUTTON,
    HWND_MESSAGE, IsIconic, IsWindow, IsZoomed, PostMessageW, RegisterClassW, ReplyMessage,
    SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SendMessageW, SetWindowLongPtrW, WM_APP,
    WM_CAPTURECHANGED, WM_LBUTTONUP, WM_MOUSEFIRST, WM_MOUSELAST, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_SYSCOMMAND, WNDCLASSW, WNDPROC,
};

use crate::window::Turns;

/// How often the window is drawn while a menu is open.
const BEAT: Duration = Duration::from_millis(250);

/// Has the window of this message window drawn.
const DRAW: u32 = WM_APP;

/// In the `wparam` of a message of the mouse: its left button is down. `windows-sys` has it
/// in a feature that is for nothing else here.
const MK_LBUTTON: WPARAM = 1;

/// Draws the window of the app, which was just made on this thread, also where Windows
/// keeps the toolkit from it. If a part of that cannot be set up, the others are, and the
/// watch over the frames ends a session that the window cannot show.
pub(crate) fn keep_drawing(
    created: &eframe::CreationContext<'_>,
    turns: Arc<Turns>,
) -> io::Result<()> {
    let window = super::window_of(created).ok_or(io::ErrorKind::NotFound)?;
    keep_drawn(window, turns)
}

fn keep_drawn(window: isize, turns: Arc<Turns>) -> io::Result<()> {
    let (presses, draws) = (take_presses(window), draw_from_outside(window, turns));
    presses.and(draws)
}

/// The mouse was pressed on a button of the title bar and is held.
#[derive(Clone, Copy)]
struct Press {
    button: u32,
    /// Whether the mouse was anywhere else meanwhile. Then nothing comes of it.
    was_left: bool,
}

thread_local! {
    /// The procedure that the toolkit gave its window. There is one window on the thread.
    static OF_THE_TOOLKIT: Cell<WNDPROC> = const { Cell::new(None) };
    static PRESS: Cell<Option<Press>> = const { Cell::new(None) };
}

/// Puts [`title_bar`] before the procedure of the window, which is on this thread.
#[allow(unsafe_code)]
fn take_presses(window: isize) -> io::Result<()> {
    let ours = title_bar as *const () as isize;
    // SAFETY: the window is on this thread, so nothing calls its procedure meanwhile, and
    // `title_bar` is a window procedure of this program, which stays loaded.
    let before = unsafe { SetWindowLongPtrW(window as HWND, GWLP_WNDPROC, ours) };
    if before == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: what Windows gives back for this index is the procedure that was there. It is
    // not 0, and a `WNDPROC` is the same in size and form.
    OF_THE_TOOLKIT.set(unsafe { std::mem::transmute::<isize, WNDPROC>(before) });
    Ok(())
}

/// What the buttons of the title bar do, without the loop of Windows. Everything else goes
/// to the toolkit.
///
/// As in that loop, the window holds the mouse from the press on. Without that Windows
/// tells it nothing of a mouse that is held outside it, and nothing of its own accord when
/// another window comes to the front, and the button stays lit after a release outside (all
/// seen on Windows in CI). With it all of the mouse comes here until it is let go, and
/// Windows takes the hold back with a message.
#[allow(unsafe_code)]
unsafe extern "system" fn title_bar(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let button = u32::try_from(wparam)
        .ok()
        .filter(|place| [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].contains(place));
    match (message, button, PRESS.get()) {
        (WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK, Some(button), _) => {
            // SAFETY: the window is on this thread. Who held the mouse before is told.
            unsafe { SetCapture(window) };
            PRESS.set(Some(Press {
                button,
                was_left: false,
            }));
            return 0;
        }
        (WM_MOUSEFIRST..=WM_MOUSELAST, _, Some(press)) => {
            held(window, message, wparam, press);
            return 0;
        }
        // Windows does this when another window comes to the front or a menu opens, and
        // `let_go` does.
        (WM_CAPTURECHANGED, ..) => PRESS.set(None),
        _ => {}
    }
    of_the_toolkit(window, message, wparam, lparam)
}

/// The mouse did something while it is held since `press`.
#[allow(unsafe_code)]
fn held(window: HWND, message: u32, wparam: WPARAM, press: Press) {
    // SAFETY: the call takes nothing. It is where the mouse was for this message, on the
    // screen and in the form of an `LPARAM`.
    let place = unsafe { GetMessagePos() }.cast_signed() as LPARAM;
    let is_on_it = || {
        let hit = of_the_toolkit(window, WM_NCHITTEST, 0, place);
        u32::try_from(hit) == Ok(press.button)
    };
    match message {
        WM_LBUTTONUP => {
            let counts = !press.was_left && is_on_it();
            let_go();
            if counts {
                let does = match press.button {
                    HTMINBUTTON => SC_MINIMIZE,
                    HTCLOSE => SC_CLOSE,
                    // SAFETY: the call takes any value.
                    _ if unsafe { IsZoomed(window) } != 0 => SC_RESTORE,
                    _ => SC_MAXIMIZE,
                };
                // SAFETY: the message has no pointer in it: the command, and where the
                // mouse is.
                unsafe { PostMessageW(window, WM_SYSCOMMAND, does as WPARAM, place) };
            }
        }
        // It was let go and the window was not told.
        WM_MOUSEMOVE if wparam & MK_LBUTTON == 0 => let_go(),
        WM_MOUSEMOVE if !press.was_left && !is_on_it() => {
            PRESS.set(Some(Press {
                was_left: true,
                ..press
            }));
        }
        _ => {}
    }
}

/// Gives the mouse back, of which Windows tells [`title_bar`] in the same call.
#[allow(unsafe_code)]
fn let_go() {
    // SAFETY: the call takes nothing.
    unsafe { ReleaseCapture() };
    // Also if the window did not hold it: else it would get nothing of the mouse any more.
    PRESS.set(None);
}

#[allow(unsafe_code)]
fn of_the_toolkit(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the procedure that was there, with what Windows called `title_bar` with or a
    // message without a pointer in it. It is not `None`: `title_bar` is called only where
    // `take_presses` has put it, which then kept what was there.
    unsafe { CallWindowProcW(OF_THE_TOOLKIT.get(), window, message, wparam, lparam) }
}

/// On the thread of the window.
fn draw_from_outside(window: isize, turns: Arc<Turns>) -> io::Result<()> {
    let asks = message_window(window)?;
    std::thread::Builder::new()
        .name("draw the window".to_owned())
        .spawn(move || {
            let mut menu_was_open = false;
            while exists(window) {
                let menu_is_open = has_menu_open(window);
                // Once more after the menu: what was asked for just before is lost too.
                let stands = menu_is_open || menu_was_open || turns.are_stuck(Instant::now());
                if stands && !is_minimised(window) {
                    ask(asks);
                }
                menu_was_open = menu_is_open;
                std::thread::sleep(BEAT);
            }
        })
        .map(drop)
}

/// A window for messages only, which is never on a screen, on this thread and until it
/// ends. It has `window` drawn when it is asked.
#[allow(unsafe_code)]
fn message_window(window: isize) -> io::Result<isize> {
    let name: Vec<u16> = "reachshell draws\0".encode_utf16().collect();
    // SAFETY: null stands for the program itself, which stays loaded.
    let program = unsafe { GetModuleHandleW(ptr::null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(draws),
        hInstance: program,
        lpszClassName: name.as_ptr(),
        ..Default::default()
    };
    // SAFETY: `class` is whole, its name ends with a zero, and both live past the call,
    // which keeps copies. The procedure is a function of this program. That the class is
    // there already is no harm: it is this one.
    unsafe { RegisterClassW(&raw const class) };
    // SAFETY: the name ends with a zero and lives past the call; null stands for no title,
    // no menu and nothing to hand over, and the parent is the one for message windows.
    let asks = unsafe {
        CreateWindowExW(
            0,
            name.as_ptr(),
            ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            ptr::null_mut(),
            program,
            ptr::null(),
        )
    };
    if asks.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the window was made just now, on this thread. The value is a number to
    // Windows, and to `draws` the window to draw.
    unsafe { SetWindowLongPtrW(asks, GWLP_USERDATA, window) };
    Ok(asks as isize)
}

/// The procedure of the message window.
#[allow(unsafe_code)]
unsafe extern "system" fn draws(
    asks: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message != DRAW {
        // SAFETY: what Windows called this with, handed on as it came.
        return unsafe { DefWindowProcW(asks, message, wparam, lparam) };
    }
    // SAFETY: a number is read that `message_window` put there, or 0.
    let window = unsafe { GetWindowLongPtrW(asks, GWLP_USERDATA) };
    // For 0 Windows would draw every window there is.
    if window != 0 {
        // SAFETY: the call takes a number. The sender goes on, and the frame is not one
        // that is drawn inside somebody's `SendMessage`, in which COM refuses calls.
        unsafe { ReplyMessage(0) };
        // SAFETY: null stands for the whole window. The handle is that of the app's
        // window, which is on this thread, or of none any more, and then the call fails.
        // It calls the procedure of that window, which the toolkit has made for being
        // called inside another call: it then puts the frame off.
        unsafe {
            RedrawWindow(
                window as HWND,
                ptr::null(),
                ptr::null_mut(),
                RDW_INVALIDATE | RDW_UPDATENOW,
            )
        };
    }
    0
}

/// Returns once the thread of the window has begun with it, so that no more than one
/// waits for a window that hangs.
#[allow(unsafe_code)]
fn ask(asks: isize) {
    // SAFETY: the message is one of this program's and has nothing in it. A window that is
    // gone is an error, which changes nothing.
    unsafe { SendMessageW(asks as HWND, DRAW, 0, 0) };
}

#[allow(unsafe_code)]
fn exists(window: isize) -> bool {
    // SAFETY: the call takes any value and says whether it names a window.
    unsafe { IsWindow(window as HWND) != 0 }
}

/// A minimised window is not drawn, and the toolkit looks after it by itself.
#[allow(unsafe_code)]
fn is_minimised(window: isize) -> bool {
    // SAFETY: the call takes any value, and says no of what names no window.
    unsafe { IsIconic(window as HWND) != 0 }
}

/// Whether the thread of this window is in the loop of a menu. So it is also after the
/// first Esc, when the menu of Alt+Space is gone from the screen.
#[allow(unsafe_code)]
fn has_menu_open(window: isize) -> bool {
    let Ok(size) = u32::try_from(size_of::<GUITHREADINFO>()) else {
        return false;
    };
    let mut info = GUITHREADINFO {
        cbSize: size,
        ..Default::default()
    };
    // SAFETY: null says that the number of the process is not wanted. Of what names no
    // window the thread is 0.
    let thread = unsafe { GetWindowThreadProcessId(window as HWND, ptr::null_mut()) };
    // SAFETY: `info` is a whole structure that says its own size and may be written to,
    // and the call keeps nothing of it.
    let is_known = thread != 0 && unsafe { GetGUIThreadInfo(thread, &raw mut info) } != 0;
    is_known && info.flags & (GUI_INMENUMODE | GUI_SYSTEMMENUMODE | GUI_POPUPMENUMODE) != 0
}

/// A window in the place of the app's, for the tests here and beside.
#[cfg(test)]
pub(super) mod testing {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windows_sys::Win32::Graphics::Gdi::UpdateWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTCLIENT, WM_PAINT, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_VISIBLE,
    };

    use super::*;

    thread_local! {
        /// What the stand-in says of the place where the mouse is.
        pub(super) static UNDER_THE_MOUSE: Cell<u32> = const { Cell::new(HTCLIENT) };
    }

    /// Counts how often the window is drawn.
    #[allow(unsafe_code)]
    unsafe extern "system" fn counts(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_NCHITTEST {
            return UNDER_THE_MOUSE.get() as LRESULT;
        }
        if message == WM_PAINT {
            // SAFETY: `stand_in` put a reference there that lives for ever, or it is 0.
            let drawn = unsafe {
                let drawn = GetWindowLongPtrW(window, GWLP_USERDATA) as *const AtomicUsize;
                drawn.as_ref()
            };
            if let Some(drawn) = drawn {
                drawn.fetch_add(1, Ordering::SeqCst);
            }
        }
        // SAFETY: what Windows called this with, handed on as it came.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// A window on this thread in the place of the app's. Windows takes it for visible and
    /// draws it, and nobody sees it: it is a layered one that was never given a picture.
    #[allow(unsafe_code)]
    pub(crate) fn stand_in() -> (isize, &'static AtomicUsize) {
        let name: Vec<u16> = "reachshell test\0".encode_utf16().collect();
        let drawn: &'static AtomicUsize = Box::leak(Box::default());
        // SAFETY: as in `message_window`; the reference that is kept lives for ever.
        unsafe {
            let program = GetModuleHandleW(ptr::null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(counts),
                hInstance: program,
                lpszClassName: name.as_ptr(),
                ..Default::default()
            };
            RegisterClassW(&raw const class);
            let window = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                name.as_ptr(),
                ptr::null(),
                WS_POPUP | WS_VISIBLE | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                0,
                0,
                200,
                100,
                ptr::null_mut(),
                ptr::null_mut(),
                program,
                ptr::null(),
            );
            assert!(!window.is_null(), "{}", io::Error::last_os_error());
            SetWindowLongPtrW(window, GWLP_USERDATA, ptr::from_ref(drawn) as isize);
            UpdateWindow(window);
            (window as isize, drawn)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::{RecvTimeoutError, channel};

    use reach_app::{Language, Screen};
    use windows_sys::Win32::Graphics::Gdi::RDW_INTERNALPAINT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, HTCAPTION, HTCLIENT, HTNOWHERE, MSG, PM_NOREMOVE, PM_REMOVE,
        PeekMessageW, SC_KEYMENU, WM_CANCELMODE, WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_PAINT,
    };

    use super::testing::{UNDER_THE_MOUSE, stand_in};
    use super::*;
    use crate::draw::scripted::every_screen;

    const PATIENCE: Duration = Duration::from_secs(30);

    /// Why the toolkit's own way of asking comes to nothing in the loop of a menu, and why
    /// this one does not.
    #[allow(unsafe_code)]
    #[test]
    fn a_frame_asked_for_as_the_toolkit_does_is_lost_to_whoever_only_looks() {
        let (window, drawn) = stand_in();
        let asks = message_window(window).unwrap();
        let before = drawn.load(Ordering::SeqCst);
        let mut message = MSG::default();
        // SAFETY: the window is on this thread, and `message` may be written to.
        let (is_there, is_left) = unsafe {
            let window = window as HWND;
            RedrawWindow(window, ptr::null(), ptr::null_mut(), RDW_INTERNALPAINT);
            let message = &raw mut message;
            let peek = |how| PeekMessageW(message, window, WM_PAINT, WM_PAINT, how) != 0;
            (peek(PM_NOREMOVE), peek(PM_REMOVE))
        };
        assert!(is_there, "nothing was asked for");
        assert!(!is_left, "it is there still");
        assert_eq!(drawn.load(Ordering::SeqCst), before);
        ask(asks);
        assert_eq!(drawn.load(Ordering::SeqCst), before + 1);
    }

    /// The loop of a menu, for real and without a menu on the screen: as after Alt+Space
    /// and one Esc, or after F10 in a window that has no menus.
    #[allow(unsafe_code)]
    #[test]
    fn a_window_is_drawn_while_windows_is_in_the_loop_of_a_menu() {
        let (tell, told) = channel();
        let (ends, end) = channel();
        // Not joined: if Windows stays in its loop, the test fails and the thread goes
        // with the program.
        std::thread::spawn(move || {
            let (window, drawn) = stand_in();
            // Never stuck: only the menu is a reason to draw.
            draw_from_outside(window, Arc::default()).unwrap();
            tell.send((window, drawn, drawn.load(Ordering::SeqCst)))
                .unwrap();
            // SAFETY: the window is on this thread, and the message has no pointer in it.
            unsafe { SendMessageW(window as HWND, WM_SYSCOMMAND, SC_KEYMENU as WPARAM, 0) };
            let _ = ends.send(());
        });
        let (window, drawn, before) = told.recv_timeout(PATIENCE).unwrap();
        let limit = Instant::now() + PATIENCE;
        while drawn.load(Ordering::SeqCst) < before + 3 {
            assert!(Instant::now() < limit, "it is not drawn");
            let over = end.recv_timeout(Duration::from_millis(20));
            assert_eq!(over, Err(RecvTimeoutError::Timeout), "there is no loop");
        }
        // SAFETY: the message has nothing in it, and may be posted from any thread.
        unsafe { PostMessageW(window as HWND, WM_CANCELMODE, 0, 0) };
        end.recv_timeout(PATIENCE).expect("the loop does not end");
    }

    /// A window that is not run through is drawn without any menu, and the buttons of its
    /// title bar are taken: all that the app sets up, on the thread of a window that
    /// does nothing but take its messages.
    #[allow(unsafe_code)]
    #[test]
    fn a_window_that_is_stuck_is_drawn_and_its_title_bar_is_taken() {
        let (tell, told) = channel();
        // Not joined: it is over with the program.
        std::thread::spawn(move || {
            let (window, drawn) = stand_in();
            let (_, app) = every_screen(Language::En)
                .into_iter()
                .find(|(_, app)| matches!(app.screen(), Screen::Live(_)))
                .unwrap();
            let turns = Arc::<Turns>::default();
            turns.turned(app.screen(), Instant::now());
            keep_drawn(window, turns).unwrap();
            // SAFETY: the call reads a number of a window on this thread.
            let takes = unsafe { GetWindowLongPtrW(window as HWND, GWLP_WNDPROC) };
            assert_eq!(takes, title_bar as *const () as isize);
            tell.send((drawn, drawn.load(Ordering::SeqCst))).unwrap();
            let mut message = MSG::default();
            // SAFETY: `message` may be written to, and is handed on as it came.
            unsafe {
                while GetMessageW(&raw mut message, ptr::null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&raw const message);
                }
            }
        });
        let (drawn, before) = told.recv_timeout(PATIENCE).unwrap();
        let limit = Instant::now() + PATIENCE;
        while drawn.load(Ordering::SeqCst) < before + 3 {
            assert!(Instant::now() < limit, "it is not drawn");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn what_cannot_be_set_up_is_an_error() {
        assert!(take_presses(0).is_err());
        assert!(keep_drawn(0, Arc::default()).is_err());
    }

    /// What the window was told to do since the last call.
    #[allow(unsafe_code)]
    fn commands(window: isize) -> Vec<u32> {
        let mut all = Vec::new();
        let mut message = MSG::default();
        // SAFETY: the window is on this thread, and `message` may be written to.
        while unsafe {
            let (only, out) = (WM_SYSCOMMAND, &raw mut message);
            PeekMessageW(out, window as HWND, only, only, PM_REMOVE)
        } != 0
        {
            all.push(u32::try_from(message.wParam).unwrap());
        }
        all
    }

    /// The mouse over a stand-in, as Windows tells of it: in messages of the inside if the
    /// window holds it, and else in those of the title bar.
    struct Mouse(isize);

    #[allow(unsafe_code)]
    impl Mouse {
        fn send(&self, message: u32, wparam: WPARAM) {
            // SAFETY: the window is on this thread, and the message has no pointer in it.
            unsafe { SendMessageW(self.0 as HWND, message, wparam, 0) };
        }

        fn is_held(&self) -> bool {
            // SAFETY: the call takes nothing.
            unsafe { GetCapture() == self.0 as HWND }
        }

        fn is_pressed_on(&self, button: u32) {
            UNDER_THE_MOUSE.set(button);
            self.send(WM_NCLBUTTONDOWN, button as WPARAM);
            assert!(commands(self.0).is_empty(), "before it is let go");
        }

        /// With its button down.
        fn moves_to(&self, place: u32) {
            UNDER_THE_MOUSE.set(place);
            if self.is_held() {
                self.send(WM_MOUSEMOVE, MK_LBUTTON);
            } else {
                self.send(WM_NCMOUSEMOVE, place as WPARAM);
            }
        }

        fn is_let_go_on(&self, place: u32) -> Vec<u32> {
            UNDER_THE_MOUSE.set(place);
            if self.is_held() {
                self.send(WM_LBUTTONUP, 0);
            } else {
                self.send(WM_NCLBUTTONUP, place as WPARAM);
            }
            commands(self.0)
        }
    }

    const BUTTONS: [(u32, u32); 3] = [
        (HTMINBUTTON, SC_MINIMIZE),
        (HTMAXBUTTON, SC_MAXIMIZE),
        (HTCLOSE, SC_CLOSE),
    ];

    /// On a thread of its own, which is not joined: without [`take_presses`] the first
    /// press does not come back (seen in CI). Windows waits for the mouse in there, and no
    /// window of the thread is drawn.
    fn with_a_mouse(does: impl FnOnce(&Mouse) + Send + 'static) {
        let (tell, told) = channel();
        std::thread::spawn(move || {
            let (window, _) = stand_in();
            take_presses(window).unwrap();
            does(&Mouse(window));
            tell.send(()).unwrap();
        });
        told.recv_timeout(PATIENCE)
            .expect("the press keeps it, or the test failed");
    }

    #[test]
    fn a_held_button_of_the_title_bar_keeps_nobody() {
        with_a_mouse(|mouse| {
            for (button, does) in BUTTONS {
                mouse.is_pressed_on(button);
                mouse.moves_to(button);
                assert_eq!(mouse.is_let_go_on(button), [does]);
                assert!(mouse.is_let_go_on(button).is_empty(), "twice");
                // The second press of a double click.
                mouse.send(WM_NCLBUTTONDBLCLK, button as WPARAM);
                assert_eq!(mouse.is_let_go_on(button), [does]);
            }
        });
    }

    /// As in every window, but for the way back, on which an ordinary one counts it again.
    #[test]
    fn a_press_that_was_slid_off_its_button_does_nothing() {
        with_a_mouse(|mouse| {
            for (button, _) in BUTTONS {
                for place in [HTCLIENT, HTNOWHERE, HTCAPTION] {
                    mouse.is_pressed_on(button);
                    assert!(mouse.is_let_go_on(place).is_empty(), "straight off");
                    mouse.is_pressed_on(button);
                    mouse.moves_to(place);
                    mouse.moves_to(button);
                    assert!(mouse.is_let_go_on(button).is_empty(), "and back");
                }
            }
        });
    }

    /// Windows sends `WM_CANCELMODE` to the window that holds the mouse when another one
    /// comes to the front, as with Alt+Tab, and its own answer to that takes the mouse
    /// away (seen in CI with a real mouse and keyboard).
    #[test]
    fn a_press_is_forgotten_when_another_window_comes_to_the_front() {
        with_a_mouse(|mouse| {
            for (button, _) in BUTTONS {
                mouse.is_pressed_on(button);
                mouse.send(WM_CANCELMODE, 0);
                assert!(mouse.is_let_go_on(button).is_empty(), "{button}");
            }
        });
    }

    /// Else the app would get nothing of the mouse any more.
    #[test]
    fn a_mouse_that_was_let_go_unseen_is_not_held() {
        with_a_mouse(|mouse| {
            mouse.is_pressed_on(HTCLOSE);
            assert!(mouse.is_held());
            mouse.send(WM_MOUSEMOVE, 0);
            assert!(!mouse.is_held());
            assert!(mouse.is_let_go_on(HTCLOSE).is_empty());
        });
    }
}
