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
    use freefall_windows::win::companion_hud::{CompanionHud, CompanionState};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey, VK_F11,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_MULTILINE,
        ES_READONLY, GetDlgItem, GetForegroundWindow, GetMessageW, HMENU, IDC_ARROW, IDYES, IsDialogMessageW,
        KillTimer, LoadCursorW, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MSG, MessageBoxW, PBT_APMRESUMEAUTOMATIC,
        PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PostQuitMessage, RegisterClassW, SW_SHOW, SetTimer, SetWindowTextW,
        ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CANCELMODE, WM_CLOSE, WM_COMMAND,
        WM_DESTROY, WM_HOTKEY, WM_POWERBROADCAST, WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_BORDER, WS_CAPTION,
        WS_CHILD, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK,
        WTS_SESSION_LOGOFF,
    };
    use windows::core::{PCWSTR, w};

    const START: i32 = 101;
    const STOP: i32 = 102;
    const STATUS: i32 = 103;
    const TRANSCRIPT: i32 = 104;
    const BACKGROUND: i32 = 105;
    const STOP_HOTKEY: i32 = 106;

    fn background_available(cloud: bool, screen: bool, notifications: bool) -> bool {
        cloud && !screen && notifications
    }

    fn cancel_on_focus_loss(background: bool, foreground: bool) -> bool {
        !background && !foreground
    }

    fn revoke_on_session_event(event: u32) -> bool {
        matches!(
            event,
            WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT | WTS_SESSION_LOCK | WTS_SESSION_LOGOFF
        )
    }

    fn revoke_on_power_event(event: u32) -> bool {
        matches!(event, PBT_APMSUSPEND | PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND)
    }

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
        notifications: bool,
        background: bool,
        hotkey: bool,
        hud: CompanionHud,
    }

    thread_local! {
        static UI: RefCell<Ui> = RefCell::new(Ui::default());
    }

    fn cancel(ui: &mut Ui) {
        ui.revoked = true;
        ui.session.stop();
    }

    fn release_background(hwnd: HWND, ui: &mut Ui) {
        ui.background = false;
        if ui.hotkey {
            // SAFETY: this identifier is registered only to our owned window.
            let _ = unsafe { UnregisterHotKey(Some(hwnd), STOP_HOTKEY) };
            ui.hotkey = false;
        }
        let _ = ui.hud.update(None);
    }

    fn maintain_background(hwnd: HWND, ui: &mut Ui) {
        if !ui.session.is_busy() {
            release_background(hwnd, ui);
        } else if ui.background {
            let state = if ui.revoked {
                CompanionState::Stopping
            } else {
                CompanionState::BackgroundVoice
            };
            if ui.hud.update(Some(state)).is_err() {
                cancel(ui);
            }
        }
    }

    fn render(hwnd: HWND) {
        let (start, stop, background, status, transcript) = UI.with_borrow(|ui| {
            let start = !ui.closing && !ui.prompting && !ui.session.is_busy();
            (
                start,
                ui.session.is_busy() || ui.prompting,
                start && background_available(ui.cloud.is_some(), ui.screen, ui.notifications),
                if ui.background {
                    format!("Background microphone — Ctrl+Alt+F11 stops. {}", ui.session.status)
                } else {
                    ui.session.status.clone()
                },
                ui.session.transcript.clone(),
            )
        });
        // SAFETY: only our own child controls, no state borrow across calls.
        unsafe {
            for (id, enabled) in [(START, start), (STOP, stop), (BACKGROUND, background)] {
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
        if id != START && id != BACKGROUND {
            return;
        }
        let background = id == BACKGROUND;
        let selection = UI.with_borrow_mut(|ui| {
            if ui.closing
                || ui.prompting
                || ui.session.is_busy()
                || (background && !background_available(ui.cloud.is_some(), ui.screen, ui.notifications))
            {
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
            let focus_notice = if background {
                "Background listening requires separate approval."
            } else {
                "Stop or leave this window to cancel."
            };
            let message = format!("{text} Up to five minutes of microphone capture. Use headphones. {focus_notice}");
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
                    if provider.is_some() && background {
                        w!(
                            "Play OpenAI Realtime voice responses through the default speakers? Nearby people may hear them. Stop cancels; background capture requires separate approval."
                        )
                    } else if provider.is_some() {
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
        let background_approved = !background
            || (mic
                && speaker
                && screen_approved
                && UI.with_borrow(|ui| !ui.revoked && !ui.closing)
                && approval(
                    hwnd,
                    w!(
                        "Allow the microphone to continue sending audio to OpenAI for this session when other apps are in front? No screen sharing or computer tools. Up to five minutes. Nearby speech may be transmitted and billed. A topmost indicator stays visible. Stop, Ctrl+Alt+F11, locking Windows, disconnecting, sleep or closing the app cancels. Start background audio?"
                    ),
                ));
        let foreground = unsafe { GetForegroundWindow() } == hwnd;
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if mic && speaker && screen_approved && background_approved && !ui.revoked && !ui.closing && foreground {
                if background {
                    // Fail closed if the session-change notification, emergency stop key, or
                    // persistent microphone indicator is unavailable. Register only for this session.
                    if !background_available(ui.cloud.is_some(), ui.screen, ui.notifications) {
                        ui.session.status = "Background microphone is unavailable. No device opened.".into();
                        return;
                    }
                    let registered = unsafe {
                        RegisterHotKey(
                            Some(hwnd),
                            STOP_HOTKEY,
                            MOD_ALT | MOD_CONTROL | MOD_NOREPEAT,
                            u32::from(VK_F11.0),
                        )
                    }
                    .is_ok();
                    if !registered {
                        ui.session.status = "Stop shortcut unavailable. No device opened.".into();
                        return;
                    }
                    ui.hotkey = true;
                    if ui.hud.update(Some(CompanionState::BackgroundVoice)).is_err() {
                        release_background(hwnd, ui);
                        ui.session.status = "Microphone indicator unavailable. No device opened.".into();
                        return;
                    }
                    ui.background = true;
                }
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
                    release_background(hwnd, ui);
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
                    if ui.session.is_busy() && cancel_on_focus_loss(ui.background, foreground) {
                        cancel(ui);
                    }
                    ui.session.poll();
                    maintain_background(hwnd, ui);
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
                    if ui.session.is_busy() && cancel_on_focus_loss(ui.background, false) {
                        cancel(ui);
                    }
                });
                LRESULT(0)
            }
            WM_HOTKEY if wp.0 == STOP_HOTKEY as usize => {
                UI.with_borrow_mut(|ui| {
                    if ui.hotkey {
                        cancel(ui);
                    }
                });
                LRESULT(0)
            }
            WM_WTSSESSION_CHANGE if revoke_on_session_event(wp.0 as u32) => {
                UI.with_borrow_mut(cancel);
                LRESULT(0)
            }
            WM_POWERBROADCAST if revoke_on_power_event(wp.0 as u32) => {
                UI.with_borrow_mut(cancel);
                LRESULT(1)
            }
            WM_CANCELMODE => {
                UI.with_borrow_mut(|ui| {
                    if ui.session.is_busy() && !ui.background {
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
                UI.with_borrow_mut(|ui| {
                    cancel(ui);
                    release_background(hwnd, ui);
                    if ui.notifications {
                        // SAFETY: remove our own registration before destruction.
                        let _ = unsafe { WTSUnRegisterSessionNotification(hwnd) };
                        ui.notifications = false;
                    }
                });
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
            // Availability is deliberately conditional: without Windows session
            // revocation notifications, foreground Live remains available.
            let notifications = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION).is_ok();
            UI.with_borrow_mut(|ui| {
                ui.notifications = notifications;
                if external && !screen && !notifications {
                    ui.session.status =
                        "Background mode unavailable: Windows session notifications. Start Live remains available."
                            .into();
                }
            });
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
                    142,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Stop"),
                    STOP,
                    168,
                    114,
                    100,
                    34,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ),
                (
                    w!("BUTTON"),
                    w!("Start background audio"),
                    BACKGROUND,
                    278,
                    114,
                    260,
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
                if id == BACKGROUND && (!external || screen) {
                    let _ = ShowWindow(control, windows::Win32::UI::WindowsAndMessaging::SW_HIDE);
                }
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
                    let error = windows::core::Error::from_thread();
                    UI.with_borrow_mut(cancel);
                    let _ = DestroyWindow(hwnd);
                    return Err(error);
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn background_requires_cloud_audio_only_and_session_notifications() {
            assert!(background_available(true, false, true));
            assert!(!background_available(false, false, true));
            assert!(!background_available(true, true, true));
            assert!(!background_available(true, false, false));
        }

        #[test]
        fn foreground_loss_and_windows_session_events_are_distinct_revocation_paths() {
            assert!(cancel_on_focus_loss(false, false));
            assert!(!cancel_on_focus_loss(false, true));
            assert!(!cancel_on_focus_loss(true, false));
            for event in [
                WTS_CONSOLE_DISCONNECT,
                WTS_REMOTE_DISCONNECT,
                WTS_SESSION_LOCK,
                WTS_SESSION_LOGOFF,
            ] {
                assert!(revoke_on_session_event(event));
            }
            assert!(!revoke_on_session_event(0));
            for event in [PBT_APMSUSPEND, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND] {
                assert!(revoke_on_power_event(event));
            }
            assert!(!revoke_on_power_event(0));
        }
    }
}
