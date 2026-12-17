//! Windows desktop factory: wire the authenticated child to the native
//! backends on the worker thread. No GUI, permission prompt or input-posting
//! mode is implemented here. The caller must disclose the actual scope and
//! provider, and collect user approval before calling this function.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use freefall_client_core::fakes;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::Mode;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use crate::desktop_session::{CaptureDecision, DesktopSession};
use crate::desktop_worker::DesktopWorker;
use crate::owned_brain::OwnedBrain;
use crate::win;

const STARTUP_BUDGET: Duration = Duration::from_secs(20);

pub struct DesktopLaunch {
    pub python: PathBuf,
    pub port: u16,
    pub provider: String,
    /// Already resolved by the native picker, including PID and process
    /// creation time for Private mode. Never look up a different process
    /// by name after obtaining consent.
    pub scope: CaptureScope,
}

// Windows Runtime projections cache class factories across sessions. The
// last MTA thread leaving COM can unload the DLL behind a cached factory.
// Keep one MTA usage reference for this executable's process lifetime, not
// one per session. The OS reclaims it at process exit. Do not decrement it
// between sessions, while static factory caches can still be used.
// https://devblogs.microsoft.com/oldnewthing/20211105-00/?p=105878
static PROCESS_MTA: OnceLock<Result<(), String>> = OnceLock::new();

pub(crate) fn retain_process_mta() -> Result<(), String> {
    PROCESS_MTA
        .get_or_init(|| {
            // SAFETY: called after successful RoInitialize, outside DLL
            // initialization or process shutdown. Only one increment.
            unsafe { CoIncrementMTAUsage() }
                .map(|_process_lifetime_cookie| ())
                .map_err(|e| format!("process MTA: {e}"))
        })
        .clone()
}

pub(crate) struct Apartment;

impl Apartment {
    pub(crate) fn enter() -> Result<Self, String> {
        // SAFETY: initialize the Windows Runtime (and COM) on the worker,
        // before constructing any WGC, D3D or WIC object. Balanced in Drop.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|e| format!("WinRT: {e}"))?;
        let apartment = Self;
        // Keep the RAII guard live on the error path as well.
        retain_process_mta()?;
        Ok(apartment)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this guard is created and destroyed on the same thread,
        // after the session and all its COM-affine backends are destroyed.
        unsafe { RoUninitialize() };
    }
}

pub fn start(launch: DesktopLaunch, decision: CaptureDecision) -> Result<DesktopWorker, String> {
    if decision != CaptureDecision::Approved {
        return Err("screen sharing was not approved".into());
    }
    if launch.scope.display() != 1 {
        return Err("desktop capture currently supports display 1 only".into());
    }
    DesktopWorker::spawn_scoped(move |stop| {
        let cancelled = || stop.load(Ordering::Acquire);
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let owner = OwnedBrain::spawn(&launch.python, launch.port, &launch.provider)?;
        let transport = owner.into_transport(STARTUP_BUDGET, cancelled)?;
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let apartment = Apartment::enter()?;
        let backends = win::backends(launch.scope.binding())?;
        let monitor = win::monitor::Monitor::start()?;
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let session = DesktopSession::start(
            transport,
            backends,
            Mode::DryRun,
            launch.scope,
            decision,
            Box::new(move || monitor.drain()),
        )?;
        Ok((session, apartment))
    })
}

/// Actual primary-display capture for the local, fixed offline test brain.
/// Real input, accessibility actions and external model access are excluded
/// by construction: only the capture backend is replaced.
pub(crate) fn start_offline_capture(python: PathBuf, decision: CaptureDecision) -> Result<DesktopWorker, String> {
    start_offline_scope(python, CaptureScope::FullScreen { display: 1 }, decision)
}

pub(crate) fn start_offline_private(
    python: PathBuf,
    app: crate::private_apps::PrivateApp,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    if decision != CaptureDecision::Approved {
        return Err("private sharing was not approved".into());
    }
    start_offline_scope(python, app.scope()?, decision)
}

fn start_offline_scope(
    python: PathBuf,
    scope: CaptureScope,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    if decision != CaptureDecision::Approved {
        return Err("screen sharing was not approved".into());
    }
    if !python.is_absolute() || !python.is_file() {
        return Err("select a trusted absolute Python executable".into());
    }
    DesktopWorker::spawn_scoped(move |stop| {
        let cancelled = || stop.load(Ordering::Acquire);
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        drop(listener);
        trace_capture("launching owned brain");
        let owner = OwnedBrain::spawn_offline(&python, port)?;
        let transport = owner.into_transport(STARTUP_BUDGET, cancelled)?;
        trace_capture("authenticated brain connected");
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        trace_capture("initializing WinRT");
        let apartment = Apartment::enter()?;
        trace_capture("process MTA retained; initializing capture");
        let (mut backends, _) = fakes::backends(None);
        if let Some(binding) = scope.binding() {
            if win::probe::start_time(binding.pid) != Some(binding.start_time) {
                return Err("selected application exited; restart with fresh consent".into());
            }
            backends.probe = Box::new(win::probe::WinProbe);
        }
        backends.capture = Box::new(win::capture::WinCapture::new(scope.binding())?);
        trace_capture("installing stop hooks");
        let monitor = win::monitor::Monitor::start()?;
        trace_capture("opening desktop session");
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let session = DesktopSession::start(
            transport,
            backends,
            Mode::DryRun,
            scope,
            decision,
            Box::new(move || monitor.drain()),
        )?;
        trace_capture("session opened");
        Ok((session, apartment))
    })
}

/// Developer-stage cloud path. Only synthetic frames are possible here.
/// The caller must present the exact prepared disclosure and obtain approval.
/// Only the explicitly labeled synthetic GUI mode uses this path.
pub fn start_cloud_synthetic(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    start_cloud(python, provider, decision, None, false, false)
}

/// Explicitly approved real-primary-display mode; still DryRun with fake
/// input and accessibility. The native caller must disclose the full screen.
pub fn start_cloud_capture(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    start_cloud(python, provider, decision, None, true, false)
}

pub fn start_cloud_private(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    app: crate::private_apps::PrivateApp,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    if decision != CaptureDecision::Approved {
        return Err("private sharing was not approved".into());
    }
    start_cloud(python, provider, decision, Some(app.scope()?), true, false)
}

/// Explicitly approved private UI Automation mode. Raw pointer/keyboard events
/// are not enabled; the core's existing element validation and deny-by-default
/// confirmation policy remain in effect.
pub fn start_cloud_background(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    app: crate::private_apps::PrivateApp,
    capture: CaptureDecision,
    actions: CaptureDecision,
) -> Result<DesktopWorker, String> {
    if capture != CaptureDecision::Approved || actions != CaptureDecision::Approved {
        return Err("both private sharing and background actions require approval".into());
    }
    start_cloud_mode(
        python,
        provider,
        capture,
        Some(app.scope()?),
        true,
        false,
        Mode::Background,
    )
}

fn start_cloud(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    decision: CaptureDecision,
    private_scope: Option<CaptureScope>,
    capture: bool,
    launch_only: bool,
) -> Result<DesktopWorker, String> {
    start_cloud_mode(
        python,
        provider,
        decision,
        private_scope,
        capture,
        launch_only,
        Mode::DryRun,
    )
}

/// Read-only visual guidance for the primary display.
pub fn start_cloud_guide(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    decision: CaptureDecision,
) -> Result<DesktopWorker, String> {
    start_cloud_mode(python, provider, decision, None, true, false, Mode::Guide)
}

pub fn start_cloud_drive(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    app: crate::private_apps::PrivateApp,
    capture: CaptureDecision,
    actions: CaptureDecision,
) -> Result<DesktopWorker, String> {
    if capture != CaptureDecision::Approved || actions != CaptureDecision::Approved {
        return Err("private Drive needs separate capture and action approvals".into());
    }
    start_cloud_mode(python, provider, capture, Some(app.scope()?), true, false, Mode::Drive)
}

struct ElementOnlyInput;

impl freefall_client_core::backend::Input for ElementOnlyInput {
    fn name(&self) -> &'static str {
        "win32-uia-only"
    }

    fn post(
        &mut self,
        _events: &[freefall_client_core::plan::PlannedEvent],
        _mode: Mode,
        _target: Option<freefall_client_core::privacy::TargetBinding>,
    ) -> Result<&'static str, String> {
        Err("raw input is disabled in private background preview".into())
    }
}

fn start_cloud_mode(
    python: PathBuf,
    provider: crate::desktop_provider::PreparedProvider,
    decision: CaptureDecision,
    private_scope: Option<CaptureScope>,
    capture: bool,
    launch_only: bool,
    mode: Mode,
) -> Result<DesktopWorker, String> {
    if mode == Mode::Guide && (!capture || private_scope.is_some()) {
        return Err("guide requires full-display capture and no action mode".into());
    }
    if matches!(mode, Mode::Background | Mode::Drive)
        && (!capture || private_scope.as_ref().and_then(CaptureScope::binding).is_none())
    {
        return Err("acting mode requires real private capture".into());
    }
    if decision != CaptureDecision::Approved {
        return Err("cloud sharing was not approved".into());
    }
    if !python.is_absolute() || !python.is_file() {
        return Err("select a trusted absolute Python executable".into());
    }
    DesktopWorker::spawn_scoped(move |stop| {
        let cancelled = || stop.load(Ordering::Acquire);
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        drop(listener);
        let scope = private_scope.unwrap_or(CaptureScope::FullScreen { display: 1 });
        let private_app = match &scope {
            CaptureScope::Private { name, .. } => Some(name.as_str()),
            _ => None,
        };
        let owner = OwnedBrain::spawn_cloud(&python, port, &provider, launch_only, private_app, mode)?;
        let transport = owner.into_transport(STARTUP_BUDGET, cancelled)?;
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let apartment = if capture { Some(Apartment::enter()?) } else { None };
        let (mut backends, _) = fakes::backends(None);
        let monitor: freefall_client_core::session::UserMonitor = if capture {
            if let Some(binding) = scope.binding() {
                if win::probe::start_time(binding.pid) != Some(binding.start_time) {
                    return Err("selected application exited; restart with fresh consent".into());
                }
                backends.probe = Box::new(win::probe::WinProbe);
            }
            backends.capture = Box::new(win::capture::WinCapture::primary_only(scope.binding())?);
            if matches!(mode, Mode::Background | Mode::Drive) {
                backends.ax = Box::new(if mode == Mode::Drive {
                    win::ax::WinAx::new_for_drive()?
                } else {
                    win::ax::WinAx::new()?
                });
                backends.input = if mode == Mode::Drive {
                    Box::new(win::input::PrivateDriveInput::new(
                        scope.binding().ok_or("private target required")?,
                    ))
                } else {
                    Box::new(ElementOnlyInput)
                };
            }
            let monitor = win::monitor::Monitor::start()?;
            Box::new(move || monitor.drain())
        } else {
            Box::new(Vec::new)
        };
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let session = match mode {
            Mode::Background => DesktopSession::start_background(
                transport,
                backends,
                scope,
                decision,
                CaptureDecision::Approved,
                monitor,
            )?,
            Mode::Drive => {
                DesktopSession::start_drive(transport, backends, scope, decision, CaptureDecision::Approved, monitor)?
            }
            _ => DesktopSession::start(transport, backends, mode, scope, decision, monitor)?,
        };
        Ok((session, apartment))
    })
}

fn trace_capture(stage: &str) {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() == Ok("1") {
        eprintln!("offline capture: {stage}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(display: u32) -> DesktopLaunch {
        DesktopLaunch {
            python: PathBuf::from("not-a-real-python.exe"),
            port: 8765,
            provider: "fake:demo".into(),
            scope: CaptureScope::FullScreen { display },
        }
    }

    #[test]
    fn cloud_child_authenticates_without_provider_request() {
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        use crate::desktop_provider::PreparedProvider;
        assert!(
            start_cloud_synthetic(
                PathBuf::from(&python),
                PreparedProvider::test_selection(),
                CaptureDecision::Denied,
            )
            .is_err()
        );
        let mut worker = start_cloud(
            PathBuf::from(python),
            PreparedProvider::test_selection(),
            CaptureDecision::Approved,
            None,
            false,
            true,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            let update = worker.try_update().expect("authenticated cloud child");
            if update.is_some_and(|u| u.frame_available) {
                break;
            }
            assert!(worker.try_finish().is_none(), "cloud worker closed before first frame");
            assert!(std::time::Instant::now() < deadline, "cloud startup timeout");
            std::thread::sleep(Duration::from_millis(20));
        }
        // No text submission: this real child test must never call a vendor.
        worker.request_stop();
        loop {
            if let Some(result) = worker.try_finish() {
                result.unwrap();
                break;
            }
            assert!(std::time::Instant::now() < deadline, "cloud stop timeout");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn cloud_real_capture_launch_only_restarts() {
        if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
            return;
        }
        let python = PathBuf::from(std::env::var("FREEFALL_PYTHON").expect("CI Python path"));
        use crate::desktop_provider::PreparedProvider;
        assert!(
            start_cloud_capture(
                python.clone(),
                PreparedProvider::test_selection(),
                CaptureDecision::Denied,
            )
            .is_err()
        );
        for round in 1..=2 {
            // The child rejects all text requests, regardless of what the
            // client sends. The real screen stays inside local IPC.
            let mut worker = start_cloud(
                python.clone(),
                PreparedProvider::test_selection(),
                CaptureDecision::Approved,
                None,
                true,
                true,
            )
            .unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(35);
            loop {
                let update = worker.try_update().expect("authenticated real capture child");
                if update.is_some_and(|u| u.frame_available) {
                    break;
                }
                assert!(
                    worker.try_finish().is_none(),
                    "cloud capture worker closed before first frame"
                );
                assert!(std::time::Instant::now() < deadline, "cloud capture startup timeout");
                std::thread::sleep(Duration::from_millis(20));
            }
            worker.request_stop();
            loop {
                if let Some(result) = worker.try_finish() {
                    result.unwrap();
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "cloud capture stop timeout");
                std::thread::sleep(Duration::from_millis(20));
            }
            eprintln!("cloud real capture: local launch-only session {round} closed");
        }
    }

    #[test]
    fn cloud_private_launch_only_stops_on_target_exit() {
        if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
            return;
        }
        use crate::desktop_provider::PreparedProvider;
        use std::io::{BufRead, BufReader};
        use std::process::{Child, Command, Stdio};

        struct Fixture(Child);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let python = PathBuf::from(std::env::var("FREEFALL_PYTHON").expect("CI Python path"));
        let fixture_path = std::env::var("FREEFALL_FIXTURE").expect("CI fixture path");
        let mut fixture = Fixture(
            Command::new(fixture_path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let pid = fixture.0.id();
        let stdout = fixture.0.stdout.take().unwrap();
        let (ready, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let line = BufReader::new(stdout).lines().next();
            let _ = ready.send(line);
        });
        assert!(
            receive
                .recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .unwrap()
                .starts_with("ready pid=")
        );
        let app = crate::private_apps::snapshot()
            .into_iter()
            .find(|app| app.pid() == pid)
            .expect("fixture in private picker");
        let mut worker = start_cloud(
            python,
            PreparedProvider::test_selection(),
            CaptureDecision::Approved,
            Some(app.scope().unwrap()),
            true,
            true,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(35);
        // Observe two frame intervals before exit, allowing the server to
        // validate metadata and empty AX events for repeated frames.
        let mut ready_since = None;
        loop {
            let update = worker.try_update().expect("private cloud child");
            if update.is_some_and(|u| u.frame_available) {
                ready_since.get_or_insert_with(std::time::Instant::now);
            }
            assert!(
                worker.try_finish().is_none(),
                "private cloud session closed prematurely"
            );
            if ready_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "private cloud readiness timeout");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(fixture);
        loop {
            if let Some(result) = worker.try_finish() {
                assert!(result.is_err(), "target exit must fault the session");
                break;
            }
            let _ = worker.try_update();
            assert!(
                std::time::Instant::now() < deadline,
                "private cloud target exit timeout"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(app.scope().is_err());
        eprintln!("private cloud: metadata accepted; target exit stopped launch-only session");
    }

    #[test]
    fn rejected_scope_never_starts_a_worker_or_child() {
        assert!(matches!(
            start_offline_capture(PathBuf::from("not-a-real-python.exe"), CaptureDecision::Denied),
            Err(e) if e == "screen sharing was not approved"
        ));
        assert!(matches!(
            start(launch(1), CaptureDecision::Denied),
            Err(e) if e == "screen sharing was not approved"
        ));
        assert!(matches!(
            start(launch(2), CaptureDecision::Approved),
            Err(e) if e == "desktop capture currently supports display 1 only"
        ));
    }
}
