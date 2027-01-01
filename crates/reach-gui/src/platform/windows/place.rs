//! Where the window is, against what the task bar leaves free.

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

/// Whether the whole window is in the work area of the screen it is on: nothing of it is
/// behind the task bar, at whichever edge that is, or off the screen. `None` if Windows
/// does not say.
pub(crate) fn is_all_in_sight(frame: &eframe::Frame) -> Option<bool> {
    is_in_the_work_area(super::window_of(frame)?)
}

#[allow(unsafe_code)]
fn is_in_the_work_area(window: isize) -> Option<bool> {
    let window = window as HWND;
    let mut place = RECT::default();
    let mut screen = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
        ..Default::default()
    };
    // SAFETY: the calls take any value for the window. `place` and `screen` may be written
    // to, `screen` says its own size, and nothing is kept of either.
    let are_known = unsafe {
        GetWindowRect(window, &raw mut place) != 0
            && GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &raw mut screen,
            ) != 0
    };
    let free = screen.rcWork;
    are_known.then_some(
        place.left >= free.left
            && place.top >= free.top
            && place.right <= free.right
            && place.bottom <= free.bottom,
    )
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
        SystemParametersInfoW,
    };

    use super::super::drawing::testing::stand_in;
    use super::*;

    /// With a window that nobody sees, by one pixel at each edge.
    #[allow(unsafe_code)]
    #[test]
    fn a_window_that_reaches_out_of_the_work_area_is_not_all_in_sight() {
        let (window, _) = stand_in();
        let (mut free, mut place) = (RECT::default(), RECT::default());
        // SAFETY: both may be written to.
        unsafe {
            let out = (&raw mut free).cast();
            assert_ne!(SystemParametersInfoW(SPI_GETWORKAREA, 0, out, 0), 0);
            assert_ne!(GetWindowRect(window as HWND, &raw mut place), 0);
        }
        let right = free.right - (place.right - place.left);
        let bottom = free.bottom - (place.bottom - place.top);
        for (x, y, is_in) in [
            (free.left, free.top, true),
            (right, bottom, true),
            (right, bottom + 1, false),
            (right + 1, bottom, false),
            (free.left - 1, free.top, false),
            (free.left, free.top - 1, false),
        ] {
            let how = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
            // SAFETY: the window is on this thread; null stands for no other window.
            unsafe { SetWindowPos(window as HWND, ptr::null_mut(), x, y, 0, 0, how) };
            assert_eq!(is_in_the_work_area(window), Some(is_in), "{x}, {y}");
        }
        assert_eq!(is_in_the_work_area(0), None);
    }
}
