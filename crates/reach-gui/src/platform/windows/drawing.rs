//! Draws the window while Windows keeps the toolkit's event loop from turning.
//!
//! While a menu of the window is open, or the mouse is held on a button of its title
//! bar, Windows runs a loop of its own inside the window's procedure, and the toolkit's
//! loop waits until that is over. What the toolkit relies on is lost there:
//!
//! - It asks for a frame with an *internal paint*, a `WM_PAINT` for a window of which no
//!   part is invalid. `PeekMessage` takes such a message off the queue also where it is
//!   told to leave it, so a loop that looks at a message before it takes it, which the
//!   one of a menu seems to do, never hands it to the window.
//! - The loop of a button takes messages of the mouse only, so nothing that was posted
//!   arrives, and no timer.
//!
//! What arrives in each of them is a message that another thread *sends*: Windows hands
//! it over whenever the thread of the window asks for a message, whichever it asks for.
//! So a thread sends one, to a window that nobody sees and that is there for nothing
//! else, and its procedure has Windows draw the app's window there and then, by making it
//! invalid. That is a whole frame of the toolkit's, with everything that goes with one:
//! the watch over the frames is told of it because it was drawn, and if the thread of the
//! window hangs, nothing arrives and nothing is drawn.

use std::io;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use wgpu::rwh::{HasWindowHandle as _, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GUI_INMENUMODE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE,
    GUITHREADINFO, GWLP_USERDATA, GetGUIThreadInfo, GetWindowLongPtrW, GetWindowThreadProcessId,
    HWND_MESSAGE, IsIconic, IsWindow, RegisterClassW, ReplyMessage, SendMessageW,
    SetWindowLongPtrW, WM_APP, WNDCLASSW,
};

use crate::window::Turns;

/// How often the window is drawn while a menu is open.
const BEAT: Duration = Duration::from_millis(250);

/// Has the window of this message window drawn.
const DRAW: u32 = WM_APP;

/// Draws the window of the app, which was just made on this thread, whenever a loop of
/// Windows keeps the toolkit from it. If that cannot be set up, the window is drawn by
/// the toolkit alone, and the watch over its frames ends a session that it cannot show.
pub(crate) fn keep_drawing(created: &eframe::CreationContext<'_>, turns: Arc<Turns>) {
    if let Ok(handle) = created.window_handle()
        && let RawWindowHandle::Win32(window) = handle.as_raw()
    {
        let _ = draw_from_outside(window.hwnd.get(), turns);
    }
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{RecvTimeoutError, channel};

    use windows_sys::Win32::Graphics::Gdi::{RDW_INTERNALPAINT, UpdateWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HTMINBUTTON, MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW, WM_LBUTTONUP,
        WM_NCLBUTTONDOWN, WM_PAINT, WS_CAPTION, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_VISIBLE,
    };

    use super::*;
    use crate::draw::scripted::live;

    const PATIENCE: Duration = Duration::from_secs(30);

    /// Counts how often the window is drawn.
    #[allow(unsafe_code)]
    unsafe extern "system" fn counts(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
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
    fn stand_in() -> (isize, &'static AtomicUsize) {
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

    /// The loop that Windows runs while the mouse is held on "minimise". Nobody holds one
    /// here: the window is told so, and that it was let go of elsewhere.
    #[allow(unsafe_code)]
    #[test]
    fn a_window_is_drawn_while_a_button_of_its_title_bar_is_held() {
        let (tell, told) = channel();
        let (ends, end) = channel();
        // Not joined: if Windows stays in its loop, the test fails and the thread goes
        // with the program.
        std::thread::spawn(move || {
            let (window, drawn) = stand_in();
            let turns = Arc::<Turns>::default();
            turns.turned(
                live(reach_app::Language::En, "anna").screen(),
                Instant::now(),
            );
            draw_from_outside(window, turns).unwrap();
            tell.send((window, drawn, drawn.load(Ordering::SeqCst)))
                .unwrap();
            // SAFETY: the window is on this thread, and the message has no pointer in it.
            unsafe { SendMessageW(window as HWND, WM_NCLBUTTONDOWN, HTMINBUTTON as WPARAM, 0) };
            let _ = ends.send(());
        });
        let (window, drawn, before) = told.recv_timeout(PATIENCE).unwrap();
        let limit = Instant::now() + PATIENCE;
        while drawn.load(Ordering::SeqCst) < before + 3 {
            assert!(Instant::now() < limit, "it is not drawn");
            let over = end.recv_timeout(Duration::from_millis(20));
            assert_eq!(over, Err(RecvTimeoutError::Timeout), "nothing held it");
        }
        let far_away: LPARAM = 0x7000_7000;
        // SAFETY: the message has no pointer in it, and may be posted from any thread.
        unsafe { PostMessageW(window as HWND, WM_LBUTTONUP, 0, far_away) };
        end.recv_timeout(PATIENCE).expect("the loop does not end");
    }
}
