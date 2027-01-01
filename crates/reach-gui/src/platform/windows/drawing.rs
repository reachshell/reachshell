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
//! mouse, and the toolkit does not come to draw. Whether the window can be had to draw from
//! in there is not settled. A window that stands in for the app, pressed by message, got
//! nothing that was sent or posted. The app itself, held with a real mouse, answered what
//! was sent to it (both in CI on Windows Server 2025, build 26100). So the window does not
//! rely on it and does not go in: it takes the press itself, holds the mouse for as long,
//! and does what the button says when it is let go on it.

use std::cell::Cell;
use std::io;
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, GUI_INMENUMODE, GUI_POPUPMENUMODE,
    GUI_SYSTEMMENUMODE, GUITHREADINFO, GWLP_USERDATA, GWLP_WNDPROC, GetGUIThreadInfo,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTCLOSE, HTMAXBUTTON, HTMINBUTTON,
    HWND_MESSAGE, IsIconic, IsWindow, IsZoomed, PostMessageW, RegisterClassW, ReplyMessage,
    SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SendMessageW, SetWindowLongPtrW,
    TITLEBARINFOEX, WM_APP, WM_CAPTURECHANGED, WM_GETTITLEBARINFOEX, WM_LBUTTONUP, WM_MOUSEFIRST,
    WM_MOUSELAST, WM_MOUSEMOVE, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_SYSCOMMAND, WNDCLASSW,
    WNDPROC,
};

use crate::platform::NotDrawn;
use crate::window::Turns;

/// How often the window is drawn while a menu is open.
const BEAT: Duration = Duration::from_millis(250);

/// Has the window of this message window drawn.
const DRAW: u32 = WM_APP;

/// In the `wparam` of a message of the mouse: its left button is down. `windows-sys` has it
/// in a feature that is for nothing else here.
const MK_LBUTTON: WPARAM = 1;

/// What Windows says of a button of the title bar that cannot be pressed
/// (`STATE_SYSTEM_UNAVAILABLE`) or is not there (`STATE_SYSTEM_INVISIBLE`). In a feature for
/// nothing else, too.
const CANNOT_BE_PRESSED: u32 = 0x1 | 0x8000;

/// Draws the window of the app, which was just made on this thread, also where Windows
/// keeps the toolkit from it. What cannot be set up is given back, the rest is, and the
/// watch over the frames ends a session that the window cannot show.
pub(crate) fn keep_drawing(
    created: &eframe::CreationContext<'_>,
    turns: Arc<Turns>,
) -> Vec<NotDrawn> {
    match super::window_of(created) {
        Some(window) => keep_drawn(window, turns),
        None => vec![NotDrawn::AtAHeldButton, NotDrawn::InAMenu],
    }
}

fn keep_drawn(window: isize, turns: Arc<Turns>) -> Vec<NotDrawn> {
    // The reasons are text of the system's, and are not shown.
    let presses = take_presses(window).err().map(|_| NotDrawn::AtAHeldButton);
    let draws = draw_from_outside(window, turns)
        .err()
        .map(|_| NotDrawn::InAMenu);
    presses.into_iter().chain(draws).collect()
}

/// The mouse was pressed on a button of the title bar and is held.
#[derive(Clone, Copy)]
struct Press {
    button: u32,
    /// Where that is on the screen, as Windows said at the press. Not asked again at the
    /// release: a press that was taken cannot be given back to Windows then, and without an
    /// answer the button would be dead.
    drawn: RECT,
    /// Where the window was. If it is elsewhere at the release, so is the button.
    window: [i32; 4],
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
/// to the toolkit, and so does a press on a button of which Windows does not say that it is
/// there. Windows does with that what it always does, and a click works. While such a
/// button is held, either the window is drawn from outside as with a menu, and a session
/// goes on in sight, or no frame comes and the watch over the frames ends it. Which of the
/// two was not tried with a session. Neither leaves one behind a window that shows nothing.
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
        (WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK, Some(button), before) => {
            // For a message of the title bar the place is on the screen.
            if let Some(drawn) = button_at(window, button, place_in(lparam)) {
                // SAFETY: the window is on this thread. Who held the mouse before is told.
                unsafe { SetCapture(window) };
                PRESS.set(Some(Press {
                    button,
                    drawn,
                    window: place_of(window),
                    was_left: false,
                }));
                return 0;
            }
            if before.is_some() {
                let_go();
            }
        }
        (WM_MOUSEFIRST..=WM_MOUSELAST, _, Some(press)) => {
            held(window, message, wparam, lparam, press);
            return 0;
        }
        // Windows does this when another window comes to the front or a menu opens, and
        // `let_go` does.
        (WM_CAPTURECHANGED, ..) => PRESS.set(None),
        _ => {}
    }
    of_the_toolkit(window, message, wparam, lparam)
}

/// The place in a message of the mouse, which is in two signed halves.
fn place_in(lparam: LPARAM) -> POINT {
    let half = |bits: isize| i32::from((bits & 0xFFFF) as u16 as i16);
    POINT {
        x: half(lparam),
        y: half(lparam >> 16),
    }
}

/// Nothing but zeros if Windows does not say.
#[allow(unsafe_code)]
fn place_of(window: HWND) -> [i32; 4] {
    let mut place = RECT::default();
    // SAFETY: `place` may be written to.
    unsafe { GetWindowRect(window, &raw mut place) };
    [place.left, place.top, place.right, place.bottom]
}

fn is_in(place: POINT, drawn: &RECT) -> bool {
    (drawn.left..drawn.right).contains(&place.x) && (drawn.top..drawn.bottom).contains(&place.y)
}

/// The mouse did something while it is held since `press`.
#[allow(unsafe_code)]
fn held(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, press: Press) {
    // For a window that holds the mouse the place is inside it.
    let mut mouse = place_in(lparam);
    // SAFETY: `mouse` may be written to. It is on the screen after this.
    unsafe { ClientToScreen(window, &raw mut mouse) };
    let is_on_it = || is_in(mouse, &press.drawn) && place_of(window) == press.window;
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
                let place = (mouse.y << 16 | mouse.x & 0xFFFF) as LPARAM;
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

/// Where that button is on the screen, if Windows says that it is there, can be pressed and
/// has this place in it. `None` for everything else, also for no answer, which leaves the
/// zeros.
///
/// Windows does not ask the window with `WM_NCHITTEST` where a button of the title bar
/// is, and the answer that it would get is of other places: for the three that are drawn
/// from 769, 816 and 862 to 909 it is 805 to 837, 840 to 872 and 873 to 907.
/// `DwmDefWindowProc` has no answer for a window like this. The one here has the left and
/// right edges where a press has them, to the pixel; the upper and lower ones were not
/// compared. All of that was seen in CI on Windows Server 2025, build 26100, at 100 and
/// 125 %, maximised and not; Windows 11 of that build gives `WM_NCHITTEST` the same kind of
/// answer. Windows 10 was not tried.
fn button_at(window: HWND, button: u32, place: POINT) -> Option<RECT> {
    let mut title_bar = TITLEBARINFOEX {
        cbSize: size_of::<TITLEBARINFOEX>() as u32,
        ..Default::default()
    };
    let out = (&raw mut title_bar) as LPARAM;
    of_the_toolkit(window, WM_GETTITLEBARINFOEX, 0, out);
    // The order is that of the system: the title, one that is not used, minimise,
    // maximise, help and close.
    let [_, _, minimise, maximise, _, close] = title_bar.rgrect;
    let [_, _, of_minimise, of_maximise, _, of_close] = title_bar.rgstate;
    let (drawn, state) = match button {
        HTMINBUTTON => (minimise, of_minimise),
        HTMAXBUTTON => (maximise, of_maximise),
        _ => (close, of_close),
    };
    (state & CANNOT_BE_PRESSED == 0 && is_in(place, &drawn)).then_some(drawn)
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
    // SAFETY: the procedure that was there, with what Windows called `title_bar` with, or
    // with what `button_at` has on its stack, which is whole and says its size. It is not
    // `None`: `title_bar` is called only where `take_presses` has put it, which then kept
    // what was there.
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
        HTCAPTION, WM_LBUTTONDOWN, WM_NCHITTEST, WM_PAINT, WS_CAPTION, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_POPUP,
        WS_SYSMENU, WS_VISIBLE,
    };

    use super::*;

    thread_local! {
        /// How many presses inside the window its own procedure got.
        pub(super) static PRESSES_INSIDE: Cell<usize> = const { Cell::new(0) };
        /// How many presses on its title bar its own procedure got while the answer is
        /// not the one that was recorded.
        pub(super) static PASSED_ON: Cell<usize> = const { Cell::new(0) };
        pub(super) static ANSWER: Cell<Answer> = const { Cell::new(Answer::Recorded) };
    }

    /// What the stand-in answers to `WM_GETTITLEBARINFOEX`.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(super) enum Answer {
        Recorded,
        /// Made up, as another Windows might.
        None,
        Empty,
        /// So far to the right.
        Shifted(i32),
        /// The recorded places, with this said of each button.
        Said(u32),
    }

    /// What Windows Server 2025 says of a window of the app's styles at 100 %, as seen in
    /// CI: where the buttons are in `WM_GETTITLEBARINFOEX`, which is also where it means
    /// them in a press and draws them, and what it answers to `WM_NCHITTEST`, which is
    /// elsewhere.
    /// The stand-in says the same, as its own title bar has other buttons.
    pub(super) const DRAWN: [(u32, i32, i32); 3] = [
        (HTMINBUTTON, 769, 816),
        (HTMAXBUTTON, 816, 862),
        (HTCLOSE, 862, 909),
    ];
    const ANSWERED: [(u32, i32, i32); 3] = [
        (HTMINBUTTON, 805, 838),
        (HTMAXBUTTON, 840, 873),
        (HTCLOSE, 873, 908),
    ];
    pub(super) const TOP: i32 = 100;
    pub(super) const BOTTOM: i32 = 130;

    /// Writes them where the sender has room for them.
    #[allow(unsafe_code)]
    fn says_where_its_buttons_are(out: LPARAM) {
        // SAFETY: the message has a pointer to that, from `button_at` in this program.
        let title_bar = unsafe { &mut *(out as *mut TITLEBARINFOEX) };
        let (by, state) = match ANSWER.get() {
            Answer::None => return,
            Answer::Shifted(by) => (by, 0),
            Answer::Said(state) => (0, state),
            Answer::Recorded | Answer::Empty => (0, 0),
        };
        for ((_, left, right), at) in DRAWN.into_iter().zip([2, 3, 5]) {
            let is_empty = ANSWER.get() == Answer::Empty;
            title_bar.rgstate[at] = state;
            title_bar.rgrect[at] = RECT {
                left: left + by,
                top: TOP,
                right: if is_empty { left } else { right + by },
                bottom: BOTTOM,
            };
        }
    }

    /// Counts how often the window is drawn.
    #[allow(unsafe_code)]
    unsafe extern "system" fn counts(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WM_NCHITTEST => {
                let x = i32::from(lparam as u16 as i16);
                let is_there = |&(_, left, right): &(u32, i32, i32)| (left..right).contains(&x);
                let button = ANSWERED.into_iter().find(is_there);
                return button.map_or(HTCAPTION, |(button, ..)| button) as LRESULT;
            }
            WM_GETTITLEBARINFOEX => {
                says_where_its_buttons_are(lparam);
                return 0;
            }
            WM_LBUTTONDOWN => PRESSES_INSIDE.set(PRESSES_INSIDE.get() + 1),
            // Not to Windows, whose loop would wait for the mouse.
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if ANSWER.get() != Answer::Recorded => {
                PASSED_ON.set(PASSED_ON.get() + 1);
                return 0;
            }
            _ => {}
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
    use windows_sys::Win32::Graphics::Gdi::{RDW_INTERNALPAINT, ScreenToClient};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, HTCLIENT, HTNOWHERE, MSG, PM_NOREMOVE, PM_REMOVE,
        PeekMessageW, SC_KEYMENU, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
        WM_CANCELMODE, WM_LBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_PAINT,
    };

    use super::testing::{ANSWER, Answer, BOTTOM, DRAWN, PASSED_ON, PRESSES_INSIDE, TOP, stand_in};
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
            assert_eq!(keep_drawn(window, turns), []);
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

    /// 0 is no window. The thread that draws does not mind, and ends at once.
    #[test]
    fn what_cannot_be_set_up_is_named_and_nothing_else() {
        let missing = keep_drawn(0, Arc::default());
        assert_eq!(missing, [NotDrawn::AtAHeldButton]);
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

    /// Somewhere on the screen, and what Windows has there in a message of the title bar.
    #[derive(Clone, Copy, Debug)]
    struct Place {
        x: i32,
        y: i32,
        has: u32,
    }

    /// The first pixel of a button, its left third, the middle, the right third and the
    /// last pixel.
    fn on(button: u32) -> [Place; 5] {
        let (_, left, right) = DRAWN.into_iter().find(|drawn| drawn.0 == button).unwrap();
        let width = right - left;
        [
            left,
            left + width / 6,
            left + width / 2,
            left + width * 5 / 6,
            right - 1,
        ]
        .map(|x| Place {
            x,
            y: i32::midpoint(TOP, BOTTOM),
            has: button,
        })
    }

    /// Inside the window, above it, and below the buttons.
    const ELSEWHERE: [Place; 3] = [
        Place {
            x: 300,
            y: 400,
            has: HTCLIENT,
        },
        Place {
            x: 790,
            y: 20,
            has: HTNOWHERE,
        },
        Place {
            x: 790,
            y: BOTTOM,
            has: HTCLIENT,
        },
    ];

    /// The mouse over a stand-in, as Windows tells of it: in messages of the inside if the
    /// window holds it, and else in those of the title bar.
    struct Mouse(isize);

    #[allow(unsafe_code)]
    impl Mouse {
        fn send(&self, message: u32, wparam: WPARAM, lparam: LPARAM) {
            // SAFETY: the window is on this thread, and the message has no pointer in it.
            unsafe { SendMessageW(self.0 as HWND, message, wparam, lparam) };
        }

        fn is_held(&self) -> bool {
            // SAFETY: the call takes nothing.
            unsafe { GetCapture() == self.0 as HWND }
        }

        /// As messages of the inside have it.
        fn inside(&self, place: Place) -> LPARAM {
            let (x, y) = (place.x, place.y);
            let mut point = POINT { x, y };
            // SAFETY: `point` may be written to.
            unsafe { ScreenToClient(self.0 as HWND, &raw mut point) };
            (point.y << 16 | point.x & 0xFFFF) as LPARAM
        }

        fn is_pressed(&self, message: u32, place: Place) {
            let at = (place.y << 16 | place.x) as LPARAM;
            self.send(message, place.has as WPARAM, at);
            assert!(commands(self.0).is_empty(), "before it is let go");
        }

        /// With its button down.
        fn moves_to(&self, place: Place) {
            if self.is_held() {
                self.send(WM_MOUSEMOVE, MK_LBUTTON, self.inside(place));
            } else {
                self.send(WM_NCMOUSEMOVE, place.has as WPARAM, 0);
            }
        }

        fn is_let_go(&self, place: Place) -> Vec<u32> {
            if self.is_held() {
                self.send(WM_LBUTTONUP, 0, self.inside(place));
            } else {
                self.send(WM_NCLBUTTONUP, place.has as WPARAM, 0);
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

    /// Wherever on the button, as it is drawn. The app itself is pressed in
    /// `tests/title_bar.rs`.
    #[test]
    fn a_held_button_of_the_title_bar_keeps_nobody() {
        with_a_mouse(|mouse| {
            for (button, does) in BUTTONS {
                for place in on(button) {
                    for message in [WM_NCLBUTTONDOWN, WM_NCLBUTTONDBLCLK] {
                        mouse.is_pressed(message, place);
                        assert_eq!(mouse.is_let_go(place), [does], "{place:?}");
                        assert!(mouse.is_let_go(place).is_empty(), "twice");
                    }
                    for other in on(button) {
                        mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                        mouse.moves_to(other);
                        assert_eq!(mouse.is_let_go(other), [does], "{place:?}, {other:?}");
                    }
                }
            }
        });
    }

    /// Else such a button would be dead while the window goes on being drawn, and the watch
    /// over its frames would have nothing to end. With Windows' own handling a click works.
    /// This shows only that the press is passed on, and not what Windows does with it.
    #[test]
    fn a_press_on_a_button_that_windows_does_not_place_there_is_left_to_windows() {
        with_a_mouse(|mouse| {
            for answer in [
                Answer::None,
                Answer::Empty,
                Answer::Shifted(300),
                Answer::Shifted(-300),
                Answer::Said(0x1),
                Answer::Said(0x8000),
            ] {
                for (button, does) in BUTTONS {
                    let [_, _, place, ..] = on(button);
                    for message in [WM_NCLBUTTONDOWN, WM_NCLBUTTONDBLCLK] {
                        ANSWER.set(answer);
                        PASSED_ON.set(0);
                        mouse.is_pressed(message, place);
                        assert_eq!(PASSED_ON.get(), 1, "{answer:?}, {place:?}");
                        assert!(!mouse.is_held(), "{answer:?}, {place:?}");
                        assert!(mouse.is_let_go(place).is_empty(), "Windows does it");
                        // Also if the end of the press before was not told.
                        ANSWER.set(Answer::Recorded);
                        mouse.is_pressed(message, place);
                        assert!(mouse.is_held());
                        ANSWER.set(answer);
                        mouse.is_pressed(message, place);
                        assert_eq!(PASSED_ON.get(), 2, "{answer:?}, {place:?}");
                        assert!(!mouse.is_held(), "{answer:?}, {place:?}");
                    }
                    // What is usable is taken, and needs no second answer at the release.
                    ANSWER.set(Answer::Recorded);
                    mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                    ANSWER.set(answer);
                    assert_eq!(mouse.is_let_go(place), [does], "{answer:?}, {place:?}");
                }
            }
        });
    }

    /// The button is no longer where it was pressed.
    #[allow(unsafe_code)]
    #[test]
    fn a_press_does_nothing_if_the_window_has_moved_meanwhile() {
        with_a_mouse(|mouse| {
            for (step, (button, _)) in (1..).zip(BUTTONS) {
                let [_, _, place, ..] = on(button);
                mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                let how = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                let window = mouse.0 as HWND;
                // SAFETY: the window is on this thread; null stands for no other window.
                unsafe { SetWindowPos(window, ptr::null_mut(), step, 0, 0, 0, how) };
                assert!(mouse.is_let_go(place).is_empty(), "{place:?}");
            }
        });
    }

    /// As in every window, but for the way back, on which an ordinary one counts it again.
    #[test]
    fn a_press_that_was_slid_off_its_button_does_nothing() {
        with_a_mouse(|mouse| {
            for (button, _) in BUTTONS {
                let others = BUTTONS.into_iter().filter(|(other, _)| *other != button);
                let others = others.flat_map(|(other, _)| on(other));
                let [place, ..] = on(button);
                for off in others.chain(ELSEWHERE) {
                    mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                    assert!(mouse.is_let_go(off).is_empty(), "straight to {off:?}");
                    mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                    mouse.moves_to(off);
                    mouse.moves_to(place);
                    assert!(mouse.is_let_go(place).is_empty(), "{off:?} and back");
                }
            }
        });
    }

    /// Windows sends `WM_CANCELMODE` to the window that holds the mouse when another one
    /// comes to the front, as with Alt+Tab, and its own answer to that takes the mouse
    /// away (seen in CI with a real mouse and keyboard). The next press inside is the
    /// app's again, also if the mouse has not moved in between.
    #[test]
    fn a_press_is_forgotten_when_another_window_comes_to_the_front() {
        with_a_mouse(|mouse| {
            for (button, _) in BUTTONS {
                for place in on(button) {
                    mouse.is_pressed(WM_NCLBUTTONDOWN, place);
                    mouse.send(WM_CANCELMODE, 0, 0);
                    assert!(mouse.is_let_go(place).is_empty(), "{place:?}");
                    let before = PRESSES_INSIDE.get();
                    mouse.send(WM_LBUTTONDOWN, MK_LBUTTON, 0);
                    assert_eq!(PRESSES_INSIDE.get(), before + 1, "{place:?}");
                    mouse.send(WM_LBUTTONUP, 0, 0);
                }
            }
        });
    }

    /// Else the app would get nothing of the mouse any more.
    #[test]
    fn a_mouse_that_was_let_go_unseen_is_not_held() {
        with_a_mouse(|mouse| {
            let [place, ..] = on(HTCLOSE);
            mouse.is_pressed(WM_NCLBUTTONDOWN, place);
            assert!(mouse.is_held());
            mouse.send(WM_MOUSEMOVE, 0, mouse.inside(place));
            assert!(!mouse.is_held());
            assert!(mouse.is_let_go(place).is_empty());
        });
    }
}
