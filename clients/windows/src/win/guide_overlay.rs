//! Non-activating, click-through, capture-excluded Guide shapes.

use std::sync::OnceLock;
use std::time::Instant;

use freefall_client_core::guide::{Mark, ink_prefix};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateEllipticRgn, CreatePolygonRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, HGDIOBJ, HRGN,
    RGN_DIFF, RGN_OR, SetWindowRgn, WINDING,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LWA_ALPHA, RegisterClassW, SW_SHOWNOACTIVATE,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WINDOW_STYLE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

/// A small local-only palette; never accept arbitrary style/window data from AI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GuideColor {
    #[default]
    White,
    Cyan,
    Amber,
}

impl GuideColor {
    pub fn next(self) -> Self {
        match self {
            Self::White => Self::Cyan,
            Self::Cyan => Self::Amber,
            Self::Amber => Self::White,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::White => "Color: White",
            Self::Cyan => "Color: Cyan",
            Self::Amber => "Color: Amber",
        }
    }

    fn window_class(self) -> Result<(PCWSTR, WINDOW_STYLE, Option<HINSTANCE>), String> {
        static CYAN: OnceLock<Result<(), String>> = OnceLock::new();
        static AMBER: OnceLock<Result<(), String>> = OnceLock::new();
        let (class, color, registered) = match self {
            Self::White => return Ok((w!("STATIC"), WINDOW_STYLE(6), None)),
            Self::Cyan => (w!("SaiVaGuideCyan"), COLORREF(0x00ffee00), &CYAN),
            Self::Amber => (w!("SaiVaGuideAmber"), COLORREF(0x0000c8ff), &AMBER),
        };
        // SAFETY: fixed private window class and brush, owned by the process.
        let module = unsafe { GetModuleHandleW(None) }.map_err(|_| "Guide module unavailable")?;
        let instance = HINSTANCE(module.0);
        registered
            .get_or_init(|| {
                let brush = unsafe { CreateSolidBrush(color) };
                if brush.0.is_null() {
                    return Err("Guide color brush unavailable".into());
                }
                let class = WNDCLASSW {
                    lpfnWndProc: Some(shape_wndproc),
                    hInstance: instance,
                    hbrBackground: brush,
                    lpszClassName: class,
                    ..Default::default()
                };
                if unsafe { RegisterClassW(&class) } == 0 {
                    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
                    return Err("Guide color window class unavailable".into());
                }
                // Windows owns the class brush until the class is unregistered
                // or the process exits. At most two fixed brushes are created.
                Ok(())
            })
            .clone()?;
        Ok((class, WINDOW_STYLE(0), Some(instance)))
    }
}

unsafe extern "system" fn shape_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: standard noninteractive window processing.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[derive(Default)]
pub struct GuideOverlay {
    windows: Vec<HWND>,
    rect: Option<Mark>,
    color: GuideColor,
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
                let bounds = stroke_bounds(&points, wide)?;
                let region = stroke_region(&points, wide, bounds)?;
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
            let result = self.shape_window([left, top, width, height]);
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

    fn shape_window(&self, [x, y, width, height]: [i32; 4]) -> Result<HWND, String> {
        let (class, style, instance) = self.color.window_class()?;
        // SAFETY: fixed class, bounded geometry; no input, activation or model text.
        unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                class,
                w!(""),
                WS_POPUP | style,
                x,
                y,
                width,
                height,
                None,
                None,
                instance,
                None,
            )
        }
        .map_err(|_| "Guide window unavailable".into())
    }

    fn update_ink(&mut self, mark: &Mark, step: u32) -> Result<(), String> {
        let (points, wide) = mark.ink().ok_or("Guide mark is not ink")?;
        let bounds = stroke_bounds(points, wide)?;
        let prefix = ink_prefix(points, step, INK_STEPS)?;
        let region = stroke_region(&prefix, wide, bounds)?;
        if self.rect.as_ref() == Some(mark)
            && let [hwnd] = self.windows.as_slice()
        {
            // SAFETY: same capture-excluded window and fixed full-stroke bounds.
            // Transfer a fresh region only on success; the OS frees the old one.
            if unsafe { SetWindowRgn(*hwnd, Some(region), true) } == 0 {
                let _ = unsafe { DeleteObject(HGDIOBJ(region.0)) };
                self.clear();
                return Err("Guide ink animation region rejected".into());
            }
            return Ok(());
        }
        self.clear();
        self.shaped(bounds, region)?;
        self.rect = Some(mark.clone());
        Ok(())
    }

    fn shaped(&mut self, bounds: [i32; 4], region: HRGN) -> Result<(), String> {
        if region.0.is_null() {
            return Err("Guide region unavailable".into());
        }
        // The region is transferred to Windows only after SetWindowRgn succeeds.
        let result = self.shape_window(bounds);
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
fn stroke_bounds(points: &[[i32; 2]], wide: bool) -> Result<[i32; 4], String> {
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
    Ok([left, top, width, height])
}

fn stroke_region(points: &[[i32; 2]], wide: bool, [left, top, _, _]: [i32; 4]) -> Result<HRGN, String> {
    let radius = if wide { 8 } else { 3 };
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
        Ok(region)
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

const INK_STEPS: u32 = 6;

struct GuideLayer {
    mark: Mark,
    overlay: GuideOverlay,
    reveal: Option<(Instant, u32)>,
}

/// Multiple independent shapes, each owned by the UI thread. A failure
/// removes all marks rather than leaving a stale partial drawing on screen.
#[derive(Default)]
pub struct GuideScene {
    layers: Vec<GuideLayer>,
    color: GuideColor,
}

impl GuideScene {
    pub fn update(&mut self, marks: &[Mark]) -> Result<(), String> {
        self.update_with_options(marks, GuideColor::White, false)
    }

    pub fn update_with_options(&mut self, marks: &[Mark], color: GuideColor, animate: bool) -> Result<(), String> {
        let result = self.update_inner(marks, color, animate, Instant::now());
        if result.is_err() {
            self.layers.clear();
        }
        result
    }

    fn update_inner(&mut self, marks: &[Mark], color: GuideColor, animate: bool, now: Instant) -> Result<(), String> {
        if marks.len() > 8 {
            return Err("too many Guide marks".into());
        }
        self.layers.retain(|layer| marks.contains(&layer.mark));
        // Changing a local visual preference redraws existing geometry at
        // full length, rather than replaying earlier animations.
        let recolor = color != self.color;
        if recolor {
            self.layers.clear();
            self.color = color;
        }
        for mark in marks {
            if let Some(layer) = self.layers.iter_mut().find(|layer| &layer.mark == mark) {
                if let Some((started, old_step)) = layer.reveal {
                    let step = if animate {
                        (now.saturating_duration_since(started).as_millis() / 150).min(u128::from(INK_STEPS)) as u32
                    } else {
                        INK_STEPS
                    };
                    if step > old_step {
                        layer.overlay.update_ink(mark, step)?;
                        layer.reveal = (step < INK_STEPS).then_some((started, step));
                    }
                }
                continue;
            }
            let mut overlay = GuideOverlay {
                windows: Vec::new(),
                rect: None,
                color,
            };
            let reveal = if animate && !recolor && mark.ink().is_some() {
                overlay.update_ink(mark, 0)?;
                Some((now, 0))
            } else {
                overlay.update(Some(mark.clone()))?;
                None
            };
            self.layers.push(GuideLayer {
                mark: mark.clone(),
                overlay,
                reveal,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::PtInRegion;

    #[test]
    fn animated_region_uses_full_bounds_and_reveals_no_future_ink() {
        let points = [[100, 100], [130, 100], [130, 140]];
        let bounds = stroke_bounds(&points, false).unwrap();
        let first = ink_prefix(&points, 0, INK_STEPS).unwrap();
        let early = stroke_region(&first, false, bounds).unwrap();
        let complete = stroke_region(&points, false, bounds).unwrap();
        let [left, top, _, _] = bounds;
        // SAFETY: both regions are owned by this test and deleted once.
        unsafe {
            assert!(PtInRegion(early, 100 - left, 100 - top).as_bool());
            assert!(!PtInRegion(early, 130 - left, 140 - top).as_bool());
            assert!(PtInRegion(complete, 130 - left, 140 - top).as_bool());
            let _ = DeleteObject(HGDIOBJ(early.0));
            let _ = DeleteObject(HGDIOBJ(complete.0));
        }
    }

    #[test]
    fn palette_has_only_local_fixed_choices() {
        assert_eq!(GuideColor::default(), GuideColor::White);
        assert_eq!(GuideColor::White.next(), GuideColor::Cyan);
        assert_eq!(GuideColor::Cyan.next(), GuideColor::Amber);
        assert_eq!(GuideColor::Amber.next(), GuideColor::White);
    }
}
