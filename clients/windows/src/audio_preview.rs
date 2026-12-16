//! Local audio preview lifecycle. Worker owns its recording or playback;
//! Stop discards it, even if completion races with cancellation.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
#[cfg(any(windows, test))]
use std::thread;
use std::time::Duration;

use crate::audio::LocalPcm;
#[cfg(any(windows, test))]
use crate::audio::AudioConsent;

pub const TEST_DURATION: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Recording,
    Recorded,
    Playing,
    Stopping,
    Faulted,
}

struct Job {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<Result<Option<LocalPcm>, String>>,
}

pub struct Preview {
    job: Option<Job>,
    pcm: Option<LocalPcm>,
    pub phase: Phase,
    pub status: &'static str,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            job: None,
            pcm: None,
            phase: Phase::Idle,
            status: "Local audio only. No microphone is open.",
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
        task: impl FnOnce(Arc<AtomicBool>) -> Result<Option<LocalPcm>, String> + Send + 'static,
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
        self.launch(Phase::Recording, move |stop| record(stop).map(Some))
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
            Ok(Some(pcm))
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

    pub fn stop(&mut self) {
        self.pcm = None;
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
        if !self.job.as_ref().is_some_and(|job| job.thread.is_finished()) {
            return;
        }
        let job = self.job.take().expect("finished audio worker");
        let cancelled = job.cancel.load(Ordering::Acquire);
        let result = job.thread.join();
        if cancelled {
            self.stop();
            return;
        }
        match result {
            Ok(Ok(Some(pcm))) => {
                self.pcm = Some(pcm);
                self.phase = Phase::Recorded;
                self.status = "Local recording ready. Play or discard.";
            }
            _ => {
                self.pcm = None;
                self.phase = Phase::Faulted;
                self.status = "Audio unavailable or failed. No recording retained.";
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
        p.record_with(AudioConsent::Approved, |_| LocalPcm::new(vec![0; 4800])).unwrap();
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
