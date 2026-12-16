//! Bounded receive-side Live state and synthetic owned-child exercise.
//! No native device or real provider access in this preview.

use freefall_client_core::media::{self, MediaKind};
use serde_json::Value;

use crate::live_audio::{PlaybackFeed, PlaybackItem};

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
    pub agent_text: String,
    pub interruptions: usize,
    pub final_replies: usize,
    pub voice_frames: usize,
    feed: PlaybackFeed,
    last_seq: u32,
    interrupted: bool,
}

impl LivePreview {
    pub fn text(&mut self, raw: &str) -> Result<(), String> {
        let event: Value = serde_json::from_str(raw).map_err(|_| "invalid Live event")?;
        let d = &event["data"];
        match event["type"].as_str() {
            Some("session.created" | "computer.label.updated") if self.phase == LivePhase::Starting => {}
            Some("live.state")
                if d["provider"] == SPEC
                    && d["on"] == true
                    && self.phase == LivePhase::Starting
                    && d["audio_rate"] == 24000 =>
            {
                self.phase = LivePhase::Listening;
            }
            Some("live.state") if d["provider"] == SPEC && d["on"] == false && self.phase == LivePhase::Stopping => {
                self.clear_voice();
                self.phase = LivePhase::Closed;
            }
            Some("live.activity") if self.phase == LivePhase::Listening => {
                let active = d["active"].as_bool().ok_or("invalid Live activity")?;
                match d["who"].as_str() {
                    Some("user") if active => {
                        self.clear_voice();
                        self.interrupted = true;
                    }
                    Some("user") => self.interrupted = false,
                    Some("agent") if d["interrupted"] == true => {
                        self.clear_voice();
                        self.interrupted = true;
                        self.interruptions += 1;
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
                    Some("user") => self.user_text = text.to_owned(),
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
        self.feed.enqueue(pcm)?;
        self.voice_frames += 1;
        Ok(())
    }

    fn clear_voice(&mut self) {
        let _ = self.feed.interrupt();
    }

    pub fn playback_feed(&self) -> PlaybackFeed {
        self.feed.clone()
    }

    pub fn pop_voice(&mut self) -> Option<Vec<u8>> {
        match self.feed.next().ok()? {
            PlaybackItem::Chunk(_, pcm) => Some(pcm),
            _ => None,
        }
    }

    pub fn stop(&mut self) {
        let _ = self.feed.close();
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
        // Overflow is terminal, so use a fresh session to test interruption.
        let mut p = LivePreview::default();
        p.text(&json!({"type":"live.state","data":{"provider":SPEC,"on":true,"audio_rate":24000}}).to_string())
            .unwrap();
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 1, &bytes)).unwrap();
        let feed = p.playback_feed();
        let generation = feed.epoch().unwrap();
        p.text(r#"{"type":"live.activity","data":{"who":"agent","active":false,"interrupted":true}}"#)
            .unwrap();
        assert_ne!(generation, feed.epoch().unwrap());
        assert!(p.pop_voice().is_none());
        p.voice(&media::encode(MediaKind::VoiceOut, 0.0, 2, &bytes)).unwrap();
        assert!(p.pop_voice().is_none());
        p.stop();
        assert!(p.pop_voice().is_none());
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
