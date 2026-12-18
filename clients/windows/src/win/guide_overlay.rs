//! Non-activating, click-through, capture-excluded Guide shapes.

use freefall_client_core::guide::Mark;
use windows::Win32::Foundation::{COLORREF, HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateEllipticRgn, CreatePolygonRgn, CreateRectRgn, DeleteObject, HGDIOBJ, HRGN, RGN_DIFF, RGN_OR,
    SetWindowRgn, WINDING,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, LWA_ALPHA, SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

#[derive(Default)]
pub struct GuideOverlay {
    windows: Vec<HWND>,
    rect: Option<Mark>,
}

impl GuideOverlay {
    fn clear(&mut self) {
        for hwnd in self.windows.drain(..) {
            // SAFETY: the window was created on this UI thread.
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        self.rect = None;
    }

    pub fn update(&mut self, rect: Option<Mark>) -> Result<(), String> {
        if self.rect == rect {
            return Ok(());
        }
        self.clear();
        let Some(mark) = rect else {
            return Ok(());
        };
        let [x, y, w, h] = match mark.clone() {
            Mark::Clear | Mark::Erase(_) => return Ok(()),
            Mark::Named { mark: inner, .. } => {
                self.update(Some(*inner))?;
                self.rect = Some(mark);
                return Ok(());
            }
            Mark::Rect(rect) => rect,
            Mark::Ellipse(rect) => {
                let [_, _, w, h] = rect;
                if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) {
                    return Err("invalid ellipse size".into());
                }
                let region = ellipse_region(w, h)?;
                self.shaped(rect, region)?;
                self.rect = Some(mark);
                return Ok(());
            }
            Mark::Arrow(points) | Mark::Line(points) => {
                let arrow = matches!(mark, Mark::Arrow(_));
                let (bounds, polygon) = arrow_polygon(points, arrow)?;
                // SAFETY: fixed finite polygon within the validated local window bounds.
                let region = unsafe { CreatePolygonRgn(&polygon, WINDING) };
                self.shaped(bounds, region)?;
                self.rect = Some(mark);
                return Ok(());
            }
            Mark::Stroke { points, wide } => {
                let (bounds, region) = stroke_region(&points, wide)?;
                self.shaped(bounds, region)?;
                self.rect = Some(mark);
                return Ok(());
            }
            Mark::Label { rect, text } => {
                self.label(rect, &text)?;
                self.rect = Some(mark);
                return Ok(());
            }
        };
        if w < 1 || h < 1 || w > 32768 || h > 32768 {
            return Err("invalid Guide overlay size".into());
        }
        let t = 4.min(w).min(h);
        for [left, top, width, height] in [[x, y, w, t], [x, y + h - t, w, t], [x, y, t, h], [x + w - t, y, t, h]] {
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
        self.rect = Some(mark);
        Ok(())
    }

    fn label(&mut self, [x, y, w, h]: [i32; 4], text: &str) -> Result<(), String> {
        if !(1..=340).contains(&w) || !(1..=100).contains(&h) || text.chars().count() > 300 {
            return Err("invalid Guide label".into());
        }
        let caption: Vec<u16> = format!("SaiVa AI Guide\r\n{text}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // SAFETY: owned static text, no links or callbacks, no activation.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                w!("STATIC"),
                PCWSTR(caption.as_ptr()),
                WS_POPUP | WINDOW_STYLE(0x81),
                x,
                y,
                w,
                h,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|_| "Guide label unavailable")?;
        self.windows.push(hwnd);
        crate::win::ui::apply_font(hwnd);
        let result = unsafe {
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 245, LWA_ALPHA)
                .and_then(|_| SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE))
        };
        if result.is_err() {
            self.clear();
            return Err("Guide label capture exclusion unavailable".into());
        }
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }

    fn shaped(&mut self, [x, y, w, h]: [i32; 4], region: HRGN) -> Result<(), String> {
        if region.0.is_null() {
            return Err("Guide region unavailable".into());
        }
        // SAFETY: own UI thread; the region is transferred to Windows only
        // when SetWindowRgn succeeds. Otherwise release it ourselves.
        let result = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                w!("STATIC"),
                w!(""),
                WS_POPUP | WINDOW_STYLE(6),
                x,
                y,
                w,
                h,
                None,
                None,
                None,
                None,
            )
        };
        let hwnd = match result {
            Ok(hwnd) => hwnd,
            Err(_) => {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(region.0));
                }
                return Err("Guide window unavailable".into());
            }
        };
        self.windows.push(hwnd);
        if unsafe { SetWindowRgn(hwnd, Some(region), true) } == 0 {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
            self.clear();
            return Err("Guide region rejected".into());
        }
        let result = unsafe {
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA)
                .and_then(|_| SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE))
        };
        if result.is_err() {
            self.clear();
            return Err("Guide capture exclusion unavailable".into());
        }
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }
}

/// One layered, capture-excluded window per path, not one per segment.
/// All temporary GDI regions are freed even on a failed union.
fn stroke_region(points: &[[i32; 2]], wide: bool) -> Result<([i32; 4], HRGN), String> {
    if !(2..=65).contains(&points.len()) || points.iter().flatten().any(|v| !(-32768..=32768).contains(v)) {
        return Err("invalid Guide ink geometry".into());
    }
    let radius = if wide { 8 } else { 3 };
    let left = points.iter().map(|p| p[0]).min().unwrap() - radius;
    let top = points.iter().map(|p| p[1]).min().unwrap() - radius;
    let width = points.iter().map(|p| p[0]).max().unwrap() - left + radius + 1;
    let height = points.iter().map(|p| p[1]).max().unwrap() - top + radius + 1;
    if width > 32768 || height > 32768 || points.windows(2).all(|p| p[0] == p[1]) {
        return Err("invalid Guide ink extent".into());
    }
    // SAFETY: validated finite geometry; the returned region has a single
    // owner, and every temporary shape is deleted after the union attempt.
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.0.is_null() {
            return Err("Guide ink region unavailable".into());
        }
        let merge = |part: HRGN| {
            if part.0.is_null() {
                return false;
            }
            let result = CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
            let _ = DeleteObject(HGDIOBJ(part.0));
            result.0 != 0
        };
        for &[x, y] in points {
            let (x, y) = (x - left, y - top);
            if !merge(CreateEllipticRgn(
                x - radius,
                y - radius,
                x + radius + 1,
                y + radius + 1,
            )) {
                let _ = DeleteObject(HGDIOBJ(region.0));
                return Err("Guide ink cap rejected".into());
            }
        }
        for pair in points.windows(2) {
            let ([x, y], [tx, ty]) = (pair[0], pair[1]);
            let dx = f64::from(tx - x);
            let dy = f64::from(ty - y);
            let length = dx.hypot(dy);
            if length < 1.0 {
                continue;
            }
            let ox = -dy / length * f64::from(radius);
            let oy = dx / length * f64::from(radius);
            let point = |x: i32, y: i32, side: f64| POINT {
                x: (f64::from(x - left) + side * ox).round() as i32,
                y: (f64::from(y - top) + side * oy).round() as i32,
            };
            let polygon = [
                point(x, y, 1.0),
                point(tx, ty, 1.0),
                point(tx, ty, -1.0),
                point(x, y, -1.0),
            ];
            if !merge(CreatePolygonRgn(&polygon, WINDING)) {
                let _ = DeleteObject(HGDIOBJ(region.0));
                return Err("Guide ink segment rejected".into());
            }
        }
        Ok(([left, top, width, height], region))
    }
}

fn ellipse_region(w: i32, h: i32) -> Result<HRGN, String> {
    // SAFETY: bounded sizes, explicit ownership of both temporary GDI regions.
    unsafe {
        let outer = CreateEllipticRgn(0, 0, w, h);
        if outer.0.is_null() {
            return Err("Guide ellipse unavailable".into());
        }
        if w > 8 && h > 8 {
            let inner = CreateEllipticRgn(4, 4, w - 4, h - 4);
            if inner.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(outer.0));
                return Err("Guide ellipse unavailable".into());
            }
            let result = CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
            let _ = DeleteObject(HGDIOBJ(inner.0));
            if result.0 == 0 {
                let _ = DeleteObject(HGDIOBJ(outer.0));
                return Err("Guide ellipse rejected".into());
            }
        }
        Ok(outer)
    }
}

fn arrow_polygon([x, y, tx, ty]: [i32; 4], arrow: bool) -> Result<([i32; 4], [POINT; 7]), String> {
    if [x, y, tx, ty].iter().any(|v| !(-32768..=32768).contains(v)) {
        return Err("invalid arrow coordinates".into());
    }
    let dx = f64::from(tx - x);
    let dy = f64::from(ty - y);
    let len = dx.hypot(dy);
    if len < 1.0 {
        return Err("empty arrow".into());
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = 20.0_f64.min(len / 2.0);
    let wing = 10.0_f64.min(head / 2.0);
    let shaft = 3.0_f64.min(wing);
    let left = x.min(tx) - 12;
    let top = y.min(ty) - 12;
    let width = (x - tx).abs() + 25;
    let height = (y - ty).abs() + 25;
    if width > 32768 || height > 32768 {
        return Err("arrow exceeds desktop bounds".into());
    }
    let point = |a: f64, b: f64| POINT {
        x: (f64::from(x - left) + ux * a - uy * b).round() as i32,
        y: (f64::from(y - top) + uy * a + ux * b).round() as i32,
    };
    if !arrow {
        let a = point(0.0, -shaft);
        let b = point(len, -shaft);
        let c = point(len, shaft);
        let d = point(0.0, shaft);
        return Ok(([left, top, width, height], [a, b, c, d, d, a, a]));
    }
    Ok((
        [left, top, width, height],
        [
            point(0.0, -shaft),
            point(len - head, -shaft),
            point(len - head, -wing),
            point(len, 0.0),
            point(len - head, wing),
            point(len - head, shaft),
            point(0.0, shaft),
        ],
    ))
}

impl Drop for GuideOverlay {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Multiple independent shapes, each owned by the UI thread. A failure
/// removes all marks rather than leaving a stale partial drawing on screen.
#[derive(Default)]
pub struct GuideScene {
    layers: Vec<(Mark, GuideOverlay)>,
}

impl GuideScene {
    pub fn update(&mut self, marks: &[Mark]) -> Result<(), String> {
        if marks.len() > 8 {
            self.layers.clear();
            return Err("too many Guide marks".into());
        }
        self.layers.retain(|(mark, _)| marks.contains(mark));
        for mark in marks {
            if self.layers.iter().any(|(old, _)| old == mark) {
                continue;
            }
            let mut layer = GuideOverlay::default();
            if let Err(error) = layer.update(Some(mark.clone())) {
                self.layers.clear();
                return Err(error);
            }
            self.layers.push((mark.clone(), layer));
        }
        Ok(())
    }
}
