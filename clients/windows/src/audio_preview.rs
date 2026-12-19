//! Local audio preview lifecycle. Worker owns its recording or playback;
//! Stop discards it, even if completion races with cancellation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(any(windows, test))]
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(any(windows, test))]
use crate::audio::AudioConsent;
use crate::audio::LocalPcm;

pub const TEST_DURATION: Duration = Duration::from_secs(5);
const HOLD_LEASE: Duration = Duration::from_millis(750);

struct Hold {
    released: AtomicBool,
    heartbeat: Mutex<Instant>,
}

impl Hold {
    #[cfg(any(windows, test))]
    fn new() -> Self {
        Self {
            released: AtomicBool::new(false),
            heartbeat: Mutex::new(Instant::now()),
        }
    }

    fn alive(&self, renew: bool) -> bool {
        let Ok(mut last) = self.heartbeat.lock() else {
            return false;
        };
        let now = Instant::now();
        if now.duration_since(*last) >= HOLD_LEASE {
            return false;
        }
        if renew {
            *last = now;
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Recording,
    Recorded,
    Playing,
    Transcribing,
    Stopping,
    Faulted,
}

struct Job {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<Result<(LocalPcm, Option<String>), String>>,
}

pub struct Preview {
    job: Option<Job>,
    pcm: Option<LocalPcm>,
    hold: Option<Arc<Hold>>,
    pub phase: Phase,
    pub status: &'static str,
    pub transcript: String,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            job: None,
            pcm: None,
            hold: None,
            phase: Phase::Idle,
            status: "Local audio only. No microphone is open.",
            transcript: String::new(),
        }
    }
}

impl Preview {
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn has_recording(&self) -> bool {
        self.pcm.is_some() && !self.is_busy()
    }

    #[cfg(any(windows, test))]
    fn launch(
        &mut self,
        phase: Phase,
        task: impl FnOnce(Arc<AtomicBool>) -> Result<(LocalPcm, Option<String>), String> + Send + 'static,
    ) -> Result<(), String> {
        if self.is_busy() {
            return Err("stop the current audio operation first".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        let worker = thread::Builder::new()
            .name("freefall-local-audio".into())
            .spawn(move || task(token))
            .map_err(|_| "unable to start audio worker")?;
        self.job = Some(Job { cancel, thread: worker });
        self.phase = phase;
        self.status = if phase == Phase::Recording {
            "Recording locally for up to five seconds. Stop discards."
        } else if phase == Phase::Transcribing {
            "Transcribing on this computer. Stop cancels and discards."
        } else {
            "Playing local recording. Stop cancels and discards."
        };
        Ok(())
    }

    #[cfg(any(windows, test))]
    fn record_with(
        &mut self,
        consent: AudioConsent,
        record: impl FnOnce(Arc<AtomicBool>) -> Result<LocalPcm, String> + Send + 'static,
    ) -> Result<(), String> {
        if consent != AudioConsent::Approved || self.is_busy() {
            return Err("recording requires approval and an idle audio worker".into());
        }
        self.pcm = None;
        self.transcript.clear();
        self.launch(Phase::Recording, move |stop| record(stop).map(|pcm| (pcm, None)))
    }

    #[cfg(any(windows, test))]
    fn play_with(
        &mut self,
        consent: AudioConsent,
        play: impl FnOnce(&LocalPcm, Arc<AtomicBool>) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        if consent != AudioConsent::Approved || self.is_busy() {
            return Err("playback requires approval and an idle audio worker".into());
        }
        let pcm = self.pcm.take().ok_or("no local recording")?;
        self.launch(Phase::Playing, move |stop| {
            play(&pcm, stop)?;
            Ok((pcm, None))
        })
    }

    #[cfg(windows)]
    pub fn record(&mut self, consent: AudioConsent) -> Result<(), String> {
        self.record_with(consent, move |stop| {
            crate::win::audio::record_local(consent, TEST_DURATION, || stop.load(Ordering::Acquire))
        })
    }

    #[cfg(windows)]
    pub fn play(&mut self, consent: AudioConsent) -> Result<(), String> {
        self.play_with(consent, move |pcm, stop| {
            crate::win::audio::play_local(consent, pcm, || stop.load(Ordering::Acquire))
        })
    }

    #[cfg(any(windows, test))]
    fn hold_with(
        &mut self,
        consent: AudioConsent,
        record: impl FnOnce(Arc<AtomicBool>, Arc<Hold>) -> Result<LocalPcm, String> + Send + 'static,
    ) -> Result<(), String> {
        if consent != AudioConsent::Approved || self.is_busy() {
            return Err("push-to-talk requires approval and an idle audio worker".into());
        }
        let hold = Arc::new(Hold::new());
        let worker_hold = hold.clone();
        self.record_with(consent, move |cancel| record(cancel, worker_hold))?;
        self.hold = Some(hold);
        self.status = "Recording locally. Release Space to finish; Stop discards.";
        Ok(())
    }

    #[cfg(windows)]
    pub fn begin_hold(&mut self, consent: AudioConsent) -> Result<(), String> {
        self.hold_with(consent, move |cancel, hold| {
            crate::win::audio::record_until_release(
                consent,
                crate::audio::MAX_RECORDING,
                || cancel.load(Ordering::Acquire) || !hold.alive(false),
                || hold.released.load(Ordering::Acquire),
            )
        })
    }

    #[cfg(windows)]
    pub fn transcribe(&mut self, python: std::path::PathBuf, consent: AudioConsent) -> Result<(), String> {
        if consent != AudioConsent::Approved || self.is_busy() {
            return Err("local transcription requires approval and an idle audio worker".into());
        }
        let pcm = self.pcm.take().ok_or("no local recording")?;
        self.transcript.clear();
        self.launch(Phase::Transcribing, move |stop| {
            let text = crate::desktop_speech::transcribe(&python, &pcm, consent, || stop.load(Ordering::Acquire))?;
            Ok((pcm, Some(text)))
        })
    }

    /// Consume a completed transcription exactly once, discarding its audio.
    /// The caller must review the draft before submitting it to a model.
    pub fn take_transcript(&mut self) -> Option<String> {
        if self.is_busy() || self.phase != Phase::Recorded || self.transcript.trim().is_empty() {
            return None;
        }
        let draft = std::mem::take(&mut self.transcript);
        self.stop();
        Some(draft)
    }

    pub fn end_hold(&mut self) {
        if let Some(hold) = &self.hold {
            hold.released.store(true, Ordering::Release);
            self.status = "Finishing local recording.";
        }
    }

    pub fn stop(&mut self) {
        self.hold = None;
        self.pcm = None;
        self.transcript.clear();
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
            self.phase = Phase::Stopping;
            self.status = "Stopping audio and discarding recording.";
        } else {
            self.phase = Phase::Idle;
            self.status = "Audio stopped. Recording discarded.";
        }
    }

    pub fn poll(&mut self) {
        if self.hold.as_ref().is_some_and(|hold| !hold.alive(true)) {
            self.stop();
        }
        if !self.job.as_ref().is_some_and(|job| job.thread.is_finished()) {
            return;
        }
        self.hold = None;
        let job = self.job.take().expect("finished audio worker");
        let cancelled = job.cancel.load(Ordering::Acquire);
        let result = job.thread.join();
        if cancelled {
            self.stop();
            return;
        }
        match result {
            Ok(Ok((pcm, text))) => {
                self.pcm = Some(pcm);
                self.phase = Phase::Recorded;
                self.status = if let Some(text) = text {
                    self.transcript = text;
                    if self.transcript.is_empty() {
                        "No speech heard. Record again."
                    } else {
                        "Local transcript ready. Review it; nothing was executed."
                    }
                } else {
                    "Local recording ready. Play, transcribe or discard."
                };
            }
            failure => {
                self.pcm = None;
                self.transcript.clear();
                self.status = if self.phase == Phase::Transcribing {
                    let code = match &failure {
                        Ok(Err(code)) => code.as_str(),
                        _ => "",
                    };
                    match code {
                        "speech worker startup" => "Speech worker startup failed. Recording discarded.",
                        "speech worker transport" => "Speech worker connection closed or failed. Recording discarded.",
                        "speech worker deadline" | "speech inference timeout" => {
                            "Speech inference timed out. Recording discarded."
                        }
                        "speech audio timeout" | "speech audio invalid" => {
                            "Speech worker rejected the audio input. Recording discarded."
                        }
                        "speech model unavailable" => {
                            "Local speech model unavailable. Check Speech Setup. Recording discarded."
                        }
                        "speech model verification timeout" => {
                            "Speech model verification timed out. Recording discarded."
                        }
                        "speech model load timeout" => "Speech model loading timed out. Recording discarded.",
                        "speech model load failed" => "Speech model loading failed. Recording discarded.",
                        "speech inference failed" => "Local model inference failed. Recording discarded.",
                        "speech worker invalid response" => {
                            "Speech worker returned an invalid response. Recording discarded."
                        }
                        _ => {
                            "Transcription failed. Check SaiVa AI Speech Setup and the local Whisper model. Recording discarded."
                        }
                    }
                } else {
                    "Audio unavailable or failed. No recording retained."
                };
                self.phase = Phase::Faulted;
            }
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop();
        // The worker checks cancellation and owns the device. No UI thread
        // join here: a slow driver must not hang Drop.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn finish(p: &mut Preview) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while p.is_busy() {
            p.poll();
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn consent_and_local_record_play_discard() {
        let mut p = Preview::default();
        assert!(p.record_with(AudioConsent::Denied, |_| panic!("denied")).is_err());
        assert!(p.play_with(AudioConsent::Approved, |_, _| panic!("empty")).is_err());
        p.record_with(AudioConsent::Approved, |_| LocalPcm::new(vec![0; 4800]))
            .unwrap();
        finish(&mut p);
        assert_eq!(p.phase, Phase::Recorded);
        assert!(p.play_with(AudioConsent::Denied, |_, _| panic!("denied")).is_err());
        p.play_with(AudioConsent::Approved, |pcm, _| {
            assert_eq!(pcm.bytes().len(), 4800);
            Ok(())
        })
        .unwrap();
        finish(&mut p);
        assert!(p.has_recording());
        p.stop();
        assert_eq!(p.phase, Phase::Idle);
        assert!(!p.has_recording());
    }

    #[test]
    fn release_finishes_and_stop_discards_held_recording() {
        let mut p = Preview::default();
        assert!(p.hold_with(AudioConsent::Denied, |_, _| panic!("denied")).is_err());
        p.hold_with(AudioConsent::Approved, |cancel, hold| {
            while !hold.released.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire) {
                    return Err("cancelled".into());
                }
                thread::sleep(Duration::from_millis(1));
            }
            LocalPcm::new(vec![0; 4800])
        })
        .unwrap();
        p.end_hold();
        finish(&mut p);
        assert!(p.has_recording());
        p.stop();
        assert!(!p.has_recording());
    }

    #[test]
    fn expired_hold_lease_cannot_be_revived() {
        let hold = Hold::new();
        *hold.heartbeat.lock().unwrap() = Instant::now() - HOLD_LEASE;
        assert!(!hold.alive(true));
        assert!(!hold.alive(false));
    }

    #[test]
    fn completed_speech_draft_is_consumed_once_and_audio_discarded() {
        let mut p = Preview::default();
        assert!(p.take_transcript().is_none());
        p.launch(Phase::Transcribing, |_| {
            Ok((LocalPcm::new(vec![0; 4800])?, Some("describe this screen".into())))
        })
        .unwrap();
        assert!(p.take_transcript().is_none());
        finish(&mut p);
        assert_eq!(p.take_transcript().as_deref(), Some("describe this screen"));
        assert!(p.take_transcript().is_none());
        assert!(!p.has_recording());
        assert_eq!(p.phase, Phase::Idle);
    }

    #[test]
    fn transcription_failure_reports_setup_and_discards_audio() {
        let mut p = Preview::default();
        p.launch(Phase::Transcribing, |_| Err("fixture failure".into()))
            .unwrap();
        finish(&mut p);
        assert_eq!(p.phase, Phase::Faulted);
        assert!(p.status.contains("Speech Setup"));
        assert!(!p.has_recording());
        assert!(p.take_transcript().is_none());
    }

    #[test]
    fn transcription_failure_reports_specific_safe_stage() {
        let mut p = Preview::default();
        p.launch(Phase::Transcribing, |_| Err("speech worker transport".into()))
            .unwrap();
        finish(&mut p);
        assert_eq!(p.phase, Phase::Faulted);
        assert!(p.status.contains("connection closed"));
        assert!(!p.has_recording());
    }

    #[test]
    fn stopped_transcription_cannot_publish_late_draft() {
        let mut p = Preview::default();
        p.launch(Phase::Transcribing, |stop| {
            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok((LocalPcm::new(vec![0; 4800])?, Some("late draft".into())))
        })
        .unwrap();
        p.stop();
        finish(&mut p);
        assert!(p.take_transcript().is_none());
        assert!(!p.has_recording());
    }

    #[test]
    fn cancellation_discards_even_successful_late_completion() {
        let mut p = Preview::default();
        p.record_with(AudioConsent::Approved, |stop| {
            while !stop.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            LocalPcm::new(vec![0; 2])
        })
        .unwrap();
        assert!(p.record_with(AudioConsent::Approved, |_| panic!("overlap")).is_err());
        p.stop();
        finish(&mut p);
        assert_eq!(p.phase, Phase::Idle);
        assert!(!p.has_recording());
    }
}
