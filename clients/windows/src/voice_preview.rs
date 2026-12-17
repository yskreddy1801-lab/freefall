//! Explicit, bounded response narration, including session-approved automatic replies.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(windows, test))]
use std::thread;
use std::thread::JoinHandle;

use crate::audio::AudioConsent;

pub const MAX_REPLY_UNITS: usize = 1600;

pub fn approved_text(consent: AudioConsent, text: &str) -> Result<String, String> {
    if consent != AudioConsent::Approved {
        return Err("response narration not approved".into());
    }
    if text.trim().is_empty()
        || text.encode_utf16().count() > MAX_REPLY_UNITS
        || text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err("response is empty, too long, or contains unsupported controls".into());
    }
    Ok(text.to_owned())
}

/// Track each new answer exactly once. Approval is deliberately not persisted.
#[derive(Default)]
pub struct AutoNarration {
    enabled: bool,
    seen: u64,
}

impl AutoNarration {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set(&mut self, enabled: bool, revision: u64) {
        self.enabled = enabled;
        self.seen = revision;
    }

    pub fn next(&mut self, ready: bool, revision: u64, text: &str) -> Option<String> {
        if !self.enabled || !ready || self.seen == revision {
            return None;
        }
        self.seen = revision;
        approved_text(AudioConsent::Approved, text).ok()
    }
}

struct Job {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<(), String>>,
}

#[derive(Default)]
pub struct VoicePreview {
    job: Option<Job>,
}

impl VoicePreview {
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    #[cfg(any(windows, test))]
    fn launch(
        &mut self,
        consent: AudioConsent,
        text: &str,
        speak: impl FnOnce(String, Arc<AtomicBool>) -> Result<(), String> + Send + 'static,
    ) -> Result<(), String> {
        if self.is_busy() {
            return Err("response narration is already running".into());
        }
        let text = approved_text(consent, text)?;
        let stop = Arc::new(AtomicBool::new(false));
        let token = stop.clone();
        let thread = thread::Builder::new()
            .name("freefall-response-voice".into())
            .spawn(move || speak(text, token))
            .map_err(|_| "could not start response narration")?;
        self.job = Some(Job { stop, thread });
        Ok(())
    }

    #[cfg(windows)]
    pub fn speak(&mut self, consent: AudioConsent, text: &str) -> Result<(), String> {
        self.launch(consent, text, move |text, stop| {
            crate::win::speech::speak_local(consent, &text, || stop.load(Ordering::Acquire))
        })
    }

    pub fn stop(&mut self) {
        if let Some(job) = &self.job {
            job.stop.store(true, Ordering::Release);
        }
    }

    pub fn poll(&mut self) -> Option<Result<(), String>> {
        if !self.job.as_ref().is_some_and(|job| job.thread.is_finished()) {
            return None;
        }
        let job = self.job.take()?;
        let stopped = job.stop.load(Ordering::Acquire);
        let result = job
            .thread
            .join()
            .unwrap_or_else(|_| Err("response narration worker failed".into()));
        Some(if stopped { Ok(()) } else { result })
    }
}

impl Drop for VoicePreview {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn consent_and_plain_text_limits() {
        assert!(approved_text(AudioConsent::Denied, "hello").is_err());
        for text in ["", "  ", "hello\0world", "hello\u{0007}"] {
            assert!(approved_text(AudioConsent::Approved, text).is_err());
        }
        assert!(approved_text(AudioConsent::Approved, &"a".repeat(MAX_REPLY_UNITS + 1)).is_err());
        assert_eq!(approved_text(AudioConsent::Approved, "<audio/>").unwrap(), "<audio/>");
    }

    #[test]
    fn automatic_replies_require_approval_and_are_not_repeated() {
        let mut auto = AutoNarration::default();
        assert!(auto.next(true, 1, "old").is_none());
        auto.set(true, 1);
        assert!(auto.next(true, 1, "old").is_none());
        assert!(auto.next(false, 2, "new").is_none());
        assert_eq!(auto.next(true, 2, "new").as_deref(), Some("new"));
        assert!(auto.next(true, 2, "new").is_none());
        auto.set(false, 2);
        assert!(auto.next(true, 3, "later").is_none());
    }

    #[test]
    fn no_overlap_and_stop_is_independent_of_worker() {
        let mut voice = VoicePreview::default();
        assert!(
            voice
                .launch(AudioConsent::Denied, "hello", |_, _| panic!("denied"))
                .is_err()
        );
        voice
            .launch(AudioConsent::Approved, "hello", |text, stop| {
                assert_eq!(text, "hello");
                while !stop.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                Err("cancelled".into())
            })
            .unwrap();
        assert!(
            voice
                .launch(AudioConsent::Approved, "other", |_, _| panic!("overlap"))
                .is_err()
        );
        voice.stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(result) = voice.poll() {
                result.unwrap();
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert!(!voice.is_busy());
    }
}
