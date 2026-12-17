//! Shared native window presentation helpers. No device or network access.
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowTextLengthW, GetWindowTextW, SendMessageW, SetWindowTextW, WM_SETFONT,
};
use windows::core::PCWSTR;

/// Use the system GUI font rather than the legacy Win32 default.
/// Stock fonts are system-owned and must not be deleted.
pub fn apply_font(control: HWND) {
    // SAFETY: caller owns the native control on the UI thread.
    unsafe {
        let font = GetStockObject(DEFAULT_GUI_FONT);
        if !font.0.is_null() {
            SendMessageW(control, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
    }
}

/// Do not replace a response's text every timer tick: that resets selection
/// and scrolling, and prevents the user from reading or copying long replies.
pub fn update_text(control: HWND, value: &str) {
    let mut wide: Vec<u16> = value.encode_utf16().collect();
    // SAFETY: synchronous reads/writes to a control owned by the UI thread.
    unsafe {
        let len = GetWindowTextLengthW(control);
        if len >= 0 && len as usize == wide.len() && len <= 65536 {
            let mut previous = vec![0; len as usize + 1];
            let copied = GetWindowTextW(control, &mut previous);
            if copied == len && previous[..len as usize] == wide {
                return;
            }
        }
        wide.push(0);
        let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
    }
}
