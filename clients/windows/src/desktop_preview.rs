//! OS-independent simulation for the native desktop preview.
//! Default uses synthetic backends. An explicitly approved Windows offline
//! capture test replaces only the capture backend, with no remote provider.

use std::time::{Duration, Instant};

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
    offline: bool,
    cloud: bool,
    cloud_capture: bool,
    cloud_private: bool,
    guide: bool,
    guide_marks: Vec<(freefall_client_core::guide::Mark, Option<Instant>)>,
    pub phase: Phase,
    pub busy: bool,
    pub status: String,
    pub reply: String,
    pub reply_revision: u64,
    confirmation: Option<(String, String, Instant)>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            worker: None,
            offline: false,
            cloud: false,
            cloud_capture: false,
            cloud_private: false,
            guide: false,
            guide_marks: Vec::new(),
            phase: Phase::Idle,
            busy: false,
            status: "Start a simulated session.".into(),
            reply: String::new(),
            reply_revision: 0,
            confirmation: None,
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
                            text: format!(
                                "Simulation received your request. No screen was read and no action was executed. Response {id}."
                            ),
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
        self.install(worker, false);
        Ok(())
    }

    /// A real authenticated Python brain, using only fixed fake model and
    /// synthetic OS backends. This is not permission to capture the screen.
    #[cfg(windows)]
    pub fn start_offline(&mut self, python: std::path::PathBuf, acknowledged: bool) -> Result<(), String> {
        if !acknowledged || self.worker.is_some() {
            return Err("acknowledge the offline test and close any existing session".into());
        }
        if !python.is_absolute() || !python.is_file() {
            return Err("select a trusted absolute Python executable".into());
        }
        let worker = DesktopWorker::spawn_scoped(move |stop| {
            // A port collision is safe: peer ownership is verified before
            // sending the credential, and failure never falls back.
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            drop(listener);
            let owner = crate::owned_brain::OwnedBrain::spawn_offline(&python, port)?;
            let transport = owner.into_transport(Duration::from_secs(20), || {
                stop.load(std::sync::atomic::Ordering::Acquire)
            })?;
            let (backends, _) = fakes::backends(None);
            let session = DesktopSession::start(
                transport,
                backends,
                Mode::DryRun,
                CaptureScope::FullScreen { display: 1 },
                CaptureDecision::Approved,
                Box::new(Vec::new),
            )?;
            Ok((session, ()))
        })?;
        self.install(worker, true);
        Ok(())
    }

    /// Explicit primary-display consent; never inferred from simulation consent.
    #[cfg(windows)]
    pub fn start_offline_capture(
        &mut self,
        python: std::path::PathBuf,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_offline_capture(python, decision)?;
        self.install(worker, true);
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_offline_private(
        &mut self,
        python: std::path::PathBuf,
        app: crate::private_apps::PrivateApp,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_offline_private(python, app, decision)?;
        self.install(worker, true);
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_synthetic(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_synthetic(python, provider, decision)?;
        self.install(worker, true);
        self.cloud = true;
        self.status = "Opening authenticated cloud test brain.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_capture(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_capture(python, provider, decision)?;
        self.install(worker, true);
        self.cloud = true;
        self.cloud_capture = true;
        self.status = "Opening approved cloud screen-sharing session.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_private(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        app: crate::private_apps::PrivateApp,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_private(python, provider, app, decision)?;
        self.install(worker, true);
        self.cloud = true;
        self.cloud_private = true;
        self.status = "Opening approved private cloud session.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_background(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        app: crate::private_apps::PrivateApp,
        capture: CaptureDecision,
        actions: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_background(python, provider, app, capture, actions)?;
        self.install(worker, true);
        self.cloud = true;
        self.cloud_private = true;
        self.status = "Opening approved private background UI Automation session.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_drive(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        app: crate::private_apps::PrivateApp,
        capture: CaptureDecision,
        actions: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_drive(python, provider, app, capture, actions)?;
        self.install(worker, true);
        self.cloud = true;
        self.cloud_private = true;
        self.status = "Opening approved private Drive session.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start_cloud_guide(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        decision: CaptureDecision,
    ) -> Result<(), String> {
        if self.worker.is_some() {
            return Err("close the current session first".into());
        }
        let worker = crate::desktop_runtime::start_cloud_guide(python, provider, decision)?;
        self.install(worker, true);
        self.cloud = true;
        self.cloud_capture = true;
        self.guide = true;
        self.status = "Opening read-only Guide session.".into();
        Ok(())
    }

    pub fn guide_marks(&self) -> Vec<freefall_client_core::guide::Mark> {
        if self.phase != Phase::Ready || !self.guide {
            return Vec::new();
        }
        let now = Instant::now();
        self.guide_marks
            .iter()
            .filter(|(_, expires)| expires.is_none_or(|expires| now < expires))
            .map(|(mark, _)| mark.clone())
            .collect()
    }

    fn push_guide_mark(
        marks: &mut Vec<(freefall_client_core::guide::Mark, Option<Instant>)>,
        mark: freefall_client_core::guide::Mark,
        now: Instant,
    ) {
        use freefall_client_core::guide::Mark;
        marks.retain(|(_, expires)| expires.is_none_or(|expires| expires > now));
        if let Mark::Erase(id) = &mark {
            marks.retain(|(old, _)| !matches!(old, Mark::Named { id: old_id, .. } if old_id == id));
            return;
        }
        marks.retain(|(old, _)| match (&mark, old) {
            (Mark::Named { id, .. }, Mark::Named { id: old_id, .. }) => id != old_id,
            _ => old != &mark,
        });
        if marks.len() >= 8 {
            // Never displace an explicitly retained drawing to show a
            // transient path. If all slots are retained, refuse the new one.
            let Some(index) = marks.iter().position(|(_, expires)| expires.is_some()) else {
                return;
            };
            marks.remove(index);
        }
        let expires = if matches!(&mark, Mark::Named { keep: true, .. }) {
            None
        } else {
            Some(now + Duration::from_secs(5))
        };
        marks.push((mark, expires));
    }

    pub fn clear_guide(&mut self) {
        self.guide_marks.clear();
    }

    fn install(&mut self, worker: DesktopWorker, offline: bool) {
        self.worker = Some(worker);
        self.offline = offline;
        self.cloud = false;
        self.cloud_capture = false;
        self.cloud_private = false;
        self.guide = false;
        self.guide_marks.clear();
        self.confirmation = None;
        self.phase = Phase::Starting;
        self.busy = false;
        self.status = if offline {
            "Opening authenticated offline brain."
        } else {
            "Opening simulated session."
        }
        .into();
        self.reply.clear();
    }

    pub fn confirmation(&self) -> Option<&str> {
        self.confirmation
            .as_ref()
            .filter(|(_, _, deadline)| Instant::now() < *deadline)
            .map(|(_, summary, _)| summary.as_str())
    }

    pub fn answer_confirmation(&mut self, approved: bool) -> Result<(), String> {
        let (id, _, deadline) = self.confirmation.take().ok_or("no pending confirmation")?;
        self.worker
            .as_ref()
            .ok_or("no session")?
            .answer_confirmation(id, approved && Instant::now() < deadline)
    }

    pub fn submit(&mut self, text: String) -> Result<(), String> {
        if self.phase != Phase::Ready || self.busy {
            return Err("wait until the session is ready".into());
        }
        self.worker.as_ref().ok_or("no session")?.submit_text(text)?;
        self.busy = true;
        self.reply.clear();
        self.guide_marks.clear();
        self.status = if self.cloud {
            "Waiting for cloud response."
        } else if self.offline {
            "Waiting for offline brain."
        } else {
            "Waiting for simulated response."
        }
        .into();
        Ok(())
    }

    pub fn stop(&mut self) {
        self.guide_marks.clear();
        self.confirmation = None;
        if let Some(worker) = &self.worker {
            worker.request_stop();
            self.phase = Phase::Stopping;
            self.busy = false;
            self.status = if self.cloud {
                "Closing cloud session."
            } else if self.offline {
                "Closing offline session."
            } else {
                "Closing simulated session."
            }
            .into();
        }
    }

    pub fn is_open(&self) -> bool {
        self.worker.is_some()
    }

    pub fn poll(&mut self) {
        if self
            .confirmation
            .as_ref()
            .is_some_and(|(_, _, deadline)| Instant::now() >= *deadline)
        {
            self.confirmation = None;
        }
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
                self.status = if self.cloud_private {
                    "Private cloud ready. Selected application only."
                } else if self.cloud_capture {
                    "Cloud capture ready. Primary display is shared."
                } else if self.cloud {
                    "Cloud test ready. Only synthetic images are used."
                } else if self.offline {
                    "Offline brain ready."
                } else {
                    "Simulated session ready."
                }
                .into();
            }
            if self.guide {
                for result in &update.results {
                    if !result.ok {
                        continue;
                    }
                    if let Some(observed) = &result.observed {
                        if observed["guide_clear"].as_bool() == Some(true) {
                            self.guide_marks.clear();
                        } else if let Ok(rect) =
                            serde_json::from_value::<freefall_client_core::guide::Mark>(observed["guide_mark"].clone())
                        {
                            Self::push_guide_mark(&mut self.guide_marks, rect, Instant::now());
                        }
                    }
                }
            }
            match update.event {
                Some(BrainEvent::ConfirmRequest(r))
                    if self.cloud_private && r.countdown_s.is_finite() && r.countdown_s > 0.0 =>
                {
                    if self.confirmation.is_none() {
                        self.confirmation = Some((
                            r.confirm_id,
                            r.summary,
                            Instant::now() + Duration::from_secs_f64(r.countdown_s.min(50.0)),
                        ));
                    }
                }
                Some(BrainEvent::Say(say)) => {
                    self.reply = say.text.chars().take(4096).collect();
                    self.reply_revision = self.reply_revision.wrapping_add(1);
                }
                Some(BrainEvent::TaskUpdated(task)) if task.state == "done" && self.confirmation.is_none() => {
                    self.busy = false;
                    self.status = if self.cloud {
                        "Cloud request completed."
                    } else if self.offline {
                        "Offline request completed."
                    } else {
                        "Simulated request completed."
                    }
                    .into();
                }
                Some(BrainEvent::Error(_)) if self.offline => {
                    worker.request_stop();
                    self.phase = Phase::Stopping;
                    self.busy = false;
                    self.status = if self.cloud {
                        "Cloud brain reported an error; closing."
                    } else {
                        "Offline brain reported an error; closing."
                    }
                    .into();
                }
                _ => {}
            }
        }
        if let Some(result) = worker.try_finish() {
            self.worker = None;
            self.confirmation = None;
            self.guide_marks.clear();
            self.busy = false;
            if result.is_ok() {
                self.phase = Phase::Idle;
                self.status = "Session closed.".into();
            } else {
                self.phase = Phase::Faulted;
                self.status = "Session stopped with an error. Start a new session.".into();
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

    #[cfg(windows)]
    #[test]
    fn actual_owned_python_with_synthetic_frames() {
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let mut p = Preview::default();
        assert!(p.start_offline(python.clone().into(), false).is_err());
        p.start_offline(python.into(), true).unwrap();
        let deadline = Instant::now() + Duration::from_secs(35);
        while p.phase == Phase::Starting {
            p.poll();
            assert!(Instant::now() < deadline, "offline startup: {}", p.status);
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(p.phase, Phase::Ready, "{}", p.status);
        while p.submit("zoom in".into()).is_err() {
            p.poll();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(20));
        }
        while p.busy {
            p.poll();
            assert!(Instant::now() < deadline, "offline request: {}", p.status);
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(p.status, "Offline request completed.");
        p.stop();
        until(&mut p, |p| !p.is_open());
        assert_eq!(p.phase, Phase::Idle);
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

#[cfg(test)]
mod guide_mark_tests {
    use super::*;
    use freefall_client_core::guide::Mark;

    #[test]
    fn named_guide_marks_replace_erase_and_respect_retained_slots() {
        let mut preview = Preview {
            phase: Phase::Ready,
            guide: true,
            ..Default::default()
        };
        let now = Instant::now();
        let named = |id: String, x, keep| Mark::Named {
            id,
            mark: Box::new(Mark::Rect([x, 0, 10, 10])),
            keep,
        };
        for x in 0..8 {
            Preview::push_guide_mark(&mut preview.guide_marks, named(x.to_string(), x, true), now);
        }
        Preview::push_guide_mark(&mut preview.guide_marks, Mark::Rect([99, 0, 10, 10]), now);
        assert_eq!(preview.guide_marks.len(), 8);
        let later = now + Duration::from_secs(6);
        let replacement = named("0".into(), 50, true);
        Preview::push_guide_mark(&mut preview.guide_marks, replacement.clone(), later);
        assert_eq!(preview.guide_marks.len(), 8);
        assert_eq!(preview.guide_marks.last().unwrap().0, replacement);
        Preview::push_guide_mark(&mut preview.guide_marks, Mark::Erase("0".into()), later);
        assert_eq!(preview.guide_marks.len(), 7);
        preview.clear_guide();
        assert!(preview.guide_marks.is_empty());
    }

    #[test]
    fn guide_marks_are_bounded_deduplicated_and_cleared() {
        let mut preview = Preview {
            phase: Phase::Ready,
            guide: true,
            ..Default::default()
        };
        let now = Instant::now();
        for x in 0..10 {
            Preview::push_guide_mark(&mut preview.guide_marks, Mark::Rect([x, 0, 10, 10]), now);
        }
        assert_eq!(preview.guide_marks().len(), 8);
        assert_eq!(preview.guide_marks()[0], Mark::Rect([2, 0, 10, 10]));
        Preview::push_guide_mark(&mut preview.guide_marks, Mark::Rect([9, 0, 10, 10]), now);
        assert_eq!(preview.guide_marks().len(), 8);
        Preview::push_guide_mark(
            &mut preview.guide_marks,
            Mark::Ellipse([0, 0, 10, 10]),
            now + Duration::from_secs(6),
        );
        assert_eq!(preview.guide_marks.len(), 1);
        preview.clear_guide();
        assert!(preview.guide_marks().is_empty());
    }
}
