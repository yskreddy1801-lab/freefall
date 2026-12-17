//! Nonblocking lifecycle for a single, explicitly approved Live diagnostic.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(any(windows, test))]
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
use crate::audio::AudioConsent;

const UI_LEASE: Duration = Duration::from_millis(750);

struct Lease {
    stop: AtomicBool,
    last_poll: Mutex<Instant>,
    transcript: Mutex<(String, String, bool)>,
}

impl Lease {
    #[cfg(any(windows, test))]
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            last_poll: Mutex::new(Instant::now()),
            transcript: Mutex::new((String::new(), String::new(), false)),
        }
    }

    fn cancelled(&self, renew: bool) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return true;
        }
        let Ok(mut last) = self.last_poll.lock() else {
            self.stop.store(true, Ordering::Release);
            return true;
        };
        let now = Instant::now();
        if now.duration_since(*last) >= UI_LEASE {
            self.stop.store(true, Ordering::Release);
            return true;
        }
        if renew {
            *last = now;
        }
        self.stop.load(Ordering::Acquire)
    }
}

struct Job {
    lease: Arc<Lease>,
    thread: JoinHandle<Result<String, String>>,
}

pub struct LiveWindow {
    job: Option<Job>,
    pub status: String,
    pub transcript: String,
    spoken_request: Option<String>,
}

impl Default for LiveWindow {
    fn default() -> Self {
        Self {
            job: None,
            status: "Idle. No microphone or speaker is open.".into(),
            transcript: String::new(),
            spoken_request: None,
        }
    }
}

impl LiveWindow {
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    #[cfg(any(windows, test))]
    fn start_with(
        &mut self,
        microphone: AudioConsent,
        speaker: AudioConsent,
        work: impl FnOnce(Arc<Lease>) -> Result<String, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.is_busy() {
            return Err("wait for the previous Live session to close".into());
        }
        if microphone != AudioConsent::Approved || speaker != AudioConsent::Approved {
            return Err("both Live approvals required".into());
        }
        self.transcript.clear();
        self.spoken_request = None;
        let lease = Arc::new(Lease::new());
        let token = lease.clone();
        let thread = thread::Builder::new()
            .name("freefall-live-window".into())
            .spawn(move || {
                if token.cancelled(false) {
                    return Err("Live cancelled before startup".into());
                }
                work(token)
            })
            .map_err(|_| "could not start Live worker")?;
        self.job = Some(Job { lease, thread });
        self.status = "Starting approved local Live diagnostic. Stop cancels.".into();
        Ok(())
    }

    #[cfg(windows)]
    pub fn start(
        &mut self,
        python: std::path::PathBuf,
        local_device: bool,
        microphone: AudioConsent,
        speaker: AudioConsent,
    ) -> Result<(), String> {
        self.start_with(microphone, speaker, move |lease| {
            let result = if local_device {
                crate::duplex_live::run_local_device(&python, microphone, speaker, || lease.cancelled(false))
            } else {
                crate::live_preview::run_fixture(&python, || lease.cancelled(false))
            }?;
            Ok(format!(
                "Completed: {} replies, {} voice packets. Local session closed.",
                result.final_replies, result.voice_frames
            ))
        })
    }

    #[cfg(windows)]
    pub fn start_cloud(
        &mut self,
        python: std::path::PathBuf,
        provider: crate::desktop_provider::PreparedProvider,
        microphone: AudioConsent,
        speaker: AudioConsent,
        screen: crate::desktop_session::CaptureDecision,
    ) -> Result<(), String> {
        provider.live_disclosure()?;
        self.start_with(microphone, speaker, move |lease| {
            let result = crate::duplex_live::run_cloud_device(
                &python,
                &provider,
                microphone,
                speaker,
                screen,
                || lease.cancelled(false),
                |p| {
                    if !lease.cancelled(false) {
                        if let Ok(mut text) = lease.transcript.lock() {
                            *text = (p.user_text.clone(), p.agent_text.clone(), p.user_final);
                        }
                    }
                },
            )?;
            Ok(format!(
                "Completed: {} replies, {} voice packets. Realtime session closed.",
                result.final_replies, result.voice_frames
            ))
        })?;
        self.status = if screen == crate::desktop_session::CaptureDecision::Approved {
            "Starting approved OpenAI Realtime voice and primary-display sharing. Stop cancels."
        } else {
            "Starting approved OpenAI Realtime audio-only session. Stop cancels."
        }
        .into();
        Ok(())
    }

    pub fn spoken_request(&self) -> Option<&str> {
        self.spoken_request.as_deref()
    }

    pub fn stop(&mut self) {
        self.transcript.clear();
        self.spoken_request = None;
        if let Some(job) = &self.job {
            job.lease.stop.store(true, Ordering::Release);
            self.status = "Stopping Live. Waiting for local worker cleanup.".into();
        }
    }

    pub fn poll(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let cancelled = job.lease.cancelled(true);
        if cancelled {
            self.transcript.clear();
            self.spoken_request = None;
            self.status = "Stopping Live. Waiting for local worker cleanup.".into();
        } else if let Ok(text) = job.lease.transcript.lock() {
            self.transcript = format!("You: {}\r\nAssistant: {}", text.0, text.1);
            self.spoken_request = (text.2 && !text.0.trim().is_empty() && text.0.len() <= 2048).then(|| text.0.clone());
        }
        if !job.thread.is_finished() {
            return;
        }
        let job = self.job.take().expect("finished Live worker");
        let result = job.thread.join();
        self.spoken_request = None;
        if cancelled || !matches!(&result, Ok(Ok(_))) {
            self.transcript.clear();
        }
        self.status = match result {
            Err(_) => "Live worker failed. Session closed.".into(),
            Ok(_) if cancelled => "Live stopped. Local workers closed.".into(),
            Ok(Ok(summary)) => summary,
            Ok(Err(_)) => "Local Live failed. Check Python and audio devices; session closed.".into(),
        };
    }
}

impl Drop for LiveWindow {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish(window: &mut LiveWindow) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while window.is_busy() {
            window.poll();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn both_approvals_and_stop_win_over_late_result() {
        let mut w = LiveWindow::default();
        assert!(
            w.start_with(AudioConsent::Approved, AudioConsent::Denied, |_| panic!("denied"))
                .is_err()
        );
        w.start_with(AudioConsent::Approved, AudioConsent::Approved, |lease| {
            while !lease.cancelled(false) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok("late success".into())
        })
        .unwrap();
        assert!(
            w.start_with(AudioConsent::Approved, AudioConsent::Approved, |_| panic!("overlap"))
                .is_err()
        );
        w.stop();
        finish(&mut w);
        assert!(w.status.starts_with("Live stopped."));
    }

    #[test]
    fn expired_lease_cannot_restart() {
        let lease = Lease::new();
        *lease.last_poll.lock().unwrap() = Instant::now() - UI_LEASE;
        assert!(lease.cancelled(true));
        assert!(lease.cancelled(false));
    }
}
