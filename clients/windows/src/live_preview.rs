//! Bounded receive-side Live state and synthetic owned-child exercise.
//! No native device or real provider access in this preview.

use std::collections::VecDeque;

use freefall_client_core::media::{self, MediaKind};
use serde_json::Value;

const MAX_QUEUE_BYTES: usize = 96_000;
const SPEC: &str = "fake:windows-live-preview";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LivePhase {
    #[default]
    Starting,
    Listening,
    Stopping,
    Closed,
}

#[derive(Default)]
pub struct LivePreview {
    pub phase: LivePhase,
    pub user_text: String,
    pub user_final: bool,
    pub agent_text: String,
    pub interruptions: usize,
    pub final_replies: usize,
    pub voice_frames: usize,
    queue: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    last_seq: u32,
    interrupted: bool,
    voice_generation: u64,
    provider: Option<String>,
}

impl LivePreview {
    pub fn for_provider(spec: &str) -> Result<Self, String> {
        crate::desktop_provider::live_endpoint(spec)?;
        Ok(Self {
            provider: Some(spec.to_owned()),
            interrupted: true,
            ..Self::default()
        })
    }

    pub fn text(&mut self, raw: &str) -> Result<(), String> {
        let event: Value = serde_json::from_str(raw).map_err(|_| "invalid Live event")?;
        let d = &event["data"];
        let approved = self.provider.as_deref().unwrap_or(SPEC);
        match event["type"].as_str() {
            Some("session.created" | "computer.label.updated") if self.phase == LivePhase::Starting => {}
            Some("live.state")
                if d["provider"] == approved
                    && d["on"] == true
                    && self.phase == LivePhase::Starting
                    && d["audio_rate"] == 24000 =>
            {
                self.phase = LivePhase::Listening;
            }
            Some("live.state")
                if d["provider"] == approved && d["on"] == false && self.phase == LivePhase::Stopping =>
            {
                self.clear_voice();
                self.phase = LivePhase::Closed;
            }
            Some("live.activity") if self.phase == LivePhase::Listening => {
                let active = d["active"].as_bool().ok_or("invalid Live activity")?;
                match d["who"].as_str() {
                    Some("user") if active => {
                        self.user_final = false;
                        self.user_text.clear();
                        self.clear_voice();
                        self.interrupted = true;
                    }
                    Some("user") if self.provider.is_none() => self.interrupted = false,
                    Some("user") => {}
                    Some("agent") if d["interrupted"] == true => {
                        self.clear_voice();
                        self.interrupted = true;
                        self.agent_text.clear();
                        self.interruptions += 1;
                    }
                    Some("agent") if active && self.provider.is_some() => {
                        // The restricted cloud relay issues this only on a
                        // fresh response after the previous turn is closed.
                        self.interrupted = false;
                        self.agent_text.clear();
                    }
                    Some("agent") => {}
                    _ => return Err("invalid Live activity role".into()),
                }
            }
            Some("live.transcript") if self.phase == LivePhase::Listening => {
                let text = d["text"].as_str().ok_or("invalid Live transcript")?;
                if text.len() > 4096 {
                    return Err("Live transcript too large".into());
                }
                let final_text = d["final"].as_bool().ok_or("invalid Live transcript final flag")?;
                match d["role"].as_str() {
                    Some("user") => {
                        self.user_text = text.to_owned();
                        self.user_final = final_text;
                    }
                    Some("agent") if self.provider.is_some() && self.interrupted => {}
                    Some("agent") => {
                        self.agent_text = text.to_owned();
                        if final_text {
                            self.final_replies += 1;
                        }
                    }
                    _ => return Err("invalid Live transcript role".into()),
                }
            }
            // While stopping, discard in-flight media/transcripts, never
            // publish them or restart the session.
            Some("live.activity" | "live.transcript" | "computer.label.updated")
                if self.phase == LivePhase::Stopping => {}
            _ => return Err("unexpected Live fixture event".into()),
        }
        Ok(())
    }

    pub fn voice(&mut self, bytes: &[u8]) -> Result<(), String> {
        let (kind, _, seq, pcm) = media::decode(bytes)?;
        if kind != MediaKind::VoiceOut
            || pcm.is_empty()
            || pcm.len() % 2 != 0
            || pcm.len() > 48_000
            || seq <= self.last_seq
        {
            return Err("invalid Live voice frame".into());
        }
        self.last_seq = seq;
        if self.phase == LivePhase::Stopping || self.interrupted {
            return Ok(());
        }
        if self.phase != LivePhase::Listening {
            return Err("voice outside active Live session".into());
        }
        if self.queued_bytes + pcm.len() > MAX_QUEUE_BYTES {
            self.clear_voice();
            return Err("Live playback queue overflow".into());
        }
        self.voice_frames += 1;
        self.queued_bytes += pcm.len();
        self.queue.push_back(pcm.to_vec());
        Ok(())
    }

    pub fn voice_generation(&self) -> u64 {
        self.voice_generation
    }

    fn clear_voice(&mut self) {
        self.voice_generation = self.voice_generation.saturating_add(1);
        self.queue.clear();
        self.queued_bytes = 0;
    }

    pub fn pop_voice(&mut self) -> Option<Vec<u8>> {
        let pcm = self.queue.pop_front()?;
        self.queued_bytes -= pcm.len();
        Some(pcm)
    }

    pub fn stop(&mut self) {
        self.user_final = false;
        self.clear_voice();
        self.phase = LivePhase::Stopping;
    }
}

#[cfg(windows)]
pub fn run_fixture(python: &std::path::Path, cancelled: impl Fn() -> bool) -> Result<LivePreview, String> {
    use freefall_client_core::transport::{Incoming, Transport};
    use serde_json::json;
    use std::time::{Duration, Instant};

    if cancelled() {
        return Err("Live fixture cancelled".into());
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    let owner = crate::owned_brain::OwnedBrain::spawn_live_fixture(python, port)?;
    let mut t = owner.into_transport(Duration::from_secs(20), &cancelled)?;
    t.send_text(
        json!({"type":"session.create","data":{
            "mode":"dry-run","modes":["dry-run"],"platform":"windows","input_backend":"dry-run",
            "displays":[{"id":1}]
        }})
        .to_string(),
    )?;
    t.send_text(json!({"type":"live.start","data":{"provider":SPEC,"speak":true}}).to_string())?;
    let mut p = LivePreview::default();
    let deadline = Instant::now() + Duration::from_secs(15);

    fn until(
        t: &mut impl Transport,
        p: &mut LivePreview,
        deadline: Instant,
        cancelled: &impl Fn() -> bool,
        done: impl Fn(&LivePreview) -> bool,
    ) -> Result<(), String> {
        while !done(p) {
            if cancelled() || Instant::now() >= deadline {
                return Err("Live fixture cancelled or timed out".into());
            }
            match t.recv(Duration::from_millis(100))? {
                Some(Incoming::Text(text)) => p.text(&text)?,
                Some(Incoming::Binary(bytes)) => p.voice(&bytes)?,
                Some(Incoming::Closed) => return Err("Live fixture closed early".into()),
                None => {}
            }
        }
        Ok(())
    }

    until(&mut t, &mut p, deadline, &cancelled, |p| {
        p.phase == LivePhase::Listening
    })?;
    let tone = 2000i16.to_le_bytes().repeat(2400);
    let silence = vec![0; 4800];
    let mut seq = 0;
    for turn in 1..=2 {
        for pcm in [&tone, &silence, &silence, &silence, &silence] {
            if cancelled() {
                return Err("Live fixture cancelled".into());
            }
            seq += 1;
            t.send_binary(media::encode(MediaKind::AudioIn, f64::from(seq) / 10.0, seq, pcm))?;
            std::thread::sleep(Duration::from_millis(100));
        }
        until(&mut t, &mut p, deadline, &cancelled, |p| {
            p.final_replies == turn && p.voice_frames >= turn
        })?;
    }
    if p.interruptions != 1 || p.pop_voice().as_deref() != Some(tone.as_slice()) || p.pop_voice().is_some() {
        return Err("Live fixture interruption did not clear stale audio".into());
    }
    p.stop();
    t.send_text(json!({"type":"live.stop","data":{}}).to_string())?;
    until(&mut t, &mut p, deadline, &cancelled, |p| p.phase == LivePhase::Closed)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn queue_is_bounded_and_interrupt_discards() {
        let mut p = LivePreview::default();
        p.text(&json!({"type":"live.state","data":{"provider":SPEC,"on":true,"audio_rate":24000}}).to_string())
            .unwrap();
        let bytes = vec![0; 48_000];
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 1, &bytes)).unwrap();
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 2, &bytes)).unwrap();
        assert!(p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 3, &bytes)).is_err());
        assert!(p.pop_voice().is_none());
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 4, &bytes)).unwrap();
        p.text(r#"{"type":"live.activity","data":{"who":"agent","active":false,"interrupted":true}}"#)
            .unwrap();
        assert!(p.pop_voice().is_none());
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 5, &bytes)).unwrap();
        assert!(p.pop_voice().is_none());
        p.stop();
        assert!(p.pop_voice().is_none());
    }

    #[test]
    fn cloud_interruption_reopens_only_for_fresh_response() {
        let spec = "openai-realtime:test-model";
        let mut p = LivePreview::for_provider(spec).unwrap();
        p.text(&json!({"type":"live.state","data":{"provider":spec,"on":true,"audio_rate":24000}}).to_string())
            .unwrap();
        let old = vec![1; 4800];
        let fresh = vec![4; 4800];
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 1, &old)).unwrap();
        assert!(p.pop_voice().is_none());
        p.text(r#"{"type":"live.activity","data":{"who":"agent","active":true}}"#)
            .unwrap();
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 2, &old)).unwrap();
        let generation = p.voice_generation();
        p.text(r#"{"type":"live.activity","data":{"who":"user","active":true}}"#)
            .unwrap();
        p.text(r#"{"type":"live.activity","data":{"who":"agent","active":false,"interrupted":true}}"#)
            .unwrap();
        assert!(p.voice_generation() > generation);
        assert!(p.pop_voice().is_none());
        p.voice(&media::encode(MediaKind::VoiceOut, 0.1, 3, &old)).unwrap();
        assert!(p.pop_voice().is_none());
        p.text(r#"{"type":"live.activity","data":{"who":"user","active":false}}"#)
            .unwrap();
        p.voice(&media::encode(MediaKind::VoiceOut, 0.15, 4, &old)).unwrap();
        assert!(p.pop_voice().is_none());
        p.text(r#"{"type":"live.transcript","data":{"role":"agent","text":"stale","final":true}}"#)
            .unwrap();
        assert_eq!(p.final_replies, 0);
        p.text(r#"{"type":"live.activity","data":{"who":"agent","active":true}}"#)
            .unwrap();
        p.voice(&media::encode(MediaKind::VoiceOut, 0.2, 5, &fresh)).unwrap();
        assert_eq!(p.pop_voice(), Some(fresh));
        assert_eq!(p.interruptions, 1);
        assert_eq!(p.phase, LivePhase::Listening);
    }

    #[cfg(windows)]
    #[test]
    fn owned_live_fixture_two_turns_and_stop() {
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let p = run_fixture(std::path::Path::new(&python), || false).unwrap();
        assert_eq!(p.phase, LivePhase::Closed);
        assert_eq!(p.final_replies, 2);
        assert_eq!(p.voice_frames, 2);
        assert_eq!(p.interruptions, 1);
        eprintln!("owned Live fixture: two turns, two binary voice frames, interruption and stop acknowledged");
    }
}
