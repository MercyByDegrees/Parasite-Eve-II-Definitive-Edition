//! The launcher is a fixed-size window. During a native title-bar drag the
//! compositor can move its last frame without a new OpenGL present at each
//! mouse event. Let the normal paint path run again as soon as the drag ends.
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{InvalidateRect, ValidateRect},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCDESTROY, WM_PAINT, WM_SIZE},
    },
};

pub(super) fn install(hwnd: isize) {
    // SAFETY: the launcher calls this on the owner thread with its own HWND.
    // No borrowed data is retained. Failure simply leaves normal painting on.
    unsafe { SetWindowSubclass(hwnd as HWND, Some(on_message), 1, 0) };
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    moving: usize,
) -> LRESULT {
    // SAFETY: the subclass manager supplies the live HWND and message.
    // Updating the same (callback, id) pair stores one flag for this HWND.
    // A null rectangle means the entire client area.
    unsafe {
        match message {
            WM_ENTERSIZEMOVE => {
                SetWindowSubclass(hwnd, Some(on_message), id, 1);
            }
            WM_PAINT if moving != 0 && ValidateRect(hwnd, std::ptr::null()) != 0 => return 0,
            // A different DPI or actual size requires a fresh buffer even
            // partway through a move between monitors.
            WM_EXITSIZEMOVE | WM_DPICHANGED | WM_SIZE if moving != 0 => {
                SetWindowSubclass(hwnd, Some(on_message), id, 0);
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(on_message), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, w, l)
    }
}

#[test]
fn move_state_ends_on_drop_resize_or_dpi_change() {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::{
        Shell::SUBCLASSPROC,
        WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SendMessageW, WS_POPUP},
    };
    // The legacy system comctl32 exports this helper by ordinal. Use the
    // Windows SDK import library for the test, as the launcher targets x86.
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn GetWindowSubclass(hwnd: HWND, callback: SUBCLASSPROC, id: usize, data: *mut usize) -> i32;
    }
    // SAFETY: the test owns this hidden STATIC window on the calling thread.
    // No system-wide hooks or mouse input are involved.
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            50,
            50,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        );
        assert!(!hwnd.is_null());
        install(hwnd as isize);
        let moving = || {
            let mut value = 0;
            assert_ne!(GetWindowSubclass(hwnd, Some(on_message), 1, &mut value), 0);
            value != 0
        };
        assert!(!moving());
        for msg in [WM_EXITSIZEMOVE, WM_SIZE, WM_DPICHANGED] {
            SendMessageW(hwnd, WM_ENTERSIZEMOVE, 0, 0);
            assert!(moving());
            SendMessageW(hwnd, WM_PAINT, 0, 0);
            assert!(moving());
            let rect = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 50, bottom: 50 };
            if msg == WM_DPICHANGED {
                SendMessageW(hwnd, msg, 144 | (144 << 16), (&rect as *const _) as isize);
            } else {
                SendMessageW(hwnd, msg, 0, 0);
            }
            assert!(!moving());
        }
        DestroyWindow(hwnd);
    }
}
