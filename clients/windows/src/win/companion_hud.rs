//! Opt-in, status-only native companion. No model text or captured pixels.
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, HGDIOBJ, SetWindowRgn};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetSystemMetrics, LWA_ALPHA, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowPos, SetWindowTextW, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WS_BORDER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

#[derive(Default)]
pub struct CompanionHud {
    hwnd: Option<HWND>,
    tick: u8,
    position: Option<[i32; 2]>,
}

impl CompanionHud {
    pub fn update(&mut self, status: Option<&'static str>) -> Result<(), String> {
        self.update_at(status, None)
    }

    pub fn update_at(&mut self, status: Option<&'static str>, anchor: Option<[i32; 2]>) -> Result<(), String> {
        let Some(status) = status else {
            self.clear();
            return Ok(());
        };
        if self.hwnd.is_none() {
            // SAFETY: UI-thread-owned non-activating static window, not an input target.
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                    w!("STATIC"),
                    w!("SaiVa AI"),
                    WS_POPUP | WS_BORDER | WINDOW_STYLE(1),
                    (GetSystemMetrics(SM_CXSCREEN) - 265).max(0),
                    20,
                    250,
                    42,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .map_err(|_| "companion window unavailable")?;
            self.hwnd = Some(hwnd);
            // SAFETY: transfer a rounded region only on success. The HUD is
            // non-activating and excluded from screenshots before being shown.
            unsafe {
                let region = CreateRoundRectRgn(0, 0, 250, 42, 24, 24);
                if !region.0.is_null() && SetWindowRgn(hwnd, Some(region), true) == 0 {
                    let _ = DeleteObject(HGDIOBJ(region.0));
                }
            }
            crate::win::ui::apply_font(hwnd);
            // SAFETY: never display the HUD unless capture exclusion succeeds.
            if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_err() {
                self.clear();
                return Err("companion capture exclusion unavailable".into());
            }
        }
        let hwnd = self.hwnd.ok_or("companion unavailable")?;
        // Only move our own click-through HUD; never move the OS cursor.
        let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let home = [(width - 265).max(0), 20];
        let destination = anchor.map_or(home, |[x, y]| {
            [
                x.saturating_add(16).clamp(0, (width - 250).max(0)),
                y.saturating_add(20).clamp(0, (height - 42).max(0)),
            ]
        });
        let position = approach(self.position.unwrap_or(home), destination);
        if self.position != Some(position) {
            if unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    position[0],
                    position[1],
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOOWNERZORDER | SWP_NOZORDER,
                )
            }
            .is_err()
            {
                self.clear();
                return Err("companion movement unavailable".into());
            }
            self.position = Some(position);
        }
        let text: Vec<u16> = status.encode_utf16().chain(Some(0)).collect();
        self.tick = (self.tick + 1) % 8;
        let alpha = 224 + self.tick.min(8 - self.tick) * 5;
        // SAFETY: live owned HWND and NUL-terminated text, same UI thread.
        let result = unsafe {
            SetWindowTextW(hwnd, PCWSTR(text.as_ptr()))
                .and_then(|_| SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA))
        };
        if result.is_err() {
            self.clear();
            return Err("companion update failed".into());
        }
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }

    fn clear(&mut self) {
        self.position = None;
        if let Some(hwnd) = self.hwnd.take() {
            // SAFETY: only the window owned by this instance.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

impl Drop for CompanionHud {
    fn drop(&mut self) {
        self.clear();
    }
}

fn approach(from: [i32; 2], to: [i32; 2]) -> [i32; 2] {
    std::array::from_fn(|i| {
        let delta = to[i] - from[i];
        from[i] + if delta.abs() <= 3 { delta } else { delta / 3 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_reaches_target_without_overshoot() {
        let mut pos = [0, 100];
        let target = [1000, 20];
        for _ in 0..32 {
            let next = approach(pos, target);
            assert!((pos[0]..=target[0]).contains(&next[0]));
            assert!((target[1]..=pos[1]).contains(&next[1]));
            pos = next;
        }
        assert_eq!(pos, target);
    }
}
