//! OS-independent simulation for the native desktop preview.
//! Never instantiate real OS backends or an external brain here.

use std::time::Duration;

use freefall_client_core::fakes;
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::protocol::{BrainEvent, Envelope, Mode, Say, SessionCreated, TaskUpdated, encode, ev};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};

use crate::desktop_session::{CaptureDecision, DesktopSession, DesktopState};
use crate::desktop_worker::DesktopWorker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Ready,
    Stopping,
    Faulted,
}

pub struct Preview {
    worker: Option<DesktopWorker>,
    pub phase: Phase,
    pub busy: bool,
    pub status: String,
    pub reply: String,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            worker: None,
            phase: Phase::Idle,
            busy: false,
            status: "Start a simulated session.".into(),
            reply: String::new(),
        }
    }
}

fn peer(mut transport: MemTransport) {
    let mut established = false;
    let mut id = 0u64;
    loop {
        match transport.recv(Duration::from_millis(200)) {
            Ok(Some(Incoming::Text(raw))) => {
                let Ok(envelope) = serde_json::from_str::<Envelope>(&raw) else {
                    break;
                };
                match envelope.kind.as_str() {
                    ev::SESSION_CREATE if !established => {
                        established = true;
                        id += 1;
                        let created = SessionCreated {
                            session: "native-preview".into(),
                            brain: "simulated".into(),
                            provider: Some("simulated".into()),
                            decider: None,
                        };
                        if transport
                            .send_text(encode(ev::SESSION_CREATED, Some("native-preview"), 0.0, id, &created))
                            .is_err()
                        {
                            break;
                        }
                    }
                    ev::INPUT_TEXT_APPEND if established => {
                        id += 1;
                        let say = Say {
                            text: "Simulation received your request. No screen was read and no action was executed."
                                .into(),
                        };
                        if transport
                            .send_text(encode(ev::SAY, Some("native-preview"), 0.0, id, &say))
                            .is_err()
                        {
                            break;
                        }
                        id += 1;
                        let task = TaskUpdated {
                            task_id: serde_json::json!(id),
                            state: "done".into(),
                            title: "Simulated request".into(),
                        };
                        if transport
                            .send_text(encode(ev::TASK_UPDATED, Some("native-preview"), 0.0, id, &task))
                            .is_err()
                        {
                            break;
                        }
                    }
                    ev::INPUT_NACK => break,
                    _ => {}
                }
            }
            Ok(Some(Incoming::Closed)) | Err(_) => break,
            _ => {}
        }
    }
}

impl Preview {
    pub fn start(&mut self, acknowledged: bool) -> Result<(), String> {
        if !acknowledged {
            return Err("acknowledge the simulation first".into());
        }
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let (transport, brain) = mem_pair();
        std::thread::Builder::new()
            .name("freefall-native-preview-peer".into())
            .spawn(move || peer(brain))
            .map_err(|_| "could not start simulated peer")?;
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
        })?;
        self.worker = Some(worker);
        self.phase = Phase::Starting;
        self.busy = false;
        self.status = "Opening simulated session.".into();
        self.reply.clear();
        Ok(())
    }

    pub fn submit(&mut self, text: String) -> Result<(), String> {
        if self.phase != Phase::Ready || self.busy {
            return Err("wait until the session is ready".into());
        }
        self.worker.as_ref().ok_or("no session")?.submit_text(text)?;
        self.busy = true;
        self.status = "Waiting for simulated response.".into();
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.request_stop();
            self.phase = Phase::Stopping;
            self.busy = false;
            self.status = "Closing simulated session.".into();
        }
    }

    pub fn is_open(&self) -> bool {
        self.worker.is_some()
    }

    pub fn poll(&mut self) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        for _ in 0..32 {
            let Ok(Some(update)) = worker.try_update() else {
                break;
            };
            if update.state == DesktopState::Stopped {
                self.phase = Phase::Stopping;
                self.busy = false;
            }
            if self.phase == Phase::Stopping {
                continue;
            }
            if self.phase == Phase::Starting && update.frame_available {
                self.phase = Phase::Ready;
                self.status = "Simulated session ready.".into();
            }
            match update.event {
                Some(BrainEvent::Say(say)) => self.reply = say.text.chars().take(4096).collect(),
                Some(BrainEvent::TaskUpdated(task)) if task.state == "done" => {
                    self.busy = false;
                    self.status = "Simulated request completed.".into();
                }
                _ => {}
            }
        }
        if let Some(result) = worker.try_finish() {
            self.worker = None;
            self.busy = false;
            if result.is_ok() {
                self.phase = Phase::Idle;
                self.status = "Session closed.".into();
            } else {
                self.phase = Phase::Faulted;
                self.status = "Simulation stopped with an error. Start a new session.".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Instant;

    fn until(p: &mut Preview, predicate: impl Fn(&Preview) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            p.poll();
            if predicate(p) {
                return;
            }
            assert!(Instant::now() < deadline, "preview failed: {}", p.status);
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn acknowledgment_request_and_repeated_sessions() {
        let mut p = Preview::default();
        assert!(p.start(false).is_err());
        assert!(!p.is_open());
        for _ in 0..2 {
            p.start(true).unwrap();
            assert!(p.start(true).is_err());
            until(&mut p, |p| p.phase == Phase::Ready);
            let deadline = Instant::now() + Duration::from_secs(3);
            while p.submit("test request".into()).is_err() {
                p.poll();
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            assert!(p.submit("another request".into()).is_err());
            until(&mut p, |p| !p.busy);
            assert!(p.reply.contains("No screen was read"));
            p.stop();
            assert!(p.submit("after stop".into()).is_err());
            until(&mut p, |p| !p.is_open());
            assert_eq!(p.phase, Phase::Idle);
        }
    }

    #[test]
    fn stop_during_startup_closes_session() {
        let mut p = Preview::default();
        p.start(true).unwrap();
        p.stop();
        until(&mut p, |p| !p.is_open());
        assert_eq!(p.phase, Phase::Idle);
    }
}
