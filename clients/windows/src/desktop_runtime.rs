//! Windows desktop factory: wire the authenticated child to the native
//! backends on the worker thread. No GUI, permission prompt or input-posting
//! mode is implemented here. The caller must disclose the actual scope and
//! provider, and collect user approval before calling this function.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use freefall_client_core::fakes;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::Mode;
use windows::Win32::System::Com::CoUninitialize;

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

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, String> {
        win::init()?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this guard is created and destroyed on the same thread,
        // after the session and all its COM-affine backends are destroyed.
        unsafe { CoUninitialize() };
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
pub(crate) fn start_offline_capture(
    python: PathBuf,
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
        let owner = OwnedBrain::spawn_offline(&python, port)?;
        let transport = owner.into_transport(STARTUP_BUDGET, cancelled)?;
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let apartment = Apartment::enter()?;
        let (mut backends, _) = fakes::backends(None);
        backends.capture = Box::new(win::capture::WinCapture::new(None)?);
        let monitor = win::monitor::Monitor::start()?;
        if cancelled() {
            return Err("desktop startup cancelled".into());
        }
        let session = DesktopSession::start(
            transport,
            backends,
            Mode::DryRun,
            CaptureScope::FullScreen { display: 1 },
            decision,
            Box::new(move || monitor.drain()),
        )?;
        Ok((session, apartment))
    })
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
