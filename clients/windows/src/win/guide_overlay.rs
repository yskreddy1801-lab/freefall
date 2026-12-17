//! Non-activating, click-through, capture-excluded highlight rectangles.

use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, LWA_ALPHA, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes,
    SetWindowDisplayAffinity, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

#[derive(Default)]
pub struct GuideOverlay {
    windows: Vec<HWND>,
    rect: Option<[i32; 4]>,
}

impl GuideOverlay {
    fn clear(&mut self) {
        for hwnd in self.windows.drain(..) {
            // SAFETY: the window was created on this UI thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        self.rect = None;
    }

    pub fn update(&mut self, rect: Option<[i32; 4]>) -> Result<(), String> {
        if self.rect == rect {
            return Ok(());
        }
        self.clear();
        let Some([x, y, w, h]) = rect else {
            return Ok(());
        };
        if w < 1 || h < 1 || w > 32768 || h > 32768 {
            return Err("invalid Guide overlay size".into());
        }
        let t = 4.min(w).min(h);
        for [left, top, width, height] in [
            [x, y, w, t],
            [x, y + h - t, w, t],
            [x, y, t, h],
            [x + w - t, y, t, h],
        ] {
            // SAFETY: built-in STATIC class with SS_WHITERECT; no activation,
            // no input ownership, no model-controlled text or window styles.
            let result = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP | WINDOW_STYLE(6),
                    left,
                    top,
                    width,
                    height,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let hwnd = match result {
                Ok(hwnd) => hwnd,
                Err(_) => {
                    self.clear();
                    return Err("Guide overlay window unavailable".into());
                }
            };
            self.windows.push(hwnd);
            // SAFETY: own top-level layered window. Never show a mark if
            // it cannot be excluded from capture.
            let result = unsafe {
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA)
                    .and_then(|_| SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE))
            };
            if result.is_err() {
                self.clear();
                return Err("Guide overlay capture exclusion unavailable".into());
            }
            let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        }
        self.rect = rect;
        Ok(())
    }
}

impl Drop for GuideOverlay {
    fn drop(&mut self) {
        self.clear();
    }
}
