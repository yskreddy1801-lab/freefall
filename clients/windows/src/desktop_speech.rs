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
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|_| "speech worker startup")?;
    let port = listener.local_addr().map_err(|_| "speech worker startup")?.port();
    drop(listener);
    let owner = OwnedBrain::spawn_speech(python, port, fixture).map_err(|_| "speech worker startup")?;
    let connection = owner.into_transport(Duration::from_secs(20), &cancelled);
    let mut transport = connection.map_err(|_| "speech worker startup")?;
    if cancelled() {
        return Err("local transcription cancelled".into());
    }
    let begin = json!({"type":"speech.begin","data":{"rate":24000}}).to_string();
    transport.send_text(begin).map_err(|_| "speech worker transport")?;
    for (i, chunk) in pcm.chunks().enumerate() {
        if cancelled() {
            return Err("local transcription cancelled".into());
        }
        let packet = media::encode(MediaKind::AudioIn, i as f64, i as u32 + 1, chunk);
        transport.send_binary(packet).map_err(|_| "speech worker transport")?;
    }
    if cancelled() {
        return Err("local transcription cancelled".into());
    }
    let end = json!({"type":"input.audio.end","data":{}}).to_string();
    transport.send_text(end).map_err(|_| "speech worker transport")?;
    // The worker bounds verification, model loading and decoding separately.
    // Leave a small allowance for its final response, not an unbounded wait.
    let deadline = Instant::now() + Duration::from_secs(270);
    while Instant::now() < deadline && !cancelled() {
        let incoming = transport
            .recv(Duration::from_millis(100))
            .map_err(|_| "speech worker transport")?;
        match incoming {
            Some(Incoming::Text(text)) => {
                if cancelled() {
                    return Err("local transcription cancelled".into());
                }
                let event: serde_json::Value =
                    serde_json::from_str(&text).map_err(|_| "speech worker invalid response")?;
                if event["type"] == "speech.error" {
                    // Only acceptance-test output receives the bounded symbolic
                    // stack summary; the desktop still displays a fixed error.
                    #[cfg(test)]
                    if let Some(diagnostics) = event["data"]["diagnostics"].as_array() {
                        for frame in diagnostics.iter().take(32).filter_map(serde_json::Value::as_str) {
                            if frame.len() <= 220
                                && frame
                                    .bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_.<>:".contains(&b))
                            {
                                eprintln!("Speech model load stack: {frame}");
                            }
                        }
                    }
                    return Err(speech_error(&event).into());
                }
                if event["type"] != "speech.result" {
                    return Err("speech worker invalid response".into());
                }
                let transcript = event["data"]["text"].as_str().ok_or("invalid transcript")?;
                if transcript.len() > 16_384 {
                    return Err("local transcript too large".into());
                }
                return Ok(transcript.to_owned());
            }
            Some(_) => return Err("speech worker transport".into()),
            None => {}
        }
    }
    Err("speech worker deadline".into())
}

fn speech_error(event: &serde_json::Value) -> &'static str {
    match event["data"]["code"].as_str() {
        Some("audio_timeout") => "speech audio timeout",
        Some("audio_invalid") => "speech audio invalid",
        Some("model_unavailable") => "speech model unavailable",
        Some("model_verify_timeout") => "speech model verification timeout",
        Some("model_load_timeout") => "speech model load timeout",
        Some("model_load_failed") => "speech model load failed",
        Some("inference_timeout") => "speech inference timeout",
        Some("inference_failed") => "speech inference failed",
        _ => "speech worker invalid response",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn speech_error_only_accepts_fixed_codes() {
        assert_eq!(
            speech_error(&json!({"data":{"code":"inference_timeout"}})),
            "speech inference timeout"
        );
        assert_eq!(
            speech_error(&json!({"data":{"code":"private path or unexpected detail"}})),
            "speech worker invalid response"
        );
    }

    #[test]
    #[ignore = "requires a separately downloaded, verified Whisper small model"]
    fn owned_speech_child_roundtrip_with_model() {
        let python = PathBuf::from(std::env::var("FREEFALL_PYTHON").expect("installed Python required"));
        // Deterministic synthetic spoken words, not a tone or private
        // recording. Use the exact PCM fixture in both direct and IPC tests.
        let pcm = LocalPcm::new(include_bytes!("../tests/fixtures/speech-hello-world.pcm").to_vec()).unwrap();
        let start = Instant::now();
        let result = transcribe(&python, &pcm, AudioConsent::Approved, || false);
        let text = result
            .expect("installed speech inference roundtrip failed")
            .to_lowercase();
        assert!(
            text.contains("hello") && text.contains("world"),
            "installed model did not recognize the expected fixture words"
        );
        eprintln!("Local synthetic speech inference roundtrip: {:?}", start.elapsed());
    }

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
