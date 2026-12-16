//! One-shot authenticated local speech request. No planner or cloud session.

use std::path::Path;
use std::time::{Duration, Instant};

use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::transport::{Incoming, Transport};
use serde_json::json;

use crate::audio::{AudioConsent, LocalPcm};
use crate::owned_brain::OwnedBrain;

pub(crate) fn transcribe(
    python: &Path,
    pcm: &LocalPcm,
    consent: AudioConsent,
    cancelled: impl Fn() -> bool,
) -> Result<String, String> {
    request(python, pcm, consent, cancelled, false)
}

fn request(
    python: &Path,
    pcm: &LocalPcm,
    consent: AudioConsent,
    cancelled: impl Fn() -> bool,
    fixture: bool,
) -> Result<String, String> {
    if consent != AudioConsent::Approved || cancelled() {
        return Err("local transcription not approved or cancelled".into());
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    let owner = OwnedBrain::spawn_speech(python, port, fixture)?;
    let mut transport = owner.into_transport(Duration::from_secs(20), &cancelled)?;
    if cancelled() {
        return Err("local transcription cancelled".into());
    }
    transport.send_text(json!({"type":"speech.begin","data":{"rate":24000}}).to_string())?;
    for (i, chunk) in pcm.chunks().enumerate() {
        if cancelled() {
            return Err("local transcription cancelled".into());
        }
        transport.send_binary(media::encode(MediaKind::AudioIn, i as f64, i as u32 + 1, chunk))?;
    }
    if cancelled() {
        return Err("local transcription cancelled".into());
    }
    transport.send_text(json!({"type":"input.audio.end","data":{}}).to_string())?;
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline && !cancelled() {
        match transport.recv(Duration::from_millis(100))? {
            Some(Incoming::Text(text)) => {
                if cancelled() {
                    return Err("local transcription cancelled".into());
                }
                let event: serde_json::Value =
                    serde_json::from_str(&text).map_err(|_| "invalid local speech response")?;
                if event["type"] != "speech.result" {
                    return Err("local transcription failed; verify installed speech model".into());
                }
                let transcript = event["data"]["text"].as_str().ok_or("invalid transcript")?;
                if transcript.len() > 16_384 {
                    return Err("local transcript too large".into());
                }
                return Ok(transcript.to_owned());
            }
            Some(_) => return Err("local speech child closed or sent unexpected data".into()),
            None => {}
        }
    }
    Err("local transcription cancelled or timed out".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn owned_speech_child_roundtrip_without_model_or_microphone() {
        let pcm = LocalPcm::new(vec![0; 48_004]).unwrap();
        assert!(transcribe(Path::new("missing"), &pcm, AudioConsent::Denied, || false).is_err());
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let python = PathBuf::from(python);
        let result = request(&python, &pcm, AudioConsent::Approved, || false, true).unwrap();
        assert_eq!(result, "local speech transport fixture");
    }
}
