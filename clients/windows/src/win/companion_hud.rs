//! Opt-in native companion, with a local animated expression and fixed status.
//! No model text, capture pixels or input ownership.
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateEllipticRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, HGDIOBJ, HRGN, RGN_DIFF,
    SetWindowRgn,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetSystemMetrics, LWA_ALPHA, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowPos, SetWindowTextW, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WS_BORDER, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const HUD_WIDTH: i32 = 292;
const HUD_HEIGHT: i32 = 42;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionState {
    Starting,
    Active,
    LocalListening,
    Live,
    BackgroundVoice,
    Speaking,
    Working,
    AwaitingApproval,
    Armed,
    Stopping,
}

impl CompanionState {
    fn label(self) -> &'static str {
        match self {
            Self::Starting => "SaiVa AI | Starting",
            Self::Active => "SaiVa AI | Session active",
            Self::LocalListening => "SaiVa AI | Listening locally",
            Self::Live => "SaiVa AI | Live voice session",
            Self::BackgroundVoice => "SaiVa AI | Background mic on",
            Self::Speaking => "SaiVa AI | Speaking",
            Self::Working => "SaiVa AI | Working",
            Self::AwaitingApproval => "SaiVa AI | Approval needed",
            Self::Armed => "SaiVa AI | Hold Ctrl+Alt+Space",
            Self::Stopping => "SaiVa AI | Closing session",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Expression {
    blink: bool,
    mouth: i32,
}

fn expression(state: CompanionState, tick: u8) -> Expression {
    let mouth = match state {
        CompanionState::Speaking => 2 + i32::from(tick % 4),
        CompanionState::LocalListening
        | CompanionState::Live
        | CompanionState::BackgroundVoice
        | CompanionState::AwaitingApproval => 5,
        CompanionState::Working => 1,
        _ => 2,
    };
    Expression {
        blink: tick % 16 == 15,
        mouth,
    }
}

fn face_region(frame: Expression) -> Result<HRGN, String> {
    // SAFETY: fixed local 28px geometry; no model-controlled coordinates.
    unsafe {
        let face = CreateEllipticRgn(0, 0, 28, 28);
        if face.0.is_null() {
            return Err("companion orb unavailable".into());
        }
        let eye_height = if frame.blink { 1 } else { 5 };
        for (rect, ellipse) in [
            ([7, 8, 11, 8 + eye_height], false),
            ([17, 8, 21, 8 + eye_height], false),
            ([10, 17, 18, 17 + frame.mouth], true),
        ] {
            let [x, y, right, bottom] = rect;
            let hole = if ellipse {
                CreateEllipticRgn(x, y, right, bottom)
            } else {
                CreateRectRgn(x, y, right, bottom)
            };
            if hole.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(face.0));
                return Err("companion expression unavailable".into());
            }
            let result = CombineRgn(Some(face), Some(face), Some(hole), RGN_DIFF);
            let _ = DeleteObject(HGDIOBJ(hole.0));
            if result.0 == 0 {
                let _ = DeleteObject(HGDIOBJ(face.0));
                return Err("companion expression rejected".into());
            }
        }
        Ok(face)
    }
}

#[derive(Default)]
pub struct CompanionHud {
    hwnd: Option<HWND>,
    label: Option<HWND>,
    orb: Option<HWND>,
    state: Option<CompanionState>,
    expression: Option<Expression>,
    tick: u8,
    position: Option<[i32; 2]>,
}

impl CompanionHud {
    pub fn update(&mut self, status: Option<CompanionState>) -> Result<(), String> {
        self.update_at(status, None)
    }

    pub fn update_at(&mut self, status: Option<CompanionState>, anchor: Option<[i32; 2]>) -> Result<(), String> {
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
                    w!(""),
                    WS_POPUP | WS_BORDER | WINDOW_STYLE(0),
                    (GetSystemMetrics(SM_CXSCREEN) - HUD_WIDTH - 15).max(0),
                    20,
                    HUD_WIDTH,
                    HUD_HEIGHT,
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
                let region = CreateRoundRectRgn(0, 0, HUD_WIDTH, HUD_HEIGHT, 24, 24);
                if !region.0.is_null() && SetWindowRgn(hwnd, Some(region), true) == 0 {
                    let _ = DeleteObject(HGDIOBJ(region.0));
                }
            }
            // SAFETY: no focusable child controls, no user/AI-provided content.
            let children = unsafe {
                let label = CreateWindowExW(
                    WS_EX_TRANSPARENT,
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x200),
                    44,
                    0,
                    HUD_WIDTH - 50,
                    HUD_HEIGHT - 2,
                    Some(hwnd),
                    None,
                    None,
                    None,
                );
                let orb = CreateWindowExW(
                    WS_EX_TRANSPARENT,
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(4),
                    10,
                    6,
                    28,
                    28,
                    Some(hwnd),
                    None,
                    None,
                    None,
                );
                label.and_then(|label| orb.map(|orb| (label, orb)))
            };
            let (label, orb) = match children {
                Ok(children) => children,
                Err(_) => {
                    self.clear();
                    return Err("companion controls unavailable".into());
                }
            };
            self.label = Some(label);
            self.orb = Some(orb);
            crate::win::ui::apply_font(label);
            // SAFETY: never display the HUD unless capture exclusion succeeds.
            if unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_err() {
                self.clear();
                return Err("companion capture exclusion unavailable".into());
            }
        }
        let hwnd = self.hwnd.ok_or("companion unavailable")?;
        // Only move our own click-through HUD; never move the OS cursor.
        let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        let home = [(width - HUD_WIDTH - 15).max(0), 20];
        let destination = anchor.map_or(home, |[x, y]| {
            [
                x.saturating_add(16).clamp(0, (width - HUD_WIDTH).max(0)),
                y.saturating_add(20).clamp(0, (height - HUD_HEIGHT).max(0)),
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
        if self.state != Some(status) {
            let label = self.label.ok_or("companion label unavailable")?;
            let text: Vec<u16> = status.label().encode_utf16().chain(Some(0)).collect();
            if unsafe { SetWindowTextW(label, PCWSTR(text.as_ptr())) }.is_err() {
                self.clear();
                return Err("companion label update failed".into());
            }
            self.state = Some(status);
        }
        self.tick = self.tick.wrapping_add(1);
        let frame = expression(status, self.tick);
        if self.expression != Some(frame) {
            let orb = self.orb.ok_or("companion orb unavailable")?;
            let region = match face_region(frame) {
                Ok(region) => region,
                Err(error) => {
                    self.clear();
                    return Err(error);
                }
            };
            if unsafe { SetWindowRgn(orb, Some(region), true) } == 0 {
                let _ = unsafe { DeleteObject(HGDIOBJ(region.0)) };
                self.clear();
                return Err("companion expression update failed".into());
            }
            self.expression = Some(frame);
        }
        let phase = self.tick % 8;
        let alpha = 224 + phase.min(8 - phase) * 5;
        if unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA) }.is_err() {
            self.clear();
            return Err("companion update failed".into());
        }
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }

    fn clear(&mut self) {
        self.position = None;
        self.label = None;
        self.orb = None;
        self.state = None;
        self.expression = None;
        self.tick = 0;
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
    fn expressions_are_local_bounded_and_animated() {
        assert_ne!(
            expression(CompanionState::Speaking, 0),
            expression(CompanionState::Speaking, 3)
        );
        assert_ne!(
            expression(CompanionState::Active, 14),
            expression(CompanionState::Active, 15)
        );
        for tick in 0..=u8::MAX {
            let frame = expression(CompanionState::Speaking, tick);
            assert!((2..=5).contains(&frame.mouth));
        }
        assert_eq!(CompanionState::AwaitingApproval.label(), "SaiVa AI | Approval needed");
    }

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
