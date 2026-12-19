//! Nonblocking bridge for the future GUI. The session factory runs on the
//! backend owner thread, so COM-affine backends never cross threads.
//! No native UI, capture permissions or peer authentication are provided here.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use freefall_client_core::transport::Transport;

use crate::desktop_session::{DesktopSession, DesktopState, DesktopUpdate};

const REQUEST_CAPACITY: usize = 8;
const UPDATE_CAPACITY: usize = 32;
const MAX_TEXT_BYTES: usize = 16_384;
const UI_LEASE: Duration = Duration::from_secs(5);

// Monotonic lease: an expired lease cannot be revived by late UI polling.
struct UiLease {
    last_poll: Mutex<Instant>,
    timeout: Duration,
}

impl UiLease {
    fn new(timeout: Duration) -> Self {
        Self {
            last_poll: Mutex::new(Instant::now()),
            timeout,
        }
    }

    fn check(&self, renew: bool) -> Result<(), String> {
        let mut last = self.last_poll.lock().map_err(|_| "desktop UI lease unavailable")?;
        let now = Instant::now();
        if now.duration_since(*last) >= self.timeout {
            return Err("desktop UI heartbeat expired".into());
        }
        if renew {
            *last = now;
        }
        Ok(())
    }
}

pub struct DesktopWorker {
    requests: SyncSender<String>,
    confirmations: SyncSender<(String, bool)>,
    updates: Receiver<DesktopUpdate>,
    stopping: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
    lease: Arc<UiLease>,
}

impl DesktopWorker {
    /// Factory must obtain the already approved scope and verify the peer.
    /// It builds and returns the session on this thread, not the GUI thread.
    pub fn spawn<T, F>(factory: F) -> Result<Self, String>
    where
        T: Transport + 'static,
        F: FnOnce() -> Result<DesktopSession<T>, String> + Send + 'static,
    {
        Self::spawn_scoped(move |_| factory().map(|session| (session, ())))
    }

    /// Create thread-affine resources on the worker. The lifetime guard is
    /// dropped only after the session and all its backends are destroyed.
    pub(crate) fn spawn_scoped<T, F, G>(factory: F) -> Result<Self, String>
    where
        T: Transport + 'static,
        F: FnOnce(&AtomicBool) -> Result<(DesktopSession<T>, G), String> + Send + 'static,
        G: 'static,
    {
        Self::spawn_with_lease(factory, UI_LEASE)
    }

    fn spawn_with_lease<T, F, G>(factory: F, timeout: Duration) -> Result<Self, String>
    where
        T: Transport + 'static,
        F: FnOnce(&AtomicBool) -> Result<(DesktopSession<T>, G), String> + Send + 'static,
        G: 'static,
    {
        let (requests, input) = mpsc::sync_channel(REQUEST_CAPACITY);
        let (confirmations, decisions) = mpsc::sync_channel(1);
        let (output, updates) = mpsc::sync_channel(UPDATE_CAPACITY);
        let stopping = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let stop_flag = stopping.clone();
        let ready_flag = ready.clone();
        let lease = Arc::new(UiLease::new(timeout));
        let worker_lease = lease.clone();
        let thread = thread::Builder::new()
            .name("freefall-desktop".into())
            .spawn(move || {
                let result = (|| {
                    if stop_flag.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    worker_lease.check(false)?;
                    let (session, guard) = factory(&stop_flag)?;
                    // Declared after the guard so unwinding also releases
                    // the session's thread-affine resources before COM.
                    let mut session = session;
                    let outcome = run(
                        &mut session,
                        &input,
                        &decisions,
                        &output,
                        &stop_flag,
                        &ready_flag,
                        &worker_lease,
                    );
                    ready_flag.store(false, Ordering::Release);
                    let cleanup = session.stop();
                    drop(session);
                    drop(guard);
                    outcome.and(cleanup)
                })();
                ready_flag.store(false, Ordering::Release);
                stop_flag.store(true, Ordering::Release);
                result
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            requests,
            confirmations,
            updates,
            stopping,
            ready,
            thread: Some(thread),
            lease,
        })
    }

    /// The GUI must show backpressure rather than retrying requests blindly.
    pub fn submit_text(&self, text: String) -> Result<(), String> {
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Err("request is empty or too large".into());
        }
        if self.stopping.load(Ordering::Acquire) || !self.ready.load(Ordering::Acquire) {
            return Err("session not ready".into());
        }
        self.lease.check(false)?;
        self.requests.try_send(text).map_err(|e| match e {
            TrySendError::Full(_) => "request queue full".into(),
            TrySendError::Disconnected(_) => "session closed".into(),
        })
    }

    /// Polling is the UI heartbeat, even when there are no events. A stopped
    /// worker never restarts; callers must open a fresh, approved session.
    pub fn answer_confirmation(&self, id: String, approved: bool) -> Result<(), String> {
        if self.stopping.load(Ordering::Acquire) || !self.ready.load(Ordering::Acquire) {
            return Err("session not ready".into());
        }
        self.lease.check(false)?;
        self.confirmations
            .try_send((id, approved))
            .map_err(|_| "confirmation unavailable".into())
    }

    pub fn try_update(&self) -> Result<Option<DesktopUpdate>, String> {
        if !self.stopping.load(Ordering::Acquire) {
            self.lease.check(true)?;
        }
        match self.updates.try_recv() {
            Ok(update) => Ok(Some(update)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("worker closed; collect terminal result".into()),
        }
    }

    /// Independent of a full request queue. Does not block the GUI.
    pub fn request_stop(&self) {
        self.stopping.store(true, Ordering::Release);
        self.ready.store(false, Ordering::Release);
    }

    /// Poll until finished, then collect the outcome exactly once.
    pub fn try_finish(&mut self) -> Option<Result<(), String>> {
        if !self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return None;
        }
        let thread = self.thread.take()?;
        Some(thread.join().unwrap_or_else(|_| Err("desktop worker panicked".into())))
    }
}

impl Drop for DesktopWorker {
    fn drop(&mut self) {
        self.request_stop();
    }
}

fn run<T: Transport>(
    session: &mut DesktopSession<T>,
    input: &Receiver<String>,
    decisions: &Receiver<(String, bool)>,
    output: &SyncSender<DesktopUpdate>,
    stopping: &AtomicBool,
    ready: &AtomicBool,
    lease: &UiLease,
) -> Result<(), String> {
    let mut had_frame = false;
    while !stopping.load(Ordering::Acquire) {
        lease.check(false)?;
        let update = session.tick()?;
        let available = update.frame_available;
        let connected = update.state == DesktopState::Connected;
        if !connected || available != had_frame || update.event.is_some() || !update.results.is_empty() {
            // Events are not silently dropped. If the UI stalls, stop sharing.
            output.try_send(update).map_err(|e| match e {
                TrySendError::Full(_) => "desktop update queue full".to_string(),
                TrySendError::Disconnected(_) => "desktop receiver closed".to_string(),
            })?;
        }
        had_frame = available;
        if !connected || stopping.load(Ordering::Acquire) {
            break;
        }
        lease.check(false)?;
        ready.store(available, Ordering::Release);
        if available {
            if let Ok((id, approved)) = decisions.try_recv() {
                if !stopping.load(Ordering::Acquire) {
                    session.answer_confirmation(&id, approved)?;
                }
            }
            match input.try_recv() {
                Ok(text) if !stopping.load(Ordering::Acquire) => {
                    lease.check(false)?;
                    session.submit_text(&text)?;
                }
                Ok(_) | Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::fakes;
    use freefall_client_core::privacy::CaptureScope;
    use freefall_client_core::protocol::{Mode, SessionCreated, encode, ev};
    use freefall_client_core::transport::{Incoming, MemTransport, mem_pair};

    use crate::desktop_session::CaptureDecision;

    fn worker() -> (DesktopWorker, MemTransport) {
        let (transport, mut brain) = mem_pair();
        let created = SessionCreated {
            session: "worker-test".into(),
            brain: "fake".into(),
            provider: None,
            decider: None,
        };
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("worker-test"), 0.0, 1, &created))
            .unwrap();
        let worker = DesktopWorker::spawn(move || {
            let (backends, _) = fakes::backends(None);
            DesktopSession::start(
                transport,
                backends,
                Mode::DryRun,
                CaptureScope::FullScreen { display: 1 },
                CaptureDecision::Approved,
                Box::new(Vec::new),
            )
        })
        .unwrap();
        (worker, brain)
    }

    fn finish(worker: &mut DesktopWorker) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(result) = worker.try_finish() {
                return result;
            }
            assert!(Instant::now() < deadline, "worker failed to stop");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn worker_reports_frame_and_stops_without_blocking_gui() {
        let (mut worker, mut brain) = worker();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(update) = worker.try_update().unwrap() {
                assert!(update.frame_available);
                break;
            }
            assert!(Instant::now() < deadline, "no frame update");
            thread::sleep(Duration::from_millis(5));
        }
        worker.request_stop();
        assert!(worker.submit_text("after stop".into()).is_err());
        finish(&mut worker).unwrap();
        while !matches!(brain.recv(Duration::from_millis(200)).unwrap(), Some(Incoming::Closed)) {
            assert!(Instant::now() < deadline, "transport did not close");
        }
        assert!(worker.try_finish().is_none());
    }

    #[test]
    fn scoped_resources_are_destroyed_on_the_worker() {
        struct Guard(std::sync::mpsc::Sender<std::thread::ThreadId>);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = self.0.send(thread::current().id());
            }
        }
        let (transport, mut brain) = mem_pair();
        let created = SessionCreated {
            session: "scoped-test".into(),
            brain: "fake".into(),
            provider: None,
            decider: None,
        };
        brain
            .send_text(encode(ev::SESSION_CREATED, Some("scoped-test"), 0.0, 1, &created))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let mut worker = DesktopWorker::spawn_scoped(move |_| {
            let guard = Guard(tx);
            started_tx.send(thread::current().id()).unwrap();
            let (backends, _) = fakes::backends(None);
            let session = DesktopSession::start(
                transport,
                backends,
                Mode::DryRun,
                CaptureScope::FullScreen { display: 1 },
                CaptureDecision::Approved,
                Box::new(Vec::new),
            )?;
            Ok((session, guard))
        })
        .unwrap();
        let owner = started_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        worker.request_stop();
        finish(&mut worker).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), owner);
        assert_ne!(owner, thread::current().id());
        while !matches!(brain.recv(Duration::from_millis(200)).unwrap(), Some(Incoming::Closed)) {
            // The fake brain gets the session create and, optionally, a frame.
        }
    }

    #[test]
    fn factory_failure_is_reported_once() {
        let mut worker = DesktopWorker::spawn::<MemTransport, _>(|| Err("no verified brain".into())).unwrap();
        assert_eq!(finish(&mut worker).unwrap_err(), "no verified brain");
        assert!(worker.try_finish().is_none());
        assert!(worker.submit_text("request".into()).is_err());
    }

    #[test]
    fn expired_lease_cannot_be_renewed() {
        let lease = UiLease::new(Duration::from_secs(5));
        assert!(lease.check(true).is_ok());
        *lease.last_poll.lock().unwrap() = Instant::now() - Duration::from_secs(6);
        assert_eq!(lease.check(true).unwrap_err(), "desktop UI heartbeat expired");
        assert!(lease.check(false).is_err());
    }

    #[test]
    fn abandoned_ui_terminates_worker_even_without_pending_events() {
        let (mut worker, mut brain) = worker();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if worker
                .try_update()
                .unwrap()
                .is_some_and(|update| update.frame_available)
            {
                break;
            }
            assert!(Instant::now() < deadline, "no initial frame");
            thread::sleep(Duration::from_millis(5));
        }
        // Simulate a stalled GUI without a five-second wall-clock delay.
        *worker.lease.last_poll.lock().unwrap() = Instant::now() - Duration::from_secs(6);
        assert_eq!(finish(&mut worker).unwrap_err(), "desktop UI heartbeat expired");
        assert!(worker.submit_text("late request".into()).is_err());
        while !matches!(brain.recv(Duration::from_millis(200)).unwrap(), Some(Incoming::Closed)) {
            assert!(Instant::now() < deadline, "transport did not close");
        }
    }

    #[test]
    fn disconnected_brain_faults_the_worker() {
        let (mut worker, brain) = worker();
        drop(brain);
        assert!(finish(&mut worker).is_err());
    }
}
