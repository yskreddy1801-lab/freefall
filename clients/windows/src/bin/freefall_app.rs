//! One native launch/settings window for the staged SaiVa AI application.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-app runs on Windows only");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    if let Err(error) = app::run() {
        eprintln!("SaiVa AI launcher: {error}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod app {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};

    use freefall_windows::app_launcher::{LaunchMode, MODES};
    use freefall_windows::app_settings::{self, Preferences};
    use freefall_windows::desktop_provider::PreparedProvider;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBN_SELCHANGE, CBS_DROPDOWNLIST,
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GetDlgItem, GetMessageW,
        GetWindowTextLengthW, GetWindowTextW, HMENU, IDC_ARROW, IsDialogMessageW, KillTimer, LoadCursorW, MSG,
        PostQuitMessage, RegisterClassW, SW_SHOW, SendMessageW, SetTimer, ShowWindow, TranslateMessage,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION,
        WS_CHILD, WS_MINIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        IDI_APPLICATION, LoadIconW, RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SetForegroundWindow, WM_APP,
        WM_LBUTTONUP, WM_RBUTTONUP,
    };
    use windows::core::{PCWSTR, w};

    const MODE: i32 = 101;
    const PYTHON: i32 = 102;
    const PROVIDER: i32 = 103;
    const START: i32 = 104;
    const STATUS: i32 = 105;
    const MODE_HELP: i32 = 106;
    const CHECK_SETUP: i32 = 107;
    const CREDENTIALS: i32 = 108;
    const SAVE_SETTINGS: i32 = 109;
    const RESET_SETTINGS: i32 = 110;
    const TRAY: i32 = 111;
    const TRAY_MESSAGE: u32 = WM_APP + 1;

    #[derive(Default)]
    struct State {
        child: Option<Child>,
        bin: PathBuf,
        tray: bool,
        taskbar_created: u32,
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
    }

    fn set_text(hwnd: HWND, id: i32, value: &str) {
        // SAFETY: only controls belonging to this window.
        if let Ok(control) = unsafe { GetDlgItem(Some(hwnd), id) } {
            freefall_windows::win::ui::update_text(control, value);
        }
    }

    fn text(hwnd: HWND, id: i32) -> Result<String, String> {
        // SAFETY: synchronous reads into a bounded writable buffer.
        unsafe {
            let control = GetDlgItem(Some(hwnd), id).map_err(|_| "field unavailable")?;
            let len = GetWindowTextLengthW(control);
            if !(0..=32767).contains(&len) {
                return Err("field too long".into());
            }
            let mut wide = vec![0u16; len as usize + 1];
            let copied = GetWindowTextW(control, &mut wide);
            String::from_utf16(&wide[..copied.max(0) as usize]).map_err(|_| "invalid field text".into())
        }
    }

    fn selection(hwnd: HWND) -> Result<LaunchMode, String> {
        // SAFETY: owned dropdown; CB_GETCURSEL has no pointer argument.
        let index = unsafe {
            let combo = GetDlgItem(Some(hwnd), MODE).map_err(|_| "mode picker unavailable")?;
            SendMessageW(combo, CB_GETCURSEL, None, None).0
        };
        MODES
            .get(index as usize)
            .map(|(mode, _)| *mode)
            .ok_or("select a mode".into())
    }

    fn render(hwnd: HWND) {
        let busy = STATE.with_borrow(|s| s.child.is_some());
        let mode = selection(hwnd).ok();
        if let Some(mode) = mode {
            set_text(hwnd, MODE_HELP, mode.description());
        }
        for (id, enabled) in [
            (MODE, !busy),
            (TRAY, !busy),
            (SAVE_SETTINGS, !busy),
            (RESET_SETTINGS, !busy),
            (START, !busy && mode.is_some()),
            (CHECK_SETUP, !busy && mode.is_some()),
            (CREDENTIALS, !busy && mode.is_some_and(LaunchMode::cloud)),
            (PYTHON, !busy && mode.is_some_and(LaunchMode::needs_python)),
            (PROVIDER, !busy && mode.is_some_and(LaunchMode::cloud)),
        ] {
            // SAFETY: our own child controls.
            if let Ok(control) = unsafe { GetDlgItem(Some(hwnd), id) } {
                let _ = unsafe { EnableWindow(control, enabled) };
            }
        }
    }

    fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        }
    }

    fn hide_to_tray(hwnd: HWND) -> Result<(), String> {
        if STATE.with_borrow(|s| s.child.is_some() || s.tray) {
            return Err("Close the assistant before hiding the launcher.".into());
        }
        let mut data = tray_data(hwnd);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY_MESSAGE;
        // SAFETY: shared stock icon, owned launcher HWND and initialized notification data.
        unsafe {
            data.hIcon = LoadIconW(None, IDI_APPLICATION).map_err(|_| "tray icon unavailable")?;
            for (slot, code) in data.szTip.iter_mut().zip("SaiVa AI — click to restore".encode_utf16()) {
                *slot = code;
            }
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return Err("Windows notification area unavailable.".into());
            }
            STATE.with_borrow_mut(|s| s.tray = true);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(())
    }

    fn remove_tray(hwnd: HWND) {
        if STATE.with_borrow_mut(|s| std::mem::take(&mut s.tray)) {
            // SAFETY: delete only the notification icon associated with our HWND.
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd)) };
        }
    }

    fn restore_from_tray(hwnd: HWND) {
        remove_tray(hwnd);
        // SAFETY: restore the owned launcher; never start a session.
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    fn save_settings(hwnd: HWND) -> Result<(), String> {
        let mode = selection(hwnd)?;
        let model = text(hwnd, PROVIDER)?;
        let preferences = Preferences::new(mode, model.trim())?;
        let path = app_settings::path().ok_or("settings directory unavailable")?;
        app_settings::save(&path, &preferences)?;
        set_text(
            hwnd,
            STATUS,
            "Saved mode and model only. Capture, actions and audio always require fresh approval.",
        );
        Ok(())
    }

    fn restore_settings(hwnd: HWND, preferences: &Preferences) {
        if let Some(index) = MODES.iter().position(|(mode, _)| *mode == preferences.mode) {
            // SAFETY: owned combo box, index from fixed catalog.
            unsafe {
                if let Ok(combo) = GetDlgItem(Some(hwnd), MODE) {
                    SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(index)), None);
                }
            }
        }
        set_text(hwnd, PROVIDER, &preferences.provider);
        render(hwnd);
    }

    fn reset_settings(hwnd: HWND) -> Result<(), String> {
        let path = app_settings::path().ok_or("settings directory unavailable")?;
        let preferences = Preferences::default();
        app_settings::save(&path, &preferences)?;
        restore_settings(hwnd, &preferences);
        set_text(
            hwnd,
            STATUS,
            "Settings reset. Existing Windows credentials were not changed.",
        );
        Ok(())
    }

    fn check_setup(hwnd: HWND) -> Result<(), String> {
        let mode = selection(hwnd)?;
        let python = PathBuf::from(text(hwnd, PYTHON)?);
        let provider = if mode.cloud() {
            text(hwnd, PROVIDER)?
        } else {
            String::new()
        };
        let plan = mode.plan(Some(&python), provider.trim())?;
        let bin = STATE.with_borrow(|s| s.bin.clone());
        if !bin.join(plan.binary).is_file() {
            return Err("Installed application component is missing.".into());
        }
        if mode.cloud() {
            // Only the exact approved Generic Credential; no network calls.
            let _credential = if mode.realtime() {
                PreparedProvider::from_live_windows_vault(provider.trim())?
            } else {
                PreparedProvider::from_windows_vault(provider.trim())?
            };
            set_text(
                hwnd,
                STATUS,
                "Local setup passed. Model access and billing are checked only during an approved session.",
            );
        } else {
            set_text(
                hwnd,
                STATUS,
                "Local launch configuration passed. No device or provider was opened.",
            );
        }
        Ok(())
    }

    fn open_credentials() -> Result<(), String> {
        let root = std::env::var_os("SystemRoot").ok_or("Windows system directory unavailable")?;
        let executable = PathBuf::from(root).join("System32").join("control.exe");
        if !executable.is_absolute() || !executable.is_file() {
            return Err("Windows Credential Manager unavailable".into());
        }
        Command::new(executable)
            .args(["/name", "Microsoft.CredentialManager"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "Could not open Windows Credential Manager")?;
        Ok(())
    }

    fn launch(hwnd: HWND) -> Result<(), String> {
        if STATE.with_borrow(|s| s.child.is_some()) {
            return Err("close the current assistant window first".into());
        }
        let mode = selection(hwnd)?;
        let python = PathBuf::from(text(hwnd, PYTHON)?);
        let provider = if mode.cloud() {
            text(hwnd, PROVIDER)?
        } else {
            String::new()
        };
        let plan = mode.plan(Some(&python), provider.trim())?;
        let bin = STATE.with_borrow(|s| s.bin.clone());
        let executable = bin.join(plan.binary);
        if !executable.is_file() {
            return Err("installed application component is missing".into());
        }
        let child = Command::new(executable)
            .args(plan.args)
            .current_dir(&bin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "could not open selected assistant mode")?;
        STATE.with_borrow_mut(|s| s.child = Some(child));
        set_text(
            hwnd,
            STATUS,
            "Assistant opened. Approve only the scope you need in its window. Close it to switch modes.",
        );
        render(hwnd);
        Ok(())
    }

    extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if STATE.with_borrow(|s| s.taskbar_created != 0 && s.taskbar_created == msg) {
            if STATE.with_borrow(|s| s.tray) {
                restore_from_tray(hwnd);
            }
            return LRESULT(0);
        }
        match msg {
            TRAY_MESSAGE if matches!(lp.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
                restore_from_tray(hwnd);
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == TRAY && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                if let Err(error) = hide_to_tray(hwnd) {
                    set_text(hwnd, STATUS, &error);
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == SAVE_SETTINGS && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                if let Err(error) = save_settings(hwnd) {
                    set_text(hwnd, STATUS, &error);
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == RESET_SETTINGS && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                if let Err(error) = reset_settings(hwnd) {
                    set_text(hwnd, STATUS, &error);
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == CHECK_SETUP && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                if let Err(error) = check_setup(hwnd) {
                    set_text(hwnd, STATUS, &error);
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == CREDENTIALS && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                match open_credentials() {
                    Ok(()) => set_text(
                        hwnd,
                        STATUS,
                        "Add a Generic Credential under Windows Credentials, then Check setup.",
                    ),
                    Err(error) => set_text(hwnd, STATUS, &error),
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == START && ((wp.0 >> 16) & 0xffff) as u32 == BN_CLICKED => {
                if let Err(error) = launch(hwnd) {
                    set_text(hwnd, STATUS, &error);
                }
                LRESULT(0)
            }
            WM_COMMAND if (wp.0 & 0xffff) as i32 == MODE && ((wp.0 >> 16) & 0xffff) as u32 == CBN_SELCHANGE => {
                render(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                let finished = STATE.with_borrow_mut(|s| {
                    let child = s.child.as_mut()?;
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            s.child = None;
                            Some(if status.success() {
                                "Assistant closed."
                            } else {
                                "Assistant exited with an error."
                            })
                        }
                        Ok(None) | Err(_) => None,
                    }
                });
                if let Some(status) = finished {
                    set_text(hwnd, STATUS, status);
                    render(hwnd);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if STATE.with_borrow(|s| s.child.is_some()) {
                    set_text(
                        hwnd,
                        STATUS,
                        "Close the active assistant first so its media and input workers can stop.",
                    );
                } else {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                remove_tray(hwnd);
                unsafe {
                    let _ = KillTimer(Some(hwnd), 1);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            // SAFETY: standard Win32 window procedure.
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn child(
        hwnd: HWND,
        class: PCWSTR,
        title: PCWSTR,
        id: i32,
        style: u32,
        rect: [i32; 4],
    ) -> windows::core::Result<HWND> {
        // SAFETY: child window on our UI thread, no custom pointer payload.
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
                Some(hwnd),
                Some(HMENU(id as isize as *mut _)),
                None,
                None,
            )?;
            freefall_windows::win::ui::apply_font(control);
            Ok(control)
        }
    }

    pub fn run() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bin = exe
            .parent()
            .ok_or("installed binary directory unavailable")?
            .to_path_buf();
        let bundled = bin
            .parent()
            .ok_or("installed directory unavailable")?
            .join("brain")
            .join("python")
            .join("python.exe");
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let python = match args.as_slice() {
            [] => bundled,
            [flag, value] if flag == "--python" => PathBuf::from(value),
            _ => return Err("usage: freefall-app [--python ABSOLUTE_PYTHON]".into()),
        };
        STATE.with_borrow_mut(|s| s.bin = bin);
        // SAFETY: native controls and message loop on their owner thread.
        unsafe {
            let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
            STATE.with_borrow_mut(|s| s.taskbar_created = taskbar_created);
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let class = w!("FreefallApplicationLauncher");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
                hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("SaiVa AI for Windows"),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                100,
                100,
                720,
                560,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())?;
            let controls = || -> windows::core::Result<()> {
                child(
                    hwnd,
                    w!("STATIC"),
                    w!("SaiVa AI  |  Desktop assistant"),
                    201,
                    0,
                    [24, 20, 650, 24],
                )?;
                let combo = child(
                    hwnd,
                    w!("COMBOBOX"),
                    w!(""),
                    MODE,
                    WS_TABSTOP.0 | CBS_DROPDOWNLIST as u32,
                    [24, 52, 650, 240],
                )?;
                for (_, label) in MODES {
                    let wide: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
                    let index = SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(wide.as_ptr() as isize))).0;
                    if index < 0 {
                        return Err(windows::core::Error::from_thread());
                    }
                }
                SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), None);
                child(hwnd, w!("STATIC"), w!(""), MODE_HELP, 0, [24, 88, 650, 42])?;
                child(
                    hwnd,
                    w!("STATIC"),
                    w!("Python executable (bundled MSI or trusted local Python)"),
                    202,
                    0,
                    [24, 138, 650, 24],
                )?;
                child(
                    hwnd,
                    w!("EDIT"),
                    w!(""),
                    PYTHON,
                    (WS_BORDER | WS_TABSTOP).0 | ES_AUTOHSCROLL as u32,
                    [24, 165, 650, 30],
                )?;
                child(
                    hwnd,
                    w!("STATIC"),
                    w!("Provider: openai / openrouter / anthropic / gemini / ollama / openai-realtime : MODEL"),
                    203,
                    0,
                    [24, 213, 650, 24],
                )?;
                child(
                    hwnd,
                    w!("EDIT"),
                    w!(""),
                    PROVIDER,
                    (WS_BORDER | WS_TABSTOP).0 | ES_AUTOHSCROLL as u32,
                    [24, 240, 650, 30],
                )?;
                child(
                    hwnd,
                    w!("STATIC"),
                    w!(
                        "Use Generic Credential Freefall/desktop/provider/VENDOR (Ollama needs no key). Never paste an API key here."
                    ),
                    204,
                    0,
                    [24, 282, 650, 44],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Open assistant"),
                    START,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [24, 342, 200, 38],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Check setup"),
                    CHECK_SETUP,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [236, 342, 190, 38],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Credential Manager"),
                    CREDENTIALS,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [438, 342, 236, 38],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Save settings"),
                    SAVE_SETTINGS,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [24, 395, 200, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Reset settings"),
                    RESET_SETTINGS,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [236, 395, 190, 32],
                )?;
                child(
                    hwnd,
                    w!("BUTTON"),
                    w!("Hide to tray"),
                    TRAY,
                    WS_TABSTOP.0 | BS_PUSHBUTTON as u32,
                    [438, 395, 236, 32],
                )?;
                child(
                    hwnd,
                    w!("STATIC"),
                    w!("No devices, capture or network opened."),
                    STATUS,
                    0,
                    [24, 440, 650, 44],
                )?;
                Ok(())
            };
            controls().map_err(|e| e.to_string())?;
            if python.is_file() {
                set_text(hwnd, PYTHON, &python.to_string_lossy());
            }
            if let Some(preferences) = app_settings::path().and_then(|path| app_settings::load(&path).ok()) {
                restore_settings(hwnd, &preferences);
            }
            render(hwnd);
            if SetTimer(Some(hwnd), 1, 150, None) == 0 {
                let _ = DestroyWindow(hwnd);
                return Err("launcher timer unavailable".into());
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
            let mut msg = MSG::default();
            loop {
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    -1 => return Err("launcher message loop failed".into()),
                    0 => break,
                    _ => {
                        if !IsDialogMessageW(hwnd, &msg).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
