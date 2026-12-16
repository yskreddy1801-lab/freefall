//! Native local Live diagnostic window, no remote model or screen sharing.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-live-window runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [flag, python] = args.as_slice() else {
        eprintln!("usage: freefall-live-window --fixture | --local-device ABSOLUTE_PYTHON");
        std::process::exit(2);
    };
    if flag != "--fixture" && flag != "--local-device" {
        std::process::exit(2);
    }
    let python = std::path::PathBuf::from(python);
    if !python.is_absolute() || !python.is_file() {
        eprintln!("absolute trusted Python executable required");
        std::process::exit(2);
    }
    if let Err(error) = app::run(python, flag == "--local-device") {
        eprintln!("local Live window: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use freefall_windows::audio::AudioConsent;
    use freefall_windows::live_window::LiveWindow;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetDlgItem,
        GetForegroundWindow, GetMessageW, HMENU, IDC_ARROW, IDYES, IsDialogMessageW, KillTimer, LoadCursorW,
        MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MSG, MessageBoxW, PostQuitMessage, RegisterClassW, SW_SHOW,
        SetTimer, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE,
        WM_CANCELMODE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_SYSMENU,
        WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    const START: i32 = 101;
    const STOP: i32 = 102;
    const STATUS: i32 = 103;

    #[derive(Default)]
    struct Ui {
        session: LiveWindow,
        python: PathBuf,
        local_device: bool,
        prompting: bool,
        revoked: bool,
        closing: bool,
    }

    thread_local! {
        static UI: RefCell<Ui> = RefCell::new(Ui::default());
    }

    fn cancel(ui: &mut Ui) {
        ui.revoked = true;
        ui.session.stop();
    }

    fn render(hwnd: HWND) {
        let (start, stop, status) = UI.with_borrow(|ui| {
            (
                !ui.closing && !ui.prompting && !ui.session.is_busy(),
                ui.session.is_busy() || ui.prompting,
                ui.session.status.clone(),
            )
        });
        // SAFETY: only our own child controls, no state borrow across calls.
        unsafe {
            for (id, enabled) in [(START, start), (STOP, stop)] {
                if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                    let _ = EnableWindow(child, enabled);
                }
            }
            if let Ok(child) = GetDlgItem(Some(hwnd), STATUS) {
                let wide: Vec<u16> = status.encode_utf16().chain(Some(0)).collect();
                let _ = SetWindowTextW(child, PCWSTR(wide.as_ptr()));
            }
        }
    }

    fn approval(hwnd: HWND, text: PCWSTR) -> bool {
        // SAFETY: owned modal native dialog; default No.
        unsafe {
            MessageBoxW(
                Some(hwnd),
                text,
                w!("Freefall Live consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        }
    }

    fn command(hwnd: HWND, id: i32) {
        if id == STOP {
            UI.with_borrow_mut(cancel);
            render(hwnd);
            return;
        }
        if id != START {
            return;
        }
        let selection = UI.with_borrow_mut(|ui| {
            if ui.closing || ui.prompting || ui.session.is_busy() {
                return None;
            }
            ui.prompting = true;
            ui.revoked = false;
            Some((ui.python.clone(), ui.local_device))
        });
        let Some((python, device)) = selection else {
            return;
        };
        render(hwnd);
        let mic = approval(
            hwnd,
            if device {
                w!(
                    "Open the default microphone for up to five seconds? PCM goes only to the owned local fake LiveAgent. No screen, cloud, files or real AI. Use headphones."
                )
            } else {
                w!("Run the synthetic local Live fixture? No microphone, speaker, screen or cloud will be accessed.")
            },
        );
        let allowed = UI.with_borrow(|ui| !ui.revoked && !ui.closing);
        let speaker = mic
            && allowed
            && (!device
                || approval(
                    hwnd,
                    w!(
                        "Play quiet synthetic response tones through the default speakers? This is a diagnostic, not AI speech. Stop or leaving the window cancels."
                    ),
                ));
        let foreground = unsafe { GetForegroundWindow() } == hwnd;
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if mic && speaker && !ui.revoked && !ui.closing && foreground {
                if ui
                    .session
                    .start(python, device, AudioConsent::Approved, AudioConsent::Approved)
                    .is_err()
                {
                    ui.session.status = "Could not start Live diagnostic.".into();
                }
            } else {
                ui.session.status = "Live declined or cancelled. No device opened.".into();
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
                let foreground = unsafe { GetForegroundWindow() } == hwnd;
                let close = UI.with_borrow_mut(|ui| {
                    if ui.session.is_busy() && !foreground {
                        cancel(ui);
                    }
                    ui.session.poll();
                    ui.closing && !ui.prompting && !ui.session.is_busy()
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
                    if ui.session.is_busy() {
                        cancel(ui);
                    }
                });
                LRESULT(0)
            }
            WM_CANCELMODE => {
                UI.with_borrow_mut(|ui| {
                    if ui.session.is_busy() {
                        cancel(ui);
                    }
                });
                LRESULT(0)
            }
            WM_CLOSE => {
                UI.with_borrow_mut(|ui| {
                    ui.closing = true;
                    cancel(ui);
                });
                LRESULT(0)
            }
            WM_DESTROY => {
                UI.with_borrow_mut(cancel);
                unsafe {
                    let _ = KillTimer(Some(hwnd), 1);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    pub fn run(python: PathBuf, local_device: bool) -> windows::core::Result<()> {
        UI.with_borrow_mut(|ui| {
            ui.python = python;
            ui.local_device = local_device;
        });
        // SAFETY: all windows and controls are owned by this UI thread.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("FreefallLocalLiveWindow");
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
                w!("Freefall — local Live diagnostic"),
                WS_CAPTION | WS_SYSMENU,
                120,
                120,
                620,
                240,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            for (class, text, id, x, y, width, height, style) in [
                (
                    w!("STATIC"),
                    if local_device {
                        w!("LOCAL DEVICE TEST — microphone + quiet synthetic tones")
                    } else {
                        w!("SYNTHETIC LIVE — no actual microphone or speaker")
                    },
                    201,
                    16,
                    16,
                    570,
                    24,
                    0,
                ),
                (w!("STATIC"), w!(""), STATUS, 16, 48, 570, 48, 0),
                (
                    w!("BUTTON"),
                    w!("Start local Live"),
                    START,
                    16,
                    114,
                    190,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Stop"),
                    STOP,
                    222,
                    114,
                    160,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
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
                    UI.with_borrow_mut(cancel);
                    return Err(windows::core::Error::from_thread());
                }
                if result == 0 {
                    break;
                }
                if !IsDialogMessageW(hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        Ok(())
    }
}
