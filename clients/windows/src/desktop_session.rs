//! Owner-thread session lifecycle for the Windows desktop.
//!
//! This is deliberately a read-only controller foundation. The eventual GUI
//! must verify the owned brain peer and collect a real user capture decision
//! before constructing OS backends or connecting. No UI or authentication
//! mechanism is implemented here. Backends need not be Send (COM affinity);
//! construct and use this controller on its dedicated worker thread.

use std::time::{Duration, Instant};

use freefall_client_core::backend::Backends;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, CommandResult, Mode};
use freefall_client_core::session::UserMonitor;
use freefall_client_core::transport::Transport;
use freefall_client_core::{Client, ClientConfig};

use crate::CLIENT_NAME;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const FRAME_INTERVAL: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureDecision {
    Denied,
    Approved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopState {
    Connected,
    Stopped,
    Faulted,
}

#[derive(Debug)]
pub struct DesktopUpdate {
    pub state: DesktopState,
    pub frame_available: bool,
    pub event: Option<BrainEvent>,
    pub results: Vec<CommandResult>,
}

pub struct DesktopSession<T: Transport> {
    client: Option<Client<T>>,
    state: DesktopState,
    last_capture: Option<Instant>,
    frame_available: bool,
}

impl<T: Transport> DesktopSession<T> {
    /// Open a session over a transport whose peer the caller already verified.
    /// No capture or input is performed during construction. The caller must
    /// have presented the actual sharing disclosure to the user first.
    pub fn start(
        transport: T,
        backends: Backends,
        mode: Mode,
        scope: CaptureScope,
        decision: CaptureDecision,
        monitor: UserMonitor,
    ) -> Result<Self, String> {
        if !matches!(mode, Mode::DryRun | Mode::Guide) {
            return Err("desktop acting modes require explicit private action consent".into());
        }
        Self::start_inner(transport, backends, mode, scope, decision, monitor)
    }

    /// Separate approval for acting in exactly one process. Never Drive.
    #[cfg(any(windows, test))]
    pub(crate) fn start_background(
        transport: T,
        backends: Backends,
        scope: CaptureScope,
        capture: CaptureDecision,
        actions: CaptureDecision,
        monitor: UserMonitor,
    ) -> Result<Self, String> {
        if actions != CaptureDecision::Approved || scope.binding().is_none() {
            return Err("private background actions require explicit approval and a bound target".into());
        }
        Self::start_inner(transport, backends, Mode::Background, scope, capture, monitor)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn start_drive(
        transport: T,
        backends: Backends,
        scope: CaptureScope,
        capture: CaptureDecision,
        actions: CaptureDecision,
        monitor: UserMonitor,
    ) -> Result<Self, String> {
        if actions != CaptureDecision::Approved || scope.binding().is_none() {
            return Err("private Drive requires independent action consent and a bound target".into());
        }
        Self::start_inner(transport, backends, Mode::Drive, scope, capture, monitor)
    }

    fn start_inner(
        transport: T,
        backends: Backends,
        mode: Mode,
        scope: CaptureScope,
        decision: CaptureDecision,
        monitor: UserMonitor,
    ) -> Result<Self, String> {
        if decision != CaptureDecision::Approved {
            return Err("screen sharing was not approved".into());
        }
        let mut cfg = ClientConfig::new(CLIENT_NAME);
        cfg.mode = mode;
        cfg.drive_consent = mode == Mode::Drive;
        cfg.scope = scope;
        let mut client = Client::new(cfg, transport, backends);
        if mode == Mode::Guide {
            client.enable_guide_marks()?;
        }
        if matches!(mode, Mode::Background | Mode::Drive) {
            client.enable_interactive_confirm()?;
        }
        client.set_user_monitor(monitor);
        client.start(HANDSHAKE_TIMEOUT)?;
        Ok(Self {
            client: Some(client),
            state: DesktopState::Connected,
            last_capture: None,
            frame_available: false,
        })
    }

    pub fn answer_confirmation(&mut self, id: &str, approved: bool) -> Result<(), String> {
        if self.state != DesktopState::Connected {
            return Err("session is not connected".into());
        }
        self.client
            .as_mut()
            .ok_or("no session")?
            .answer_confirmation(id, approved)
    }

    pub fn state(&self) -> DesktopState {
        self.state
    }

    /// No request before a first frame or after permanent stop/fault.
    pub fn submit_text(&mut self, text: &str) -> Result<(), String> {
        if text.trim().is_empty() {
            return Err("enter a non-empty request".into());
        }
        if !self.frame_available || self.state != DesktopState::Connected {
            return Err("an active session with a frame is required".into());
        }
        let result = self.client.as_mut().ok_or("no session")?.send_text(text);
        if let Err(error) = result {
            self.fault();
            return Err(error);
        }
        Ok(())
    }

    /// Poll the input monitor, refresh the allowed scope, and handle one
    /// brain message. Call on the backend owner thread, not the GUI thread.
    /// Capture or transport loss closes the session; never widen the scope.
    pub fn tick(&mut self) -> Result<DesktopUpdate, String> {
        if self.state != DesktopState::Connected {
            return Err("session is not connected".into());
        }
        let result = self.advance();
        match result {
            Ok(mut update) => {
                if update.state == DesktopState::Stopped {
                    self.stop()?;
                    update.frame_available = false;
                }
                Ok(update)
            }
            Err(error) => {
                self.fault();
                Err(error)
            }
        }
    }

    fn advance(&mut self) -> Result<DesktopUpdate, String> {
        let client = self.client.as_mut().ok_or("no session")?;
        client.poll_user()?;
        let mut event = None;
        if !client.stopped() {
            if self.last_capture.is_none_or(|last| last.elapsed() >= FRAME_INTERVAL) {
                self.frame_available = client.capture_once()?;
                self.last_capture = Some(Instant::now());
                if !self.frame_available {
                    return Err("selected capture scope no longer available".into());
                }
            }
            event = client.pump(POLL_INTERVAL)?;
            client.poll_user()?;
        }
        // The GUI consumes each update; do not keep unbounded histories on a
        // long-running worker. Do not log the model's text or captured data.
        let results = std::mem::take(&mut client.results);
        client.said.clear();
        client.labels.clear();
        client.log.clear();
        Ok(DesktopUpdate {
            state: if client.stopped() {
                DesktopState::Stopped
            } else {
                self.state
            },
            frame_available: self.frame_available,
            event,
            results,
        })
    }

    /// Locally close first, release input, then notify the brain best-effort.
    /// Taking the client also closes its connection on every return path.
    pub fn stop(&mut self) -> Result<(), String> {
        if self.state != DesktopState::Connected {
            return Ok(());
        }
        self.state = DesktopState::Stopped;
        self.frame_available = false;
        if let Some(mut client) = self.client.take() {
            client.stop()?;
        }
        Ok(())
    }

    fn fault(&mut self) {
        let _ = self.stop();
        self.state = DesktopState::Faulted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::fakes;
    use freefall_client_core::media;
    use freefall_client_core::protocol::{SessionCreated, encode, ev};
    use freefall_client_core::safety::{UserEvent, UserEventKind};
    use freefall_client_core::transport::{Incoming, MemTransport, mem_pair};

    const T: Duration = Duration::from_millis(200);

    fn open(monitor: UserMonitor) -> (DesktopSession<MemTransport>, MemTransport, fakes::FakeHandles) {
        let (transport, mut brain) = mem_pair();
        let (backends, handles) = fakes::backends(None);
        let created = SessionCreated {
            session: "test".into(),
            brain: "fake".into(),
            provider: None,
            decider: None,
        };
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("test"), 0.0, 1, &created))
            .unwrap();
        let session = DesktopSession::start(
            transport,
            backends,
            Mode::DryRun,
            CaptureScope::FullScreen { display: 1 },
            CaptureDecision::Approved,
            monitor,
        )
        .unwrap();
        assert!(matches!(brain.recv(T).unwrap(), Some(Incoming::Text(_))));
        (session, brain, handles)
    }

    #[test]
    fn denied_sharing_and_acting_modes_never_open_a_session() {
        for (mode, decision) in [
            (Mode::DryRun, CaptureDecision::Denied),
            (Mode::Background, CaptureDecision::Approved),
            (Mode::Drive, CaptureDecision::Approved),
        ] {
            let (transport, mut brain) = mem_pair();
            let (backends, handles) = fakes::backends(None);
            assert!(
                DesktopSession::start(
                    transport,
                    backends,
                    mode,
                    CaptureScope::FullScreen { display: 1 },
                    decision,
                    Box::new(Vec::new),
                )
                .is_err()
            );
            assert_eq!(*handles.grabs.borrow(), 0);
            assert_eq!(brain.recv(T).unwrap(), Some(Incoming::Closed));
        }
    }

    #[test]
    fn background_requires_both_approvals_and_private_binding() {
        let target = freefall_client_core::runner::FAKE_TARGET;
        let private = CaptureScope::Private {
            display: 1,
            binding: target,
            name: "fixture.exe".into(),
        };
        for (scope, capture, actions) in [
            (private.clone(), CaptureDecision::Denied, CaptureDecision::Approved),
            (private, CaptureDecision::Approved, CaptureDecision::Denied),
            (
                CaptureScope::FullScreen { display: 1 },
                CaptureDecision::Approved,
                CaptureDecision::Approved,
            ),
        ] {
            let (transport, mut brain) = mem_pair();
            let (backends, handles) = fakes::backends(Some(target));
            assert!(
                DesktopSession::start_background(transport, backends, scope, capture, actions, Box::new(Vec::new))
                    .is_err()
            );
            assert_eq!(*handles.grabs.borrow(), 0);
            assert!(handles.posted.borrow().is_empty());
            assert_eq!(brain.recv(T).unwrap(), Some(Incoming::Closed));
        }
    }

    #[test]
    fn private_drive_denies_missing_scope_or_approval() {
        let target = freefall_client_core::runner::FAKE_TARGET;
        let private = CaptureScope::Private {
            display: 1,
            binding: target,
            name: "fixture.exe".into(),
        };
        for (scope, capture, actions) in [
            (private.clone(), CaptureDecision::Denied, CaptureDecision::Approved),
            (private, CaptureDecision::Approved, CaptureDecision::Denied),
            (
                CaptureScope::FullScreen { display: 1 },
                CaptureDecision::Approved,
                CaptureDecision::Approved,
            ),
        ] {
            let (transport, mut brain) = mem_pair();
            let (backends, handles) = fakes::backends(Some(target));
            assert!(
                DesktopSession::start_drive(transport, backends, scope, capture, actions, Box::new(Vec::new)).is_err()
            );
            assert_eq!(*handles.grabs.borrow(), 0);
            assert!(handles.posted.borrow().is_empty());
            assert_eq!(brain.recv(T).unwrap(), Some(Incoming::Closed));
        }
    }

    #[test]
    fn first_frame_precedes_requests_and_stop_closes_transport() {
        let (mut session, mut brain, handles) = open(Box::new(Vec::new));
        assert_eq!(*handles.grabs.borrow(), 0);
        assert!(session.submit_text("before capture").is_err());
        assert!(session.tick().unwrap().frame_available);
        let Some(Incoming::Binary(frame)) = brain.recv(T).unwrap() else {
            panic!("expected a frame");
        };
        assert_eq!(media::decode(&frame).unwrap().0, media::MediaKind::ScreenFrame);
        assert!(matches!(brain.recv(T).unwrap(), Some(Incoming::Text(_))));
        session.submit_text("show me").unwrap();
        assert!(matches!(brain.recv(T).unwrap(), Some(Incoming::Text(_))));
        session.stop().unwrap();
        assert_eq!(session.state(), DesktopState::Stopped);
        assert!(matches!(brain.recv(T).unwrap(), Some(Incoming::Text(_))));
        assert_eq!(brain.recv(T).unwrap(), Some(Incoming::Closed));
        assert!(session.submit_text("after stop").is_err());
        assert!(session.tick().is_err());
        assert!(handles.posted.borrow().is_empty());
        assert_eq!(*handles.grabs.borrow(), 1);
    }

    #[test]
    fn escape_before_first_frame_prevents_capture() {
        let mut events = vec![
            UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t: 1.0,
            },
            UserEvent {
                kind: UserEventKind::KeyDown { escape: true },
                tag: 0,
                t: 1.1,
            },
        ];
        let (mut session, _brain, handles) = open(Box::new(move || std::mem::take(&mut events)));
        assert_eq!(session.tick().unwrap().state, DesktopState::Stopped);
        assert_eq!(*handles.grabs.borrow(), 0);
    }

    #[test]
    fn disconnected_peer_faults_and_closes() {
        let (mut session, brain, _) = open(Box::new(Vec::new));
        drop(brain);
        assert!(session.tick().is_err());
        assert_eq!(session.state(), DesktopState::Faulted);
        assert!(session.submit_text("no peer").is_err());
    }
}
