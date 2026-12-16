//! Owned audio-only Realtime session, separate from screen/planner sessions.
//! The GUI must hold both consent decisions before calling connect.

use std::path::Path;
use std::time::{Duration, Instant};

use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::transport::{Incoming, Transport};
use serde_json::{Value, json};

use crate::audio::{AudioConsent, MAX_PCM_BYTES};
use crate::desktop_provider::PreparedRealtime;
use crate::live_audio::{CHUNK_BYTES, PlaybackFeed};
use crate::owned_brain::{OwnedBrain, OwnedTransport};

const FIXTURE_MODEL: &str = "fixture-audio";

pub struct RealtimeSession {
    transport: Option<OwnedTransport>,
    feed: PlaybackFeed,
    started: Instant,
    input_seq: u32,
    output_seq: u32,
    sent: usize,
    speaking: bool,
    pub transcript: String,
    pub turns: usize,
}

impl RealtimeSession {
    pub fn connect(
        python: &Path,
        selection: &PreparedRealtime,
        microphone: AudioConsent,
        playback: AudioConsent,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        Self::start(python, Some(selection), microphone, playback, cancelled)
    }

    fn start(
        python: &Path,
        selection: Option<&PreparedRealtime>,
        microphone: AudioConsent,
        playback: AudioConsent,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        if microphone != AudioConsent::Approved || playback != AudioConsent::Approved || cancelled() {
            return Err("both realtime audio approvals are required".into());
        }
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        drop(listener);
        let owner = OwnedBrain::spawn_realtime(python, port, selection)?;
        let mut transport = owner.into_transport(Duration::from_secs(20), &cancelled)?;
        let model = selection.map_or(FIXTURE_MODEL, PreparedRealtime::model);
        transport.send_text(
            json!({"type":"realtime.start","data":{"model":model,"microphone":true,"playback":true}}).to_string(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if cancelled() || Instant::now() >= deadline {
                return Err("realtime startup cancelled or timed out".into());
            }
            match transport.recv(Duration::from_millis(100))? {
                Some(Incoming::Text(raw)) => {
                    let event: Value = serde_json::from_str(&raw).map_err(|_| "invalid realtime readiness")?;
                    if event != json!({"type":"realtime.ready","data":{"model":model,"rate":24000}}) {
                        return Err("unapproved realtime readiness".into());
                    }
                    break;
                }
                Some(_) => return Err("realtime child closed before readiness".into()),
                None => {}
            }
        }
        Ok(Self {
            transport: Some(transport),
            feed: PlaybackFeed::default(),
            started: Instant::now(),
            input_seq: 0,
            output_seq: 0,
            sent: 0,
            speaking: false,
            transcript: String::new(),
            turns: 0,
        })
    }

    pub fn playback_feed(&self) -> PlaybackFeed {
        self.feed.clone()
    }

    fn active(&mut self) -> Result<&mut OwnedTransport, String> {
        if self.started.elapsed() >= Duration::from_secs(60) {
            self.abort();
            return Err("realtime session expired".into());
        }
        self.transport.as_mut().ok_or("realtime session closed".into())
    }

    pub fn send_audio(&mut self, pcm: &[u8]) -> Result<(), String> {
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > CHUNK_BYTES || pcm.len() > MAX_PCM_BYTES - self.sent {
            self.abort();
            return Err("invalid or oversized realtime PCM".into());
        }
        self.input_seq += 1;
        self.sent += pcm.len();
        let frame = media::encode(MediaKind::AudioIn, self.started.elapsed().as_secs_f64(), self.input_seq, pcm);
        if let Err(error) = self.active().and_then(|t| t.send_binary(frame)) {
            self.abort();
            return Err(error);
        }
        Ok(())
    }

    pub fn poll(&mut self, timeout: Duration) -> Result<(), String> {
        let result = self.poll_inner(timeout.min(Duration::from_millis(100)));
        if result.is_err() {
            self.abort();
        }
        result
    }

    fn poll_inner(&mut self, timeout: Duration) -> Result<(), String> {
        match self.active()?.recv(timeout)? {
            None => Ok(()),
            Some(Incoming::Closed) => Err("realtime child disconnected".into()),
            Some(Incoming::Binary(bytes)) => {
                let (kind, _, seq, pcm) = media::decode(&bytes)?;
                if kind != MediaKind::VoiceOut || seq != self.output_seq + 1 || pcm.is_empty()
                    || pcm.len() % 2 != 0 || pcm.len() > 48_000
                {
                    return Err("invalid realtime voice packet".into());
                }
                self.output_seq = seq;
                if !self.speaking {
                    self.feed.enqueue(pcm)?;
                }
                Ok(())
            }
            Some(Incoming::Text(raw)) => {
                let event: Value = serde_json::from_str(&raw).map_err(|_| "invalid realtime event")?;
                match event["type"].as_str() {
                    Some("realtime.activity") => {
                        self.speaking = event["data"]["active"].as_bool().ok_or("invalid activity")?;
                        if self.speaking {
                            self.feed.interrupt()?;
                            self.transcript.clear();
                        }
                    }
                    Some("realtime.interrupted") => {
                        self.feed.interrupt()?;
                        self.transcript.clear();
                    }
                    Some("realtime.transcript") => {
                        let text = event["data"]["text"].as_str().ok_or("invalid realtime transcript")?;
                        if self.transcript.len() + text.len() > 16_384 {
                            return Err("realtime transcript limit reached".into());
                        }
                        if !self.speaking {
                            self.transcript.push_str(text);
                        }
                    }
                    Some("realtime.turn") => self.turns += 1,
                    _ => return Err("unexpected realtime child event".into()),
                }
                Ok(())
            }
        }
    }

    pub fn stop(mut self) -> Result<(), String> {
        self.feed.close()?;
        let mut t = self.transport.take().ok_or("realtime session closed")?;
        t.send_text(json!({"type":"realtime.stop","data":{}}).to_string())?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match t.recv(Duration::from_millis(100))? {
                Some(Incoming::Text(raw)) => {
                    let event: Value = serde_json::from_str(&raw).map_err(|_| "invalid stop response")?;
                    if event == json!({"type":"realtime.stopped","data":{}}) {
                        return Ok(());
                    }
                }
                Some(Incoming::Closed) => break,
                _ => {}
            }
        }
        Err("realtime stop not acknowledged; child terminated".into())
    }

    pub fn abort(&mut self) {
        let _ = self.feed.close();
        self.transport.take();
        self.transcript.clear();
    }
}

impl Drop for RealtimeSession {
    fn drop(&mut self) {
        self.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_audio::PlaybackItem;

    #[test]
    fn owned_realtime_child_two_turns_and_stop() {
        assert!(RealtimeSession::start(Path::new("missing"), None, AudioConsent::Denied, AudioConsent::Approved, || false).is_err());
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let mut session = RealtimeSession::start(Path::new(&python), None, AudioConsent::Approved, AudioConsent::Approved, || false).unwrap();
        let feed = session.playback_feed();
        let deadline = Instant::now() + Duration::from_secs(10);
        for turn in 1..=2 {
            session.send_audio(&[0; CHUNK_BYTES]).unwrap();
            while session.turns < turn {
                assert!(Instant::now() < deadline);
                session.poll(Duration::from_millis(100)).unwrap();
            }
            assert_eq!(session.transcript, "Fixture reply.");
        }
        let PlaybackItem::Chunk(_, pcm) = feed.next().unwrap() else {
            panic!("missing fixture response");
        };
        assert_eq!(pcm, vec![0; CHUNK_BYTES]);
        assert!(matches!(feed.next().unwrap(), PlaybackItem::Empty));
        session.stop().unwrap();
        assert!(matches!(feed.next().unwrap(), PlaybackItem::Closed));
        eprintln!("owned realtime child: two fixture replies, interruption queue clear, stop acknowledged");
    }
}
