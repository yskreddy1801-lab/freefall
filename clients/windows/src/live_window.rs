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

const VOICE_TASK_EXPIRY: Duration = Duration::from_secs(90);
const VOICE_TASK_CLEANUP: Duration = Duration::from_secs(10);

/// One explicit opt-in permits at most one new, matching final user utterance.
/// The actual task is submitted only after the Live worker has been joined.
#[derive(Default)]
pub struct VoiceTask {
    state: VoiceTaskState,
}

#[derive(Default)]
enum VoiceTaskState {
    #[default]
    Idle,
    Armed(Instant),
    Closing {
        text: String,
        deadline: Instant,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum VoiceTaskStep {
    None,
    StopLive,
    Submit(String),
    Cancel,
}

fn spoken_command(text: &str) -> Option<String> {
    if text.len() > 2048 || text.chars().any(char::is_control) {
        return None;
    }
    let mut words = text.split_whitespace();
    if !words.next()?.trim_end_matches(',').eq_ignore_ascii_case("saiva")
        || !words.next()?.trim_end_matches(':').eq_ignore_ascii_case("execute")
    {
        return None;
    }
    let command = words.collect::<Vec<_>>().join(" ");
    (!command.is_empty()).then_some(command)
}

impl VoiceTask {
    pub fn arm(&mut self, now: Instant) {
        self.state = VoiceTaskState::Armed(now + VOICE_TASK_EXPIRY);
    }

    pub fn cancel(&mut self) {
        self.state = VoiceTaskState::Idle;
    }

    pub fn active(&self) -> bool {
        !matches!(self.state, VoiceTaskState::Idle)
    }

    pub fn tick(
        &mut self,
        now: Instant,
        ready: bool,
        live_busy: bool,
        final_user_text: Option<&str>,
        joined_after_stop: bool,
    ) -> VoiceTaskStep {
        if !self.active() {
            return VoiceTaskStep::None;
        }
        if !ready {
            self.cancel();
            return VoiceTaskStep::Cancel;
        }
        match &self.state {
            VoiceTaskState::Idle => VoiceTaskStep::None,
            VoiceTaskState::Armed(deadline) if now >= *deadline || !live_busy => {
                self.cancel();
                VoiceTaskStep::Cancel
            }
            VoiceTaskState::Armed(_) => {
                if let Some(text) = final_user_text.and_then(spoken_command) {
                    self.state = VoiceTaskState::Closing {
                        text,
                        deadline: now + VOICE_TASK_CLEANUP,
                    };
                    VoiceTaskStep::StopLive
                } else {
                    VoiceTaskStep::None
                }
            }
            VoiceTaskState::Closing { deadline, .. } if now >= *deadline => {
                self.cancel();
                VoiceTaskStep::Cancel
            }
            VoiceTaskState::Closing { .. } if live_busy => VoiceTaskStep::None,
            VoiceTaskState::Closing { .. } => {
                let VoiceTaskState::Closing { text, .. } = std::mem::take(&mut self.state) else {
                    unreachable!()
                };
                if joined_after_stop {
                    VoiceTaskStep::Submit(text)
                } else {
                    VoiceTaskStep::Cancel
                }
            }
        }
    }
}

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
    joined_after_stop: bool,
}

impl Default for LiveWindow {
    fn default() -> Self {
        Self {
            job: None,
            status: "Idle. No microphone or speaker is open.".into(),
            transcript: String::new(),
            spoken_request: None,
            joined_after_stop: false,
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
        self.joined_after_stop = false;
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

    pub fn joined_after_stop(&self) -> bool {
        self.joined_after_stop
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
        self.joined_after_stop = cancelled && result.is_ok();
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

    #[test]
    fn voice_task_requires_explicit_arm_and_final_wake_phrase_once() {
        let now = Instant::now();
        let mut task = VoiceTask::default();
        assert_eq!(
            task.tick(now, true, true, Some("SaiVa execute type hello"), false),
            VoiceTaskStep::None
        );
        task.arm(now);
        for text in [
            None,
            Some("please type hello"),
            Some("SaiVa execute"),
            Some("SaiVa execute\nhello"),
        ] {
            assert_eq!(task.tick(now, true, true, text, false), VoiceTaskStep::None);
        }
        assert_eq!(
            task.tick(now, true, true, Some("SaiVa, execute: type hello"), false),
            VoiceTaskStep::StopLive
        );
        assert_eq!(
            task.tick(now, true, true, Some("SaiVa execute type something else"), false),
            VoiceTaskStep::None
        );
        assert_eq!(
            task.tick(now, true, false, None, true),
            VoiceTaskStep::Submit("type hello".into())
        );
        assert!(!task.active());
        assert_eq!(
            task.tick(now, true, false, Some("SaiVa execute type hello"), true),
            VoiceTaskStep::None
        );
    }

    #[test]
    fn voice_task_cancellation_expiry_and_failed_join_prevent_dispatch() {
        let now = Instant::now();
        let mut task = VoiceTask::default();
        task.arm(now);
        assert_eq!(
            task.tick(now + VOICE_TASK_EXPIRY, true, true, Some("SaiVa execute click"), false),
            VoiceTaskStep::Cancel
        );
        task.arm(now);
        assert_eq!(
            task.tick(now, false, true, Some("SaiVa execute click"), false),
            VoiceTaskStep::Cancel
        );
        task.arm(now);
        assert_eq!(
            task.tick(now, true, false, Some("SaiVa execute click"), true),
            VoiceTaskStep::Cancel
        );
        task.arm(now);
        assert_eq!(
            task.tick(now, true, true, Some("SaiVa execute click"), false),
            VoiceTaskStep::StopLive
        );
        assert_eq!(task.tick(now, true, false, None, false), VoiceTaskStep::Cancel);
        task.arm(now);
        task.tick(now, true, true, Some("SaiVa execute click"), false);
        assert_eq!(
            task.tick(now + VOICE_TASK_CLEANUP, true, false, None, true),
            VoiceTaskStep::Cancel
        );
        task.arm(now);
        task.tick(now, true, true, Some("SaiVa execute click"), false);
        task.cancel();
        assert_eq!(task.tick(now, true, false, None, true), VoiceTaskStep::None);
    }

    #[test]
    fn spoken_task_waits_for_owned_live_worker_join() {
        let mut w = LiveWindow::default();
        let mut task = VoiceTask::default();
        let now = Instant::now();
        task.arm(now);
        w.start_with(AudioConsent::Approved, AudioConsent::Approved, |lease| {
            *lease.transcript.lock().unwrap() = ("SaiVa execute type hello".into(), "ignored".into(), true);
            while !lease.cancelled(false) {
                thread::sleep(Duration::from_millis(1));
            }
            Err("expected cancelled Live session".into())
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while w.spoken_request().is_none() {
            w.poll();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            task.tick(
                Instant::now(),
                true,
                w.is_busy(),
                w.spoken_request(),
                w.joined_after_stop()
            ),
            VoiceTaskStep::StopLive
        );
        w.stop();
        assert_eq!(
            task.tick(
                Instant::now(),
                true,
                w.is_busy(),
                w.spoken_request(),
                w.joined_after_stop()
            ),
            VoiceTaskStep::None
        );
        finish(&mut w);
        assert!(w.joined_after_stop());
        assert_eq!(
            task.tick(
                Instant::now(),
                true,
                w.is_busy(),
                w.spoken_request(),
                w.joined_after_stop()
            ),
            VoiceTaskStep::Submit("type hello".into())
        );
    }
}
