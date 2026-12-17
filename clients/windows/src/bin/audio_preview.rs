//! Standalone local-only audio test window. No capture or provider session.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-audio-preview runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let python = match args.as_slice() {
        [] => None,
        [flag, path] if flag == "--local-stt" => Some(std::path::PathBuf::from(path)),
        _ => {
            eprintln!("usage: freefall-audio-preview [--local-stt ABSOLUTE_PYTHON]");
            std::process::exit(2);
        }
    };
    if let Err(error) = app::run(python) {
        eprintln!("local audio preview: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;

    use freefall_windows::audio::AudioConsent;
    use freefall_windows::audio_preview::{Phase, Preview};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, VK_SPACE};
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_MULTILINE,
        ES_READONLY, GetDlgItem, GetForegroundWindow, GetMessageW, HMENU, IDC_ARROW, IDYES, KillTimer, LoadCursorW,
        MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MSG, MessageBoxW, PostQuitMessage, RegisterClassW, SW_SHOW,
        SetTimer, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE,
        WM_CANCELMODE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_TIMER, WNDCLASSW, WS_BORDER,
        WS_CAPTION, WS_CHILD, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    const RECORD: i32 = 101;
    const PLAY: i32 = 102;
    const STOP: i32 = 103;
    const STATUS: i32 = 104;
    const TRANSCRIBE: i32 = 105;
    const TRANSCRIPT: i32 = 106;

    #[derive(Default)]
    struct Ui {
        preview: Preview,
        prompting: bool,
        consent_revoked: bool,
        closing: bool,
        armed: bool,
        held: bool,
        python: Option<std::path::PathBuf>,
    }

    thread_local! {
        static UI: RefCell<Ui> = RefCell::new(Ui::default());
    }

    fn render(hwnd: HWND) {
        let (record, play, transcribe, status, transcript) = UI.with_borrow(|ui| {
            let allowed = !ui.closing && !ui.prompting && !ui.held && !ui.preview.is_busy();
            let status = if ui.armed && !ui.held && !ui.preview.is_busy() {
                "Armed. Hold Space in this window to record; release to finish."
            } else {
                ui.preview.status
            };
            (
                allowed && !ui.armed,
                allowed && !ui.armed && ui.preview.has_recording(),
                allowed && !ui.armed && ui.preview.has_recording() && ui.python.is_some(),
                status,
                ui.preview.transcript.clone(),
            )
        });
        // SAFETY: all controls belong to this window and thread.
        unsafe {
            for (id, enabled) in [(RECORD, record), (PLAY, play), (TRANSCRIBE, transcribe), (STOP, true)] {
                if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                    let _ = EnableWindow(control, enabled);
                }
            }
            let wide: Vec<u16> = status.encode_utf16().chain(Some(0)).collect();
            if let Ok(control) = GetDlgItem(Some(hwnd), STATUS) {
                let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
            }
            let wide: Vec<u16> = transcript.encode_utf16().chain(Some(0)).collect();
            if let Ok(control) = GetDlgItem(Some(hwnd), TRANSCRIPT) {
                let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
            }
        }
    }

    fn discard(ui: &mut Ui) {
        ui.consent_revoked = true;
        ui.armed = false;
        ui.held = false;
        ui.preview.stop();
    }

    fn command(hwnd: HWND, id: i32) {
        if id == STOP {
            UI.with_borrow_mut(discard);
            render(hwnd);
            return;
        }
        if !matches!(id, RECORD | PLAY | TRANSCRIBE) {
            return;
        }
        let allowed = UI.with_borrow_mut(|ui| {
            if ui.closing
                || ui.prompting
                || ui.armed
                || ui.held
                || ui.preview.is_busy()
                || (id != RECORD && !ui.preview.has_recording())
                || (id == TRANSCRIBE && ui.python.is_none())
            {
                return false;
            }
            ui.prompting = true;
            ui.consent_revoked = false;
            true
        });
        if !allowed {
            return;
        }
        render(hwnd);
        let text = if id == RECORD {
            w!(
                "Arm local push-to-talk? Hold Space in this window to record the default microphone for up to 15 seconds; release to finish. Losing focus cancels. Audio stays in memory, never sent to cloud or files. Stop discards."
            )
        } else if id == TRANSCRIBE {
            w!(
                "Transcribe this recording using the installed local Whisper small model? Audio goes only to the authenticated local Python child. No download, remote model or automatic action."
            )
        } else {
            w!(
                "Play the local recording through the default speakers? Audio may be audible to nearby people. Stop cancels and discards."
            )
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
            if approved && !ui.closing && !ui.consent_revoked {
                if id == RECORD {
                    ui.preview.stop();
                    ui.armed = true;
                } else if id == TRANSCRIBE {
                    if let Some(python) = ui.python.clone() {
                        if ui.preview.transcribe(python, AudioConsent::Approved).is_err() {
                            ui.preview.status = "Local transcription could not start.";
                        }
                    }
                } else if ui.preview.play(AudioConsent::Approved).is_err() {
                    ui.preview.status = "Audio operation could not start.";
                }
            }
        });
        render(hwnd);
    }

    // Window-local key handling only. No global hook and no microphone
    // activation from the consent dialog itself or a repeated keydown.
    fn talk_key(hwnd: HWND, msg: &MSG) -> bool {
        if !matches!(msg.message, WM_KEYDOWN | WM_KEYUP) || msg.wParam.0 != VK_SPACE.0 as usize {
            return false;
        }
        UI.with_borrow_mut(|ui| {
            if !ui.armed && !ui.held {
                return false;
            }
            if unsafe { GetForegroundWindow() } != hwnd {
                discard(ui);
                return true;
            }
            if msg.message == WM_KEYDOWN {
                if ui.armed && !ui.held && (msg.lParam.0 & (1 << 30)) == 0 {
                    ui.armed = false;
                    if ui.preview.begin_hold(AudioConsent::Approved).is_ok() {
                        ui.held = true;
                    } else {
                        ui.preview.status = "Push-to-talk could not start.";
                    }
                }
            } else if ui.held {
                ui.held = false;
                ui.preview.end_hold();
            }
            true
        })
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND if ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                command(hwnd, (wp.0 & 0xffff) as i32);
                LRESULT(0)
            }
            WM_TIMER => {
                let close = UI.with_borrow_mut(|ui| {
                    if (ui.armed || ui.held || ui.preview.phase == Phase::Recording)
                        && unsafe { GetForegroundWindow() } != hwnd
                    {
                        discard(ui);
                    }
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
            WM_ACTIVATE if wp.0 & 0xffff == 0 => {
                UI.with_borrow_mut(|ui| {
                    if ui.armed || ui.held || ui.preview.phase == Phase::Recording {
                        discard(ui);
                    }
                });
                LRESULT(0)
            }
            WM_CANCELMODE => {
                UI.with_borrow_mut(|ui| {
                    if ui.armed || ui.held || ui.preview.phase == Phase::Recording {
                        discard(ui);
                    }
                });
                LRESULT(0)
            }
            WM_CLOSE => {
                UI.with_borrow_mut(|ui| {
                    ui.closing = true;
                    discard(ui);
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

    pub fn run(python: Option<std::path::PathBuf>) -> windows::core::Result<()> {
        UI.with_borrow_mut(|ui| ui.python = python);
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
                370,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            for (class, text, id, x, y, width, height, style) in [
                (
                    w!("STATIC"),
                    w!("LOCAL ONLY — no screen or provider connection"),
                    201,
                    16,
                    16,
                    550,
                    24,
                    0,
                ),
                (w!("STATIC"), w!(""), STATUS, 16, 48, 550, 44, 0),
                (
                    w!("BUTTON"),
                    w!("Arm push-to-talk"),
                    RECORD,
                    16,
                    100,
                    170,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Play recording"),
                    PLAY,
                    198,
                    100,
                    170,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Stop / discard"),
                    STOP,
                    380,
                    100,
                    170,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Transcribe locally"),
                    TRANSCRIBE,
                    16,
                    146,
                    170,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("EDIT"),
                    w!(""),
                    TRANSCRIPT,
                    16,
                    192,
                    534,
                    105,
                    WS_BORDER.0
                        | WS_TABSTOP.0
                        | windows::Win32::UI::WindowsAndMessaging::WS_VSCROLL.0
                        | ES_MULTILINE as u32
                        | ES_READONLY as u32,
                ),
            ] {
                let control = CreateWindowExW(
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
                freefall_windows::win::ui::apply_font(control);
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
                if talk_key(hwnd, &msg) {
                    render(hwnd);
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }
}
