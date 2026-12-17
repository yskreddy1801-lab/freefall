//! Native Live window. Audio and primary-display sharing require separate approval.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-live-window runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let screen = args.first().is_some_and(|flag| flag == "--cloud-vault-screen");
    let (python, local_device, cloud) = match args.as_slice() {
        [flag, python] if flag == "--fixture" || flag == "--local-device" => (python, flag == "--local-device", None),
        [flag, python, model] if flag == "--cloud-vault" || flag == "--cloud-vault-screen" => {
            let Some(model) = model.to_str() else {
                std::process::exit(2);
            };
            if freefall_windows::desktop_provider::live_endpoint(model).is_err() {
                eprintln!("invalid Realtime provider selection");
                std::process::exit(2);
            }
            (python, false, Some(model.to_owned()))
        }
        _ => {
            eprintln!(
                "usage: freefall-live-window --fixture | --local-device ABSOLUTE_PYTHON | --cloud-vault | --cloud-vault-screen ABSOLUTE_PYTHON openai-realtime:MODEL"
            );
            std::process::exit(2);
        }
    };
    let python = std::path::PathBuf::from(python);
    if !python.is_absolute() || !python.is_file() {
        eprintln!("absolute trusted Python executable required");
        std::process::exit(2);
    }
    if let Err(error) = app::run(python, local_device, cloud, screen) {
        eprintln!("local Live window: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::path::PathBuf;

    use freefall_windows::audio::AudioConsent;
    use freefall_windows::desktop_provider::PreparedProvider;
    use freefall_windows::desktop_session::CaptureDecision;
    use freefall_windows::live_window::LiveWindow;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_MULTILINE,
        ES_READONLY, GetDlgItem, GetForegroundWindow, GetMessageW, HMENU, IDC_ARROW, IDYES, IsDialogMessageW,
        KillTimer, LoadCursorW, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MSG, MessageBoxW, PostQuitMessage,
        RegisterClassW, SW_SHOW, SetTimer, SetWindowTextW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_ACTIVATE, WM_CANCELMODE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION,
        WS_CHILD, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{PCWSTR, w};

    const START: i32 = 101;
    const STOP: i32 = 102;
    const STATUS: i32 = 103;
    const TRANSCRIPT: i32 = 104;

    #[derive(Default)]
    struct Ui {
        session: LiveWindow,
        python: PathBuf,
        local_device: bool,
        cloud: Option<String>,
        screen: bool,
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
        let (start, stop, status, transcript) = UI.with_borrow(|ui| {
            (
                !ui.closing && !ui.prompting && !ui.session.is_busy(),
                ui.session.is_busy() || ui.prompting,
                ui.session.status.clone(),
                ui.session.transcript.clone(),
            )
        });
        // SAFETY: only our own child controls, no state borrow across calls.
        unsafe {
            for (id, enabled) in [(START, start), (STOP, stop)] {
                if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                    let _ = EnableWindow(child, enabled);
                }
            }
            for (id, value) in [(STATUS, status), (TRANSCRIPT, transcript)] {
                if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                    let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
                    let _ = SetWindowTextW(child, PCWSTR(wide.as_ptr()));
                }
            }
        }
    }

    fn approval(hwnd: HWND, text: PCWSTR) -> bool {
        // SAFETY: owned modal native dialog; default No.
        unsafe {
            MessageBoxW(
                Some(hwnd),
                text,
                w!("SaiVa AI Live consent"),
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
            Some((ui.python.clone(), ui.local_device, ui.cloud.clone(), ui.screen))
        });
        let Some((python, device, cloud, screen)) = selection else {
            return;
        };
        render(hwnd);
        let provider = if let Some(spec) = cloud {
            match PreparedProvider::from_live_windows_vault(&spec) {
                Ok(provider) => Some(provider),
                Err(_) => {
                    UI.with_borrow_mut(|ui| {
                        ui.prompting = false;
                        ui.session.status = "Selected Windows Credential Manager entry is unavailable.".into();
                    });
                    render(hwnd);
                    return;
                }
            }
        } else {
            None
        };
        let cloud_consent = provider.as_ref().and_then(|p| p.live_disclosure().ok()).map(|text| {
            let message = format!(
                "{text} Up to five minutes of microphone capture. Use headphones. Stop or leave this window to cancel."
            );
            message.encode_utf16().chain(Some(0)).collect::<Vec<_>>()
        });
        let mic = if let Some(wide) = cloud_consent.as_ref() {
            approval(hwnd, PCWSTR(wide.as_ptr()))
        } else {
            approval(
                hwnd,
                if device {
                    w!(
                        "Open the default microphone for up to five seconds? PCM goes only to the owned local fake LiveAgent. No screen, cloud, files or real AI. Use headphones."
                    )
                } else {
                    w!(
                        "Run the synthetic local Live fixture? No microphone, speaker, screen or cloud will be accessed."
                    )
                },
            )
        };
        let allowed = UI.with_borrow(|ui| !ui.revoked && !ui.closing);
        let speaker = mic
            && allowed
            && ((!device && provider.is_none())
                || approval(
                    hwnd,
                    if provider.is_some() {
                        w!(
                            "Play OpenAI Realtime voice responses through the default speakers? Nearby people may hear them. Stop or leaving the window cancels."
                        )
                    } else {
                        w!(
                            "Play quiet synthetic response tones through the default speakers? This is a diagnostic, not AI speech. Stop or leaving the window cancels."
                        )
                    },
                ));
        let screen_approved = !screen
            || (mic
                && speaker
                && UI.with_borrow(|ui| !ui.revoked && !ui.closing)
                && approval(
                    hwnd,
                    w!(
                        "Also share the ENTIRE primary display with OpenAI every five seconds for this Live session? Visible sensitive information may be transmitted and billed. No computer actions. Previously sent data cannot be recalled. Stop or leave this window to cancel. Approve screen sharing?"
                    ),
                ));
        let foreground = unsafe { GetForegroundWindow() } == hwnd;
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if mic && speaker && screen_approved && !ui.revoked && !ui.closing && foreground {
                let result = if let Some(provider) = provider {
                    ui.session.start_cloud(
                        python,
                        provider,
                        AudioConsent::Approved,
                        AudioConsent::Approved,
                        if screen {
                            CaptureDecision::Approved
                        } else {
                            CaptureDecision::Denied
                        },
                    )
                } else {
                    ui.session
                        .start(python, device, AudioConsent::Approved, AudioConsent::Approved)
                };
                if result.is_err() {
                    ui.session.status = "Could not start approved Live session.".into();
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

    pub fn run(python: PathBuf, local_device: bool, cloud: Option<String>, screen: bool) -> windows::core::Result<()> {
        let external = cloud.is_some();
        UI.with_borrow_mut(|ui| {
            ui.python = python;
            ui.local_device = local_device;
            ui.cloud = cloud;
            ui.screen = screen;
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
                if screen {
                    w!("SaiVa AI — OpenAI Realtime voice and screen")
                } else if external {
                    w!("SaiVa AI — OpenAI Realtime audio only")
                } else {
                    w!("SaiVa AI — local Live diagnostic")
                },
                WS_CAPTION | WS_SYSMENU,
                120,
                120,
                620,
                390,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            for (class, text, id, x, y, width, height, style) in [
                (
                    w!("STATIC"),
                    if screen {
                        w!("EXTERNAL AUDIO + PRIMARY DISPLAY — no computer actions")
                    } else if external {
                        w!("EXTERNAL AUDIO — OpenAI Realtime; no screen or tools")
                    } else if local_device {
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
                    w!("Start Live"),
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
                (
                    w!("EDIT"),
                    w!(""),
                    TRANSCRIPT,
                    16,
                    166,
                    570,
                    145,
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
