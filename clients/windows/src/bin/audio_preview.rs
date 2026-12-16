//! Standalone local-only audio test window. No capture or provider session.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-audio-preview runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    if let Err(error) = app::run() {
        eprintln!("local audio preview: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;

    use freefall_windows::audio::AudioConsent;
    use freefall_windows::audio_preview::Preview;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetDlgItem,
        GetMessageW, HMENU, IDC_ARROW, IDYES, KillTimer, LoadCursorW, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO,
        MSG, MessageBoxW, PostQuitMessage, RegisterClassW, SW_SHOW, SetTimer, SetWindowTextW, ShowWindow,
        TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_TIMER, WNDCLASSW,
        WS_CAPTION, WS_CHILD, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    const RECORD: i32 = 101;
    const PLAY: i32 = 102;
    const STOP: i32 = 103;
    const STATUS: i32 = 104;

    #[derive(Default)]
    struct Ui {
        preview: Preview,
        prompting: bool,
        closing: bool,
    }

    thread_local! {
        static UI: RefCell<Ui> = RefCell::new(Ui::default());
    }

    fn render(hwnd: HWND) {
        let (record, play, status) = UI.with_borrow(|ui| {
            let allowed = !ui.closing && !ui.prompting && !ui.preview.is_busy();
            (allowed, allowed && ui.preview.has_recording(), ui.preview.status)
        });
        // SAFETY: all controls belong to this window and thread.
        unsafe {
            for (id, enabled) in [(RECORD, record), (PLAY, play), (STOP, true)] {
                if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                    let _ = EnableWindow(control, enabled);
                }
            }
            let wide: Vec<u16> = status.encode_utf16().chain(Some(0)).collect();
            if let Ok(control) = GetDlgItem(Some(hwnd), STATUS) {
                let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
            }
        }
    }

    fn command(hwnd: HWND, id: i32) {
        if id == STOP {
            UI.with_borrow_mut(|ui| ui.preview.stop());
            render(hwnd);
            return;
        }
        if id != RECORD && id != PLAY {
            return;
        }
        let allowed = UI.with_borrow_mut(|ui| {
            if ui.closing || ui.prompting || ui.preview.is_busy() || (id == PLAY && !ui.preview.has_recording()) {
                return false;
            }
            ui.prompting = true;
            true
        });
        if !allowed {
            return;
        }
        render(hwnd);
        let text = if id == RECORD {
            w!("Record the default microphone for up to five seconds? Audio stays in memory on this computer. No screen, files, or cloud. Stop discards the recording.")
        } else {
            w!("Play the local recording through the default speakers? Audio may be audible to nearby people. Stop cancels and discards.")
        };
        // SAFETY: owned native modal dialog, default No.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                text,
                w!("Freefall local audio consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if approved && !ui.closing {
                let result = if id == RECORD {
                    ui.preview.record(AudioConsent::Approved)
                } else {
                    ui.preview.play(AudioConsent::Approved)
                };
                if result.is_err() {
                    ui.preview.status = "Audio operation could not start.";
                }
            }
        });
        render(hwnd);
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND if ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                command(hwnd, (wp.0 & 0xffff) as i32);
                LRESULT(0)
            }
            WM_TIMER => {
                let close = UI.with_borrow_mut(|ui| {
                    ui.preview.poll();
                    ui.closing && !ui.prompting && !ui.preview.is_busy()
                });
                if close {
                    let _ = unsafe { DestroyWindow(hwnd) };
                } else {
                    render(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                UI.with_borrow_mut(|ui| {
                    ui.closing = true;
                    ui.preview.stop();
                });
                LRESULT(0)
            }
            WM_DESTROY => {
                UI.with_borrow_mut(|ui| ui.preview.stop());
                unsafe {
                    let _ = KillTimer(Some(hwnd), 1);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    pub fn run() -> windows::core::Result<()> {
        // SAFETY: native UI on its owning thread; no audio device is opened
        // by window construction. The worker owns audio COM interfaces.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("FreefallLocalAudioPreview");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Freefall — local audio test"),
                WS_CAPTION | WS_SYSMENU,
                120,
                120,
                600,
                220,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            for (class, text, id, x, y, width, height, style) in [
                (w!("STATIC"), w!("LOCAL ONLY — no screen or provider connection"), 201, 16, 16, 550, 24, 0),
                (w!("STATIC"), w!(""), STATUS, 16, 48, 550, 44, 0),
                (w!("BUTTON"), w!("Record 5 seconds"), RECORD, 16, 100, 170, 34, WS_TABSTOP.0 | BS_PUSHBUTTON as u32),
                (w!("BUTTON"), w!("Play recording"), PLAY, 198, 100, 170, 34, WS_TABSTOP.0 | BS_PUSHBUTTON as u32),
                (w!("BUTTON"), w!("Stop / discard"), STOP, 380, 100, 170, 34, WS_TABSTOP.0 | BS_PUSHBUTTON as u32),
            ] {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    text,
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                    x,
                    y,
                    width,
                    height,
                    Some(hwnd),
                    Some(HMENU(id as isize as *mut _)),
                    None,
                    None,
                )?;
            }
            render(hwnd);
            if SetTimer(Some(hwnd), 1, 100, None) == 0 {
                let error = windows::core::Error::from_thread();
                let _ = DestroyWindow(hwnd);
                return Err(error);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            loop {
                let result = GetMessageW(&mut msg, None, 0, 0).0;
                if result == -1 {
                    UI.with_borrow_mut(|ui| ui.preview.stop());
                    return Err(windows::core::Error::from_thread());
                }
                if result == 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}
