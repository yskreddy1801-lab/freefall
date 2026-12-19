//! Native Win32 preview. Real cloud capture requires separate explicit approval.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-native-preview runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mcp = args
        .first()
        .is_some_and(|arg| arg == "--cloud-vault-private-mcp" || arg == "--cloud-vault-background-mcp");
    let background = args
        .first()
        .is_some_and(|arg| arg == "--cloud-vault-background" || arg == "--cloud-vault-background-mcp");
    let guide = args.first().is_some_and(|arg| arg == "--cloud-vault-guide");
    let drive = args.first().is_some_and(|arg| arg == "--cloud-vault-drive");
    let private = mcp
        || drive
        || background
        || args
            .first()
            .is_some_and(|arg| arg == "--offline-private" || arg == "--cloud-vault-private");
    let (python, capture, cloud, vault) = match args.as_slice() {
        [] => (None, false, None, false),
        [flag, path] if flag == "--offline-brain" => (Some(std::path::PathBuf::from(path)), false, None, false),
        [flag, path] if flag == "--offline-capture" || flag == "--offline-private" => {
            (Some(std::path::PathBuf::from(path)), true, None, false)
        }
        [flag, path, spec] if flag == "--cloud-synthetic" && spec.to_str().is_some() => (
            Some(std::path::PathBuf::from(path)),
            false,
            spec.to_str().map(str::to_owned),
            false,
        ),
        [flag, path, spec] if flag == "--cloud-vault-synthetic" && spec.to_str().is_some() => (
            Some(std::path::PathBuf::from(path)),
            false,
            spec.to_str().map(str::to_owned),
            true,
        ),
        [flag, path, spec]
            if (flag == "--cloud-vault-capture"
                || flag == "--cloud-vault-private"
                || flag == "--cloud-vault-private-mcp"
                || flag == "--cloud-vault-background-mcp"
                || flag == "--cloud-vault-background"
                || flag == "--cloud-vault-guide"
                || flag == "--cloud-vault-drive")
                && spec.to_str().is_some() =>
        {
            (
                Some(std::path::PathBuf::from(path)),
                true,
                spec.to_str().map(str::to_owned),
                true,
            )
        }
        _ => {
            eprintln!("usage: freefall-native-preview [--offline-brain|--offline-capture ABSOLUTE_PYTHON]");
            eprintln!("       freefall-native-preview --offline-private ABSOLUTE_PYTHON");
            eprintln!("       freefall-native-preview --cloud-synthetic ABSOLUTE_PYTHON VENDOR:MODEL");
            eprintln!("       freefall-native-preview --cloud-vault-synthetic ABSOLUTE_PYTHON VENDOR:MODEL");
            eprintln!("       freefall-native-preview --cloud-vault-capture ABSOLUTE_PYTHON VENDOR:MODEL");
            eprintln!("       freefall-native-preview --cloud-vault-private ABSOLUTE_PYTHON VENDOR:MODEL");
            eprintln!("       freefall-native-preview --cloud-vault-background ABSOLUTE_PYTHON VENDOR:MODEL");
            std::process::exit(2);
        }
    };
    if let Err(error) = app::run(python, capture, cloud, vault, private, background, guide, drive, mcp) {
        eprintln!("native preview: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use freefall_windows::audio::AudioConsent;
    use freefall_windows::audio_preview::{Phase as SpeechPhase, Preview as SpeechPreview};
    use freefall_windows::desktop_preview::{Phase, Preview};
    use freefall_windows::desktop_provider::PreparedProvider;
    use freefall_windows::desktop_session::CaptureDecision;
    use freefall_windows::live_window::{LiveWindow, VoiceTask, VoiceTaskStep};
    use freefall_windows::private_apps::{self, PrivateApp};
    use freefall_windows::voice_preview::{AutoNarration, VoicePreview, approved_text};
    use freefall_windows::win::companion_hud::CompanionState;
    use freefall_windows::win::guide_overlay::GuideColor;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, GetAsyncKeyState, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
        VK_CONTROL, VK_MENU, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, DefWindowProcW,
        DestroyWindow, DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetDlgItem, GetMessageW,
        GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IDYES, IsDialogMessageW, KillTimer, LoadCursorW,
        MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MSG, MessageBoxW, PostQuitMessage, RegisterClassW, SW_SHOW,
        SendMessageW, SetTimer, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
        WM_DESTROY, WM_HOTKEY, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_MINIMIZEBOX, WS_SYSMENU,
        WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{PCWSTR, w};

    const START: i32 = 101;
    const STOP: i32 = 102;
    const REQUEST: i32 = 103;
    const SEND: i32 = 104;
    const STATUS: i32 = 105;
    const REPLY: i32 = 106;
    const APP_PICKER: i32 = 107;
    const SPEAK: i32 = 108;
    const STOP_VOICE: i32 = 109;
    const RECORD_SPEECH: i32 = 110;
    const TRANSCRIBE_SPEECH: i32 = 111;
    const DISCARD_SPEECH: i32 = 112;
    const CLEAR_GUIDE: i32 = 113;
    const HUD_TOGGLE: i32 = 114;
    const ARM_PTT: i32 = 115;
    const AUTO_VOICE: i32 = 116;
    const CONFIRM_TEXT: i32 = 117;
    const CONFIRM_YES: i32 = 118;
    const CONFIRM_NO: i32 = 119;
    const LIVE_MODEL: i32 = 120;
    const LIVE_START: i32 = 121;
    const LIVE_STOP: i32 = 122;
    const LIVE_STAGE: i32 = 123;
    const LIVE_TEXT: i32 = 124;
    const LIVE_TASK_START: i32 = 125;
    const GUIDE_ANIMATION: i32 = 126;
    const GUIDE_COLOR: i32 = 127;
    const HOTKEY_ID: i32 = 900;

    #[derive(Default)]
    struct Ui {
        preview: Preview,
        voice: VoicePreview,
        auto_voice: AutoNarration,
        speech: SpeechPreview,
        live: LiveWindow,
        voice_task: VoiceTask,
        closing: bool,
        offline_python: Option<PathBuf>,
        capture: bool,
        cloud: Option<String>,
        vault: bool,
        prompting: bool,
        private: bool,
        background: bool,
        guide: bool,
        guide_color: GuideColor,
        guide_animated: bool,
        drive: bool,
        mcp: bool,
        apps: Vec<PrivateApp>,
        hud: bool,
        ptt_until: Option<Instant>,
        ptt_holding: bool,
    }

    thread_local! {
        static GUIDE_OVERLAY: RefCell<freefall_windows::win::guide_overlay::GuideScene> = RefCell::new(Default::default());
        static HUD: RefCell<freefall_windows::win::companion_hud::CompanionHud> = RefCell::new(Default::default());
        static UI: RefCell<Ui> = RefCell::new(Ui::default());
    }

    fn set_text(hwnd: HWND, id: i32, value: &str) {
        // SAFETY: own child control.
        if let Ok(child) = unsafe { GetDlgItem(Some(hwnd), id) } {
            freefall_windows::win::ui::update_text(child, value);
        }
    }

    fn enable(hwnd: HWND, id: i32, allowed: bool) {
        // SAFETY: our own child window.
        unsafe {
            if let Ok(child) = GetDlgItem(Some(hwnd), id) {
                let _ = EnableWindow(child, allowed);
            }
        }
    }

    fn request(hwnd: HWND) -> Result<String, String> {
        read_field(hwnd, REQUEST, 4000)
    }

    fn read_field(hwnd: HWND, id: i32, limit: i32) -> Result<String, String> {
        // SAFETY: own edit control; bounded buffer remains live during the call.
        unsafe {
            let child = GetDlgItem(Some(hwnd), id).map_err(|_| "field unavailable")?;
            let len = GetWindowTextLengthW(child);
            if !(1..=limit).contains(&len) {
                return Err("enter a request of 1–4000 UTF-16 units".into());
            }
            let mut text = vec![0u16; len as usize + 1];
            let read = GetWindowTextW(child, &mut text);
            if read != len {
                return Err("request changed or could not be read".into());
            }
            String::from_utf16(&text[..read as usize]).map_err(|_| "invalid request text".into())
        }
    }

    fn render(hwnd: HWND) {
        // Release the state borrow before any window API can reenter wndproc.
        let (start, stop, send, speak, stop_voice, record, transcribe, discard, status, reply) = UI.with_borrow(|ui| {
            let p = &ui.preview;
            let speech_ready = !ui.closing
                && !ui.prompting
                && p.phase == Phase::Ready
                && !p.busy
                && !ui.voice.is_busy()
                && !ui.speech.is_busy()
                && !ui.live.is_busy()
                && ui.ptt_until.is_none();
            (
                !ui.closing
                    && !ui.prompting
                    && !p.is_open()
                    && !ui.voice.is_busy()
                    && !ui.speech.is_busy()
                    && !ui.live.is_busy(),
                !ui.closing && matches!(p.phase, Phase::Starting | Phase::Ready),
                speech_ready,
                !ui.closing
                    && !ui.prompting
                    && p.phase == Phase::Ready
                    && !p.busy
                    && !ui.voice.is_busy()
                    && !ui.speech.is_busy()
                    && !ui.live.is_busy()
                    && ui.ptt_until.is_none()
                    && approved_text(AudioConsent::Approved, &p.reply).is_ok(),
                ui.voice.is_busy(),
                speech_ready && ui.offline_python.is_some(),
                speech_ready && ui.offline_python.is_some() && ui.speech.has_recording(),
                ui.speech.is_busy() || ui.speech.has_recording(),
                if ui.speech.is_busy() || ui.speech.has_recording() {
                    ui.speech.status.into()
                } else if ui.voice.is_busy() {
                    "Reading response aloud. Stop voice to cancel.".into()
                } else {
                    p.status.clone()
                },
                p.reply.clone(),
            )
        });
        enable(hwnd, START, start);
        enable(hwnd, APP_PICKER, start);
        enable(hwnd, STOP, stop);
        enable(hwnd, SEND, send);
        enable(hwnd, REQUEST, send);
        enable(hwnd, SPEAK, speak);
        enable(hwnd, STOP_VOICE, stop_voice);
        enable(hwnd, RECORD_SPEECH, record);
        enable(hwnd, TRANSCRIBE_SPEECH, transcribe);
        enable(hwnd, DISCARD_SPEECH, discard);
        set_text(hwnd, STATUS, &status);
        set_text(hwnd, REPLY, &reply);
        let confirmation = UI.with_borrow(|ui| ui.preview.confirmation().map(str::to_owned));
        set_text(
            hwnd,
            CONFIRM_TEXT,
            confirmation.as_deref().unwrap_or("No action awaiting approval."),
        );
        enable(hwnd, CONFIRM_YES, confirmation.is_some());
        enable(hwnd, CONFIRM_NO, confirmation.is_some());
        let (hud, enabled, armed, arm_allowed) = UI.with_borrow(|ui| {
            let status = if !ui.hud || ui.closing || !ui.preview.is_open() {
                None
            } else if ui.preview.phase == Phase::Stopping {
                Some(CompanionState::Stopping)
            } else if ui.preview.phase == Phase::Starting {
                Some(CompanionState::Starting)
            } else if ui.preview.confirmation().is_some() {
                Some(CompanionState::AwaitingApproval)
            } else if ui.speech.phase == SpeechPhase::Recording {
                Some(CompanionState::LocalListening)
            } else if ui.live.is_busy() {
                Some(CompanionState::Live)
            } else if ui.voice.is_busy() {
                Some(CompanionState::Speaking)
            } else if ui.preview.phase == Phase::Ready && ui.preview.busy {
                Some(CompanionState::Working)
            } else if ui.ptt_until.is_some() {
                Some(CompanionState::Armed)
            } else {
                Some(CompanionState::Active)
            };
            (status, ui.hud, ui.ptt_until.is_some(), ptt_available(ui))
        });
        set_text(
            hwnd,
            HUD_TOGGLE,
            if enabled { "Hide companion" } else { "Show companion" },
        );
        set_text(
            hwnd,
            ARM_PTT,
            if armed {
                "Disarm push-to-talk"
            } else {
                "Arm Ctrl+Alt+Space"
            },
        );
        enable(hwnd, ARM_PTT, armed || arm_allowed);
        let (auto, available) = UI.with_borrow(|ui| {
            (
                ui.auto_voice.enabled(),
                !ui.closing && !ui.prompting && ui.preview.phase == Phase::Ready,
            )
        });
        set_text(
            hwnd,
            AUTO_VOICE,
            if auto { "Auto voice: On" } else { "Auto voice: Off" },
        );
        enable(hwnd, AUTO_VOICE, available && !UI.with_borrow(|ui| ui.live.is_busy()));
        let live_state = UI.with_borrow(|ui| {
            let busy = ui.live.is_busy();
            let ready = ui.background
                && ui.vault
                && !ui.closing
                && !ui.prompting
                && ui.preview.phase == Phase::Ready
                && !ui.preview.busy;
            (
                ready
                    && !busy
                    && !ui.voice_task.active()
                    && !ui.voice.is_busy()
                    && !ui.speech.is_busy()
                    && ui.ptt_until.is_none(),
                busy || ui.voice_task.active(),
                ready && busy && !ui.voice_task.active() && ui.live.spoken_request().is_some(),
                format!("{}\r\n{}", ui.live.status, ui.live.transcript),
            )
        });
        enable(hwnd, LIVE_MODEL, live_state.0);
        enable(hwnd, LIVE_START, live_state.0);
        enable(hwnd, LIVE_TASK_START, live_state.0);
        enable(hwnd, LIVE_STOP, live_state.1);
        enable(hwnd, LIVE_STAGE, live_state.2);
        set_text(hwnd, LIVE_TEXT, &live_state.3);
        let (marks, color, animated, guide) =
            UI.with_borrow(|ui| (ui.preview.guide_marks(), ui.guide_color, ui.guide_animated, ui.guide));
        if guide {
            set_text(hwnd, GUIDE_ANIMATION, if animated { "Ink: On" } else { "Ink: Off" });
            set_text(hwnd, GUIDE_COLOR, color.label());
        }
        let anchor = marks.last().and_then(|mark| mark.anchor());
        if HUD
            .with_borrow_mut(|hud_window| hud_window.update_at(hud, anchor))
            .is_err()
        {
            UI.with_borrow_mut(|ui| ui.hud = false);
        }
        enable(hwnd, CLEAR_GUIDE, !marks.is_empty());
        if GUIDE_OVERLAY
            .with_borrow_mut(|overlay| overlay.update_with_options(&marks, color, animated))
            .is_err()
        {
            UI.with_borrow_mut(|ui| ui.preview.clear_guide());
            set_text(
                hwnd,
                STATUS,
                "Guide overlay unavailable; textual advice remains available.",
            );
        }
    }

    fn selected_app(hwnd: HWND) -> Result<PrivateApp, String> {
        // SAFETY: the owned dropdown and synchronous index query; no pointer payload.
        let index = unsafe {
            let picker = GetDlgItem(Some(hwnd), APP_PICKER).map_err(|_| "application picker unavailable")?;
            SendMessageW(picker, CB_GETCURSEL, None, None).0
        };
        if index < 0 {
            return Err("select an application first".into());
        }
        UI.with_borrow(|ui| {
            ui.apps
                .get(index as usize)
                .cloned()
                .ok_or("invalid application selection".into())
        })
    }

    fn ptt_available(ui: &Ui) -> bool {
        !ui.closing
            && !ui.prompting
            && ui.preview.phase == Phase::Ready
            && !ui.preview.busy
            && !ui.voice.is_busy()
            && !ui.speech.is_busy()
            && !ui.live.is_busy()
            && ui.offline_python.is_some()
    }

    fn chord_down() -> bool {
        // SAFETY: inspect only the three keys in the user-approved shortcut.
        unsafe {
            [VK_CONTROL, VK_MENU, VK_SPACE]
                .into_iter()
                .all(|key| GetAsyncKeyState(i32::from(key.0)) < 0)
        }
    }

    fn disarm_ptt(hwnd: HWND, discard: bool) {
        let registered = UI.with_borrow_mut(|ui| {
            let registered = ui.ptt_until.take().is_some();
            if registered && ui.ptt_holding {
                if discard {
                    ui.speech.stop();
                } else {
                    ui.speech.end_hold();
                }
            }
            ui.ptt_holding = false;
            registered
        });
        if registered {
            // SAFETY: registration belongs to this window.
            let _ = unsafe { UnregisterHotKey(Some(hwnd), HOTKEY_ID) };
        }
    }

    fn arm_ptt(hwnd: HWND) -> Result<(), String> {
        if UI.with_borrow(|ui| ui.ptt_until.is_some()) {
            disarm_ptt(hwnd, true);
            return Ok(());
        }
        if !UI.with_borrow(ptt_available) {
            return Err("push-to-talk requires an idle approved session".into());
        }
        UI.with_borrow_mut(|ui| ui.prompting = true);
        render(hwnd);
        // SAFETY: explicit default-No consent for one local recording.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                w!(
                    "Arm one local recording for the next 60 seconds? Hold Ctrl+Alt+Space, then release (maximum 15 seconds). Audio stays local; transcription and Send require separate approval. Disarm, Stop or Close cancels."
                ),
                w!("SaiVa AI global push-to-talk consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| ui.prompting = false);
        if !approved || !UI.with_borrow(ptt_available) {
            return Ok(());
        }
        // SAFETY: system-managed shortcut, no keyboard hook or arbitrary key logging.
        unsafe {
            RegisterHotKey(
                Some(hwnd),
                HOTKEY_ID,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                u32::from(VK_SPACE.0),
            )
        }
        .map_err(|_| "Ctrl+Alt+Space is unavailable")?;
        UI.with_borrow_mut(|ui| {
            ui.ptt_until = Some(Instant::now() + Duration::from_secs(60));
            ui.preview.status = "Armed for one local recording. Hold Ctrl+Alt+Space.".into();
        });
        Ok(())
    }

    fn ptt_pressed(hwnd: HWND) {
        if !chord_down() {
            return;
        }
        let result = UI.with_borrow_mut(|ui| {
            if ui.ptt_holding || !ui.ptt_until.is_some_and(|until| Instant::now() < until) || !ptt_available(ui) {
                return Ok(());
            }
            ui.speech.begin_hold(AudioConsent::Approved)?;
            ui.ptt_holding = true;
            Ok::<(), String>(())
        });
        if let Err(error) = result {
            disarm_ptt(hwnd, true);
            UI.with_borrow_mut(|ui| ui.preview.status = error);
        }
    }

    fn ptt_tick(hwnd: HWND) {
        let (cancel, finish) = UI.with_borrow(|ui| {
            let Some(until) = ui.ptt_until else {
                return (false, false);
            };
            (
                ui.closing || ui.preview.phase != Phase::Ready || (!ui.ptt_holding && Instant::now() >= until),
                ui.ptt_holding && (!chord_down() || !ui.speech.is_busy()),
            )
        });
        if cancel || finish {
            disarm_ptt(hwnd, cancel);
        }
    }

    fn toggle_auto_voice(hwnd: HWND) -> Result<(), String> {
        if UI.with_borrow_mut(|ui| {
            if ui.auto_voice.enabled() {
                ui.auto_voice.set(false, ui.preview.reply_revision);
                ui.voice.stop();
                true
            } else {
                false
            }
        }) {
            return Ok(());
        }
        UI.with_borrow_mut(|ui| ui.prompting = true);
        render(hwnd);
        // SAFETY: owned, default-No dialog. Approval is for this session only.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                w!(
                    "Automatically read new assistant replies aloud with the local Windows voice during this session? Nearby people may hear the content. Turn Auto voice off or stop the session to revoke."
                ),
                w!("SaiVa AI automatic voice consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if approved && !ui.closing && ui.preview.phase == Phase::Ready {
                ui.auto_voice.set(true, ui.preview.reply_revision);
            }
        });
        Ok(())
    }

    fn start_live_task_voice(hwnd: HWND, execute: bool) -> Result<(), String> {
        let model = read_field(hwnd, LIVE_MODEL, 256)?;
        let provider = PreparedProvider::from_live_windows_vault(model.trim())?;
        let purpose = if execute {
            "Speak one command starting with SaiVa execute. The first matching final user transcript is submitted to the already approved Background task after Live closes. Misrecognition or nearby voices can trigger a task; use headphones and a quiet room. Sensitive actions still require approval. Stop Live cancels the command before submission. Authorization expires after 90 seconds."
        } else {
            "Live voice is audio-only here. Its final user transcript can be staged in the task box for review. No automatic computer action is executed. Stop Live or Stop session revokes microphone access."
        };
        let disclosure = format!("{}\r\n{purpose}", provider.live_disclosure()?);
        let python = UI.with_borrow_mut(|ui| {
            if !ui.background
                || !ui.vault
                || ui.closing
                || ui.prompting
                || ui.preview.phase != Phase::Ready
                || ui.preview.busy
                || ui.live.is_busy()
                || ui.voice_task.active()
                || ui.voice.is_busy()
                || ui.speech.is_busy()
                || ui.ptt_until.is_some()
            {
                return Err("Live voice requires an idle approved Background session".to_owned());
            }
            let path = ui.offline_python.clone().ok_or("trusted Python executable required")?;
            ui.prompting = true;
            Ok(path)
        })?;
        render(hwnd);
        let wide: Vec<u16> = disclosure.encode_utf16().chain(Some(0)).collect();
        // SAFETY: owned default-No approval; no device opens on denial.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                PCWSTR(wide.as_ptr()),
                w!("SaiVa AI Live task voice consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if approved && !ui.closing && ui.preview.phase == Phase::Ready && !ui.preview.busy {
                ui.auto_voice.set(false, ui.preview.reply_revision);
                ui.live.start_cloud(
                    python,
                    provider,
                    AudioConsent::Approved,
                    AudioConsent::Approved,
                    CaptureDecision::Denied,
                )?;
                if execute {
                    ui.voice_task.arm(Instant::now());
                    ui.preview.status = "Voice task armed. Say SaiVa execute followed by one task.".into();
                }
            }
            Ok(())
        })
    }

    fn stage_live_task(hwnd: HWND) -> Result<(), String> {
        let draft = UI.with_borrow_mut(|ui| {
            if ui.closing
                || ui.prompting
                || ui.voice_task.active()
                || ui.preview.phase != Phase::Ready
                || ui.preview.busy
            {
                return Err("Background task unavailable".to_owned());
            }
            let text = ui
                .live
                .spoken_request()
                .ok_or("No final spoken request yet")?
                .to_owned();
            ui.live.stop();
            ui.preview.status = "Spoken request staged. Review it and press Send after Live closes.".into();
            Ok(text)
        })?;
        set_text(hwnd, REQUEST, &draft);
        Ok(())
    }

    fn speak_response(hwnd: HWND) -> Result<(), String> {
        let snapshot = UI.with_borrow_mut(|ui| {
            if ui.closing
                || ui.prompting
                || ui.ptt_until.is_some()
                || ui.voice.is_busy()
                || ui.speech.is_busy()
                || ui.live.is_busy()
                || ui.preview.phase != Phase::Ready
                || ui.preview.busy
            {
                return Err("response narration unavailable".to_owned());
            }
            let text = approved_text(AudioConsent::Approved, &ui.preview.reply)?;
            ui.prompting = true;
            Ok(text)
        })?;
        render(hwnd);
        // SAFETY: native owned consent dialog, defaults to No.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                w!(
                    "Read the displayed response aloud through the installed Windows system voice? Nearby people may hear it. Stop voice or Stop session cancels. No external TTS service is called by SaiVa AI."
                ),
                w!("SaiVa AI voice consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if approved
                && !ui.closing
                && ui.preview.phase == Phase::Ready
                && !ui.preview.busy
                && ui.preview.reply == snapshot
            {
                ui.voice.speak(AudioConsent::Approved, &snapshot)?;
            }
            Ok(())
        })
    }

    fn speech_command(hwnd: HWND, transcribe: bool) -> Result<(), String> {
        let python = UI.with_borrow_mut(|ui| {
            if ui.closing
                || ui.prompting
                || ui.ptt_until.is_some()
                || ui.preview.phase != Phase::Ready
                || ui.preview.busy
                || ui.voice.is_busy()
                || ui.speech.is_busy()
                || ui.live.is_busy()
                || (transcribe && !ui.speech.has_recording())
            {
                return Err("local speech unavailable".to_owned());
            }
            let python = ui.offline_python.clone().ok_or("trusted Python executable required")?;
            ui.prompting = true;
            Ok(python)
        })?;
        render(hwnd);
        // SAFETY: native consent dialog owned by this window, default No.
        let approved = unsafe {
            MessageBoxW(
                Some(hwnd),
                if transcribe {
                    w!(
                        "Transcribe this recording using the installed local Whisper model? The resulting text replaces the Request field for review. Nothing is sent until you press Send."
                    )
                } else {
                    w!(
                        "Record the default microphone for up to five seconds? Audio stays local. Stop or Discard cancels."
                    )
                },
                w!("SaiVa AI local speech consent"),
                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
            ) == IDYES
        };
        UI.with_borrow_mut(|ui| {
            ui.prompting = false;
            if !approved || ui.closing || ui.preview.phase != Phase::Ready || ui.preview.busy {
                return Ok(());
            }
            if transcribe {
                ui.speech.transcribe(python, AudioConsent::Approved)
            } else {
                ui.speech.record(AudioConsent::Approved)
            }
        })
    }

    fn command(hwnd: HWND, id: i32) {
        let result = match id {
            START => {
                let selection = UI.with_borrow_mut(|ui| {
                    if ui.closing || ui.prompting || ui.preview.is_open() || ui.voice.is_busy() || ui.speech.is_busy() {
                        return None;
                    }
                    ui.prompting = true;
                    Some((
                        ui.offline_python.clone(),
                        ui.capture,
                        ui.cloud.clone(),
                        ui.vault,
                        ui.private,
                        ui.background,
                        ui.guide,
                        ui.drive,
                        ui.mcp,
                    ))
                });
                let Some((python, capture, cloud, vault, private, background, guide, drive, mcp)) = selection else {
                    return;
                };
                let app = match private.then(|| selected_app(hwnd)).transpose() {
                    Ok(app) => app,
                    Err(error) => {
                        UI.with_borrow_mut(|ui| {
                            ui.prompting = false;
                            ui.preview.status = error;
                        });
                        render(hwnd);
                        return;
                    }
                };
                let prepare = if vault {
                    PreparedProvider::from_windows_vault
                } else {
                    PreparedProvider::from_environment
                };
                let prepared = match cloud.as_deref().map(prepare).transpose() {
                    Ok(p) => p,
                    Err(error) => {
                        UI.with_borrow_mut(|ui| {
                            ui.prompting = false;
                            ui.preview.status = error;
                        });
                        render(hwnd);
                        return;
                    }
                };
                let cloud_text: Vec<u16>;
                let disclosure = if let Some(app) = &app {
                    let text = match &prepared {
                        Some(provider) => app.cloud_disclosure(provider),
                        None => app.disclosure(),
                    };
                    cloud_text = text.encode_utf16().chain(Some(0)).collect();
                    PCWSTR(cloud_text.as_ptr())
                } else if let Some(provider) = &prepared {
                    let scope = if capture {
                        "Share the ENTIRE PRIMARY DISPLAY, including any visible sensitive data, with this provider when you submit a request. OpenRouter may route data to its downstream model provider. No microphone or real input actions. Windows shows a capture border. Stop or Close ends the session; Esc twice is also supported except when elevated windows prevent the shortcut. Provider charges and retention apply. Previously sent data cannot be recalled. Start sharing?"
                    } else {
                        "Only synthetic fixture images and your typed requests are sent. No actual screen or microphone is captured. Provider charges and retention may apply. Start?"
                    };
                    cloud_text = format!("{} {scope}", provider.disclosure())
                        .encode_utf16()
                        .chain(Some(0))
                        .collect();
                    PCWSTR(cloud_text.as_ptr())
                } else if capture {
                    w!(
                        "Share the entire primary display (including visible private information) with the local offline test brain until Stop or Close? Frames go to the trusted local Python process only, with no external model, audio, or real input. Windows shows a capture border. Press Esc twice to stop; elevated windows may block that shortcut, so use Stop or Close. Start sharing?"
                    )
                } else if python.is_some() {
                    w!(
                        "Launch the trusted Python offline test brain? Only synthetic frames are sent over authenticated local IPC. No real screen, microphone or external model is used."
                    )
                } else {
                    w!(
                        "This preview uses simulated data only. No screen, microphone, provider or real input is accessed. Start?"
                    )
                };
                // SAFETY: explicit native dialog owned by the preview.
                let approved = unsafe {
                    MessageBoxW(
                        Some(hwnd),
                        disclosure,
                        if private && cloud.is_some() {
                            w!("SaiVa AI private cloud sharing")
                        } else if private {
                            w!("SaiVa AI private application sharing")
                        } else if capture && cloud.is_some() {
                            w!("SaiVa AI cloud screen sharing")
                        } else {
                            w!("SaiVa AI simulation")
                        },
                        MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
                    ) == IDYES
                };
                // The initial sharing approval does not authorize actions.
                let actions_approved = !(background || drive)
                    || (approved
                        && !UI.with_borrow(|ui| ui.closing)
                        // SAFETY: second owned native consent dialog; default No.
                        && unsafe {
                            MessageBoxW(
                                Some(hwnd),
                                if drive {
                                    w!("Allow actual pointer clicks, scroll, plain text and limited navigation keys in the selected foreground application, and share its non-password accessibility data? Actions may change real data. Global shortcuts, holds and drags are denied; sensitive actions require explicit approval. After Send, bring only the selected app forward. Stop or Esc twice ends consent. Use a disposable app.")
                                } else {
                                    w!(
                                    "Allow SaiVa AI to read the selected application's non-password accessibility controls and values, send that data to the selected provider, and operate its supported controls? Buttons and text may change real data. Raw mouse and keyboard injection are denied; sensitive actions require explicit approval. Use a disposable test app. Stop or Close ends permission. Approve private background actions?"
                                    )
                                },
                                w!("SaiVa AI private action consent"),
                                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
                            ) == IDYES
                        });
                // Separate approval to expose this private read-only session to a local MCP client.
                let mcp_approved = !mcp
                    || (approved
                        && !UI.with_borrow(|ui| ui.closing)
                        && unsafe {
                            MessageBoxW(
                                Some(hwnd),
                                if background {
                                    w!(
                                        "Allow the approved local MCP client to submit tasks or directly press, focus or type into listed accessibility controls of this selected application, read its screenshots and cancel tasks? The client may retain or forward data. Existing action safety checks apply. No mode or provider changes. Stop session revokes access."
                                    )
                                } else {
                                    w!(
                                        "Allow a local MCP client to observe the approved private application, submit read-only questions, inspect tasks and cancel tasks? The client may retain or forward screenshots. Stop session revokes access."
                                    )
                                },
                                w!("SaiVa AI private MCP consent"),
                                MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
                            ) == IDYES
                        });
                let allowed = UI.with_borrow_mut(|ui| {
                    ui.prompting = false;
                    approved && actions_approved && mcp_approved && !ui.closing && !ui.preview.is_open()
                });
                if !allowed {
                    render(hwnd);
                    return;
                }
                UI.with_borrow_mut(|ui| {
                    if let Some(app) = app {
                        return match (python, prepared) {
                            (Some(path), Some(provider)) if vault && drive => ui.preview.start_cloud_drive(
                                path,
                                provider,
                                app,
                                CaptureDecision::Approved,
                                CaptureDecision::Approved,
                            ),
                            (Some(path), Some(provider)) if vault && background => ui.preview.start_cloud_background(
                                path,
                                if mcp { provider.approve_private_mcp() } else { provider },
                                app,
                                CaptureDecision::Approved,
                                CaptureDecision::Approved,
                            ),
                            (Some(path), Some(provider)) if vault => ui.preview.start_cloud_private(
                                path,
                                if mcp { provider.approve_private_mcp() } else { provider },
                                app,
                                CaptureDecision::Approved,
                            ),
                            (Some(_), Some(_)) => Err("private cloud sharing requires Windows vault mode".into()),
                            (Some(path), None) => {
                                ui.preview.start_offline_private(path, app, CaptureDecision::Approved)
                            }
                            (None, _) => Err("trusted Python executable required".into()),
                        };
                    }
                    match (python, prepared) {
                        (Some(path), Some(provider)) if guide && vault => {
                            ui.preview.start_cloud_guide(path, provider, CaptureDecision::Approved)
                        }
                        (Some(path), Some(provider)) if capture && vault => {
                            ui.preview
                                .start_cloud_capture(path, provider, CaptureDecision::Approved)
                        }
                        (Some(_), Some(_)) if capture => Err("real cloud capture requires Windows vault mode".into()),
                        (Some(path), Some(provider)) => {
                            ui.preview
                                .start_cloud_synthetic(path, provider, CaptureDecision::Approved)
                        }
                        (Some(path), None) if capture => {
                            ui.preview.start_offline_capture(path, CaptureDecision::Approved)
                        }
                        (Some(path), None) => ui.preview.start_offline(path, true),
                        (None, None) => ui.preview.start(true),
                        (None, Some(_)) => Err("trusted Python executable required".into()),
                    }
                })
            }
            STOP => {
                disarm_ptt(hwnd, true);
                UI.with_borrow_mut(|ui| {
                    ui.voice.stop();
                    ui.speech.stop();
                    ui.voice_task.cancel();
                    ui.live.stop();
                    ui.preview.stop();
                });
                Ok(())
            }
            STOP_VOICE => {
                UI.with_borrow_mut(|ui| ui.voice.stop());
                Ok(())
            }
            SPEAK => speak_response(hwnd),
            AUTO_VOICE => toggle_auto_voice(hwnd),
            LIVE_START => start_live_task_voice(hwnd, false),
            LIVE_TASK_START => start_live_task_voice(hwnd, true),
            LIVE_STOP => {
                UI.with_borrow_mut(|ui| {
                    ui.voice_task.cancel();
                    ui.live.stop();
                });
                Ok(())
            }
            LIVE_STAGE => stage_live_task(hwnd),
            CONFIRM_YES | CONFIRM_NO => UI.with_borrow_mut(|ui| ui.preview.answer_confirmation(id == CONFIRM_YES)),
            RECORD_SPEECH => speech_command(hwnd, false),
            TRANSCRIBE_SPEECH => speech_command(hwnd, true),
            CLEAR_GUIDE => {
                UI.with_borrow_mut(|ui| ui.preview.clear_guide());
                Ok(())
            }
            GUIDE_ANIMATION => {
                UI.with_borrow_mut(|ui| {
                    if ui.guide {
                        ui.guide_animated = !ui.guide_animated;
                    }
                });
                Ok(())
            }
            GUIDE_COLOR => {
                UI.with_borrow_mut(|ui| {
                    if ui.guide {
                        ui.guide_color = ui.guide_color.next();
                    }
                });
                Ok(())
            }
            HUD_TOGGLE => {
                UI.with_borrow_mut(|ui| ui.hud = !ui.hud);
                Ok(())
            }
            ARM_PTT => arm_ptt(hwnd),
            DISCARD_SPEECH => {
                disarm_ptt(hwnd, true);
                UI.with_borrow_mut(|ui| ui.speech.stop());
                Ok(())
            }
            SEND => request(hwnd).and_then(|text| {
                UI.with_borrow_mut(|ui| {
                    if ui.closing
                        || ui.prompting
                        || ui.ptt_until.is_some()
                        || ui.voice.is_busy()
                        || ui.speech.is_busy()
                        || ui.live.is_busy()
                    {
                        return Err("request unavailable during consent or narration".into());
                    }
                    ui.preview.submit(text)
                })?;
                set_text(hwnd, REQUEST, "");
                Ok(())
            }),
            _ => return,
        };
        if let Err(error) = result {
            UI.with_borrow_mut(|ui| ui.preview.status = error);
        }
        render(hwnd);
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND if ((wparam.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                command(hwnd, (wparam.0 & 0xffff) as i32);
                LRESULT(0)
            }
            WM_HOTKEY if wparam.0 == HOTKEY_ID as usize => {
                ptt_pressed(hwnd);
                render(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                let (close, draft) = UI.with_borrow_mut(|ui| {
                    ui.preview.poll();
                    if ui.preview.phase != Phase::Ready {
                        ui.auto_voice.set(false, ui.preview.reply_revision);
                        ui.voice.stop();
                        ui.speech.stop();
                        ui.voice_task.cancel();
                        ui.live.stop();
                    }
                    ui.live.poll();
                    let voice_ready = ui.background
                        && ui.vault
                        && !ui.closing
                        && !ui.prompting
                        && ui.preview.phase == Phase::Ready
                        && !ui.preview.busy
                        && !ui.voice.is_busy()
                        && !ui.speech.is_busy()
                        && ui.ptt_until.is_none();
                    match ui.voice_task.tick(
                        Instant::now(),
                        voice_ready,
                        ui.live.is_busy(),
                        ui.live.spoken_request(),
                        ui.live.joined_after_stop(),
                    ) {
                        VoiceTaskStep::None => {}
                        VoiceTaskStep::StopLive => {
                            ui.live.stop();
                            ui.preview.status = "Voice command accepted. Closing Live before dispatch.".into();
                        }
                        VoiceTaskStep::Submit(text) => {
                            if let Err(error) = ui.preview.submit(text) {
                                ui.preview.status = error;
                            }
                        }
                        VoiceTaskStep::Cancel => {
                            ui.live.stop();
                            if ui.preview.phase == Phase::Ready && !ui.preview.busy {
                                ui.preview.status = "Voice task cancelled; nothing submitted.".into();
                            }
                        }
                    }
                    let transcribing = ui.speech.phase == SpeechPhase::Transcribing;
                    ui.speech.poll();
                    let draft = if transcribing && ui.speech.phase == SpeechPhase::Recorded {
                        let draft = ui.speech.take_transcript();
                        ui.speech.stop();
                        ui.preview.status = if draft.is_some() {
                            "Local transcript ready. Review before Send."
                        } else {
                            "No speech heard. Record again."
                        }
                        .into();
                        draft
                    } else {
                        if ui.speech.phase == SpeechPhase::Faulted {
                            ui.preview.status = ui.speech.status.into();
                            ui.speech.stop();
                        }
                        None
                    };
                    if ui.voice.poll().is_some_and(|result| result.is_err()) && ui.preview.phase == Phase::Ready {
                        ui.preview.status = "System voice unavailable or playback failed.".into();
                    }
                    let ready = !ui.closing
                        && !ui.prompting
                        && ui.preview.phase == Phase::Ready
                        && !ui.preview.busy
                        && !ui.voice.is_busy()
                        && !ui.speech.is_busy()
                        && !ui.live.is_busy()
                        && ui.ptt_until.is_none();
                    if let Some(text) = ui.auto_voice.next(ready, ui.preview.reply_revision, &ui.preview.reply) {
                        if ui.voice.speak(AudioConsent::Approved, &text).is_err() {
                            ui.preview.status = "Automatic voice unavailable.".into();
                        }
                    }
                    let close = ui.closing
                        && !ui.prompting
                        && !ui.preview.is_open()
                        && !ui.voice.is_busy()
                        && !ui.speech.is_busy()
                        && !ui.live.is_busy();
                    (close, draft)
                });
                ptt_tick(hwnd);
                if let Some(text) = draft {
                    set_text(hwnd, REQUEST, &text);
                }
                if close {
                    // SAFETY: destroy only our own window after worker cleanup.
                    let _ = unsafe { DestroyWindow(hwnd) };
                } else {
                    render(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                disarm_ptt(hwnd, true);
                let close = UI.with_borrow_mut(|ui| {
                    ui.closing = true;
                    ui.voice.stop();
                    ui.speech.stop();
                    ui.voice_task.cancel();
                    ui.live.stop();
                    ui.preview.stop();
                    !ui.prompting
                        && !ui.preview.is_open()
                        && !ui.voice.is_busy()
                        && !ui.speech.is_busy()
                        && !ui.live.is_busy()
                });
                if close {
                    // SAFETY: no active worker remains.
                    let _ = unsafe { DestroyWindow(hwnd) };
                } else {
                    render(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                disarm_ptt(hwnd, true);
                let _ = HUD.with_borrow_mut(|hud| hud.update(None));
                let _ = GUIDE_OVERLAY.with_borrow_mut(|overlay| overlay.update(&[]));
                UI.with_borrow_mut(|ui| {
                    ui.voice.stop();
                    ui.speech.stop();
                    ui.voice_task.cancel();
                    ui.live.stop();
                    ui.preview.stop();
                });
                // SAFETY: our own timer and message loop.
                unsafe {
                    let _ = KillTimer(Some(hwnd), 1);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            // SAFETY: standard default window handling.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn child(
        parent: HWND,
        class: PCWSTR,
        title: PCWSTR,
        style: u32,
        id: i32,
        rect: [i32; 4],
    ) -> windows::core::Result<HWND> {
        // SAFETY: own child control with a valid class and parent.
        unsafe {
            let control = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                title,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                rect[0],
                rect[1],
                rect[2],
                rect[3],
                Some(parent),
                Some(HMENU(id as isize as *mut _)),
                None,
                None,
            )?;
            freefall_windows::win::ui::apply_font(control);
            Ok(control)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        python: Option<PathBuf>,
        capture: bool,
        cloud: Option<String>,
        vault: bool,
        private: bool,
        background: bool,
        guide: bool,
        drive: bool,
        mcp: bool,
    ) -> windows::core::Result<()> {
        let offline = python.is_some();
        let cloud_mode = cloud.is_some();
        UI.with_borrow_mut(|ui| {
            ui.offline_python = python;
            ui.capture = capture;
            ui.cloud = cloud;
            ui.vault = vault;
            ui.private = private;
            ui.background = background;
            ui.guide = guide;
            ui.drive = drive;
            ui.mcp = mcp;
        });
        if capture {
            // SAFETY: before creating any window, align capture coordinates
            // with the real display. The worker initializes its own COM apartment.
            unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
        }
        // SAFETY: plain Win32 controls and message loop on the owning thread.
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("FreefallNativePreview");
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
                if mcp && background {
                    w!("SaiVa AI — private MCP actions")
                } else if mcp {
                    w!("SaiVa AI — private MCP assistant")
                } else if drive {
                    w!("SaiVa AI — private Drive")
                } else if guide {
                    w!("SaiVa AI — visual Guide")
                } else if background {
                    w!("SaiVa AI — private background actions")
                } else if private && cloud_mode {
                    w!("SaiVa AI — private cloud sharing")
                } else if private {
                    w!("SaiVa AI — private application sharing")
                } else if capture && cloud_mode {
                    w!("SaiVa AI — cloud screen sharing")
                } else {
                    w!("SaiVa AI — native simulation")
                },
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                120,
                120,
                720,
                if background && vault { 910 } else { 730 },
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            child(
                hwnd,
                w!("STATIC"),
                if mcp && background {
                    w!("PRIVATE MCP ACTIONS — approved app only; Stop to revoke")
                } else if mcp {
                    w!("PRIVATE MCP — approved local client; Stop to revoke")
                } else if drive {
                    w!("PRIVATE DRIVE — selected foreground app only; Stop or Esc twice")
                } else if guide {
                    w!("GUIDE — read-only visual guidance; primary display shared")
                } else if background {
                    w!("PRIVATE BACKGROUND — approved UI Automation actions only")
                } else if private && cloud_mode {
                    w!("PRIVATE CLOUD — selected application only; Stop to end")
                } else if private {
                    w!("PRIVATE — selected application only; local offline brain")
                } else if cloud_mode && capture {
                    w!("CLOUD SCREEN SHARING — entire primary display; Stop to end")
                } else if cloud_mode {
                    w!("CLOUD TEST — typed requests and synthetic images only")
                } else if capture {
                    w!("REAL PRIMARY DISPLAY — local offline brain only; Stop to end sharing")
                } else if offline {
                    w!("OFFLINE BRAIN — synthetic frames, no real screen or audio")
                } else {
                    w!("SIMULATED ONLY — no screen, audio or external model")
                },
                0,
                201,
                [24, 18, 650, 24],
            )?;
            child(hwnd, w!("STATIC"), w!(""), 0, STATUS, [24, 50, 650, 38])?;
            if private {
                let picker = child(
                    hwnd,
                    w!("COMBOBOX"),
                    w!(""),
                    WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32,
                    APP_PICKER,
                    [360, 94, 310, 180],
                )?;
                let mut added = Vec::new();
                for app in private_apps::snapshot() {
                    let label: Vec<u16> = app.label().encode_utf16().chain(Some(0)).collect();
                    let index = SendMessageW(picker, CB_ADDSTRING, None, Some(LPARAM(label.as_ptr() as isize))).0;
                    if index != added.len() as isize {
                        // A failed insertion or unexpected order cannot be
                        // mapped safely to a process. Fail the picker closed.
                        added.clear();
                        break;
                    }
                    added.push(app);
                }
                UI.with_borrow_mut(|ui| {
                    ui.apps = added;
                    ui.preview.status = if ui.apps.is_empty() {
                        "No selectable app. Reopen after starting an application."
                    } else {
                        "Select a running application, then Start."
                    }
                    .into();
                });
            }
            child(
                hwnd,
                w!("BUTTON"),
                w!("Start session"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                START,
                [24, 94, 150, 34],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Stop session"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                STOP,
                [186, 94, 160, 34],
            )?;
            child(hwnd, w!("STATIC"), w!("Ask SaiVa AI"), 0, 202, [24, 148, 650, 22])?;
            child(
                hwnd,
                w!("EDIT"),
                w!(""),
                (WS_BORDER | WS_TABSTOP | WS_VSCROLL).0 | (ES_MULTILINE | ES_AUTOVSCROLL) as u32,
                REQUEST,
                [24, 176, 510, 62],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Send"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                SEND,
                [546, 176, 124, 38],
            )?;
            child(hwnd, w!("STATIC"), w!("Assistant response"), 0, 203, [24, 252, 650, 22])?;
            child(
                hwnd,
                w!("EDIT"),
                w!(""),
                (WS_BORDER | WS_TABSTOP | WS_VSCROLL).0 | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                REPLY,
                [24, 280, 646, 156],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Read response aloud"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                SPEAK,
                [24, 448, 200, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Stop voice"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                STOP_VOICE,
                [236, 448, 150, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Record speech"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                RECORD_SPEECH,
                [24, 490, 190, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Transcribe locally"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                TRANSCRIBE_SPEECH,
                [226, 490, 190, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Discard audio"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                DISCARD_SPEECH,
                [428, 490, 190, 32],
            )?;
            if guide {
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Clear marks"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    CLEAR_GUIDE,
                    [398, 448, 76, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Ink: Off"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    GUIDE_ANIMATION,
                    [482, 448, 86, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Color: White"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    GUIDE_COLOR,
                    [576, 448, 94, 32],
                )?;
            }
            child(
                hwnd,
                w!("BUTTON"),
                w!("Show companion"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                HUD_TOGGLE,
                [24, 532, 190, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Arm Ctrl+Alt+Space"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                ARM_PTT,
                [226, 532, 240, 32],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Auto voice: Off"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                AUTO_VOICE,
                [478, 532, 192, 32],
            )?;
            child(
                hwnd,
                w!("EDIT"),
                w!("No action awaiting approval."),
                (WS_BORDER | WS_VSCROLL).0 | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                CONFIRM_TEXT,
                [24, 580, 646, 48],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Approve action"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                CONFIRM_YES,
                [24, 632, 200, 34],
            )?;
            child(
                hwnd,
                w!("BUTTON"),
                w!("Reject action"),
                WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                CONFIRM_NO,
                [236, 632, 200, 34],
            )?;
            if background && vault {
                child(
                    hwnd,
                    w!("STATIC"),
                    w!("Live voice model (OpenAI Realtime)"),
                    0,
                    205,
                    [24, 674, 646, 20],
                )?;
                child(
                    hwnd,
                    w!("EDIT"),
                    w!("openai-realtime:gpt-realtime"),
                    (WS_BORDER | WS_TABSTOP).0,
                    LIVE_MODEL,
                    [24, 700, 646, 26],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Start Live voice"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    LIVE_START,
                    [24, 732, 150, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Speak task"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    LIVE_TASK_START,
                    [186, 732, 144, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Stop Live"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    LIVE_STOP,
                    [342, 732, 122, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Use spoken request"),
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    LIVE_STAGE,
                    [476, 732, 194, 32],
                )?;
                child(
                    hwnd,
                    w!("EDIT"),
                    w!(""),
                    (WS_BORDER | WS_VSCROLL).0 | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                    LIVE_TEXT,
                    [24, 772, 646, 80],
                )?;
            }
            render(hwnd);
            if SetTimer(Some(hwnd), 1, 150, None) == 0 {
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
                    UI.with_borrow_mut(|ui| {
                        ui.voice.stop();
                        ui.speech.stop();
                        ui.voice_task.cancel();
                        ui.live.stop();
                        ui.preview.stop();
                    });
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
}
