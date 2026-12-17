//! Consent-gated bounded duplex diagnostic over the actual owned LiveAgent.
//! No external model or screen. Hardware and fixture use the same pump.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{TryRecvError, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use freefall_client_core::backend::Capture;
use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::privacy::{self, CaptureScope};
use freefall_client_core::transport::{Incoming, Transport};
use serde_json::json;

use crate::audio::{AudioConsent, MAX_STREAM_CAPTURE, MAX_STREAM_PLAYBACK};
use crate::audio_stream::{CHUNK_BYTES, PlaybackQueue};
use crate::live_preview::{LivePhase, LivePreview};
use crate::owned_brain::OwnedBrain;

const SPEC: &str = "fake:windows-live-preview";
const CAPTURE_TIME: Duration = Duration::from_secs(5);
const PLAYBACK_TIME: Duration = Duration::from_secs(12);
const INPUT_CAPACITY: usize = 5;
const SCREEN_INTERVAL: Duration = Duration::from_secs(5);
const MAX_SCREEN_FRAMES: u32 = 60;
const MAX_SCREEN_BYTES: usize = 1 << 20;

enum Route<'a> {
    #[cfg(test)]
    Fixture,
    LocalDevice,
    Realtime(&'a crate::desktop_provider::PreparedProvider, bool, bool),
}

struct Cleanup<'a> {
    stop: &'a AtomicBool,
    queue: &'a PlaybackQueue,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.queue.close();
    }
}

pub fn run_local_device(
    python: &Path,
    microphone: AudioConsent,
    speaker: AudioConsent,
    cancelled: impl Fn() -> bool,
) -> Result<LivePreview, String> {
    run_duplex(
        python,
        microphone,
        speaker,
        Route::LocalDevice,
        cancelled,
        |_| {},
        |stop, emit| crate::win::audio::stream_capture(microphone, CAPTURE_TIME, || stop.load(Ordering::Acquire), emit),
        |_, queue| crate::win::audio::stream_playback(speaker, queue, PLAYBACK_TIME, || false),
    )
}

pub fn run_cloud_device(
    python: &Path,
    provider: &crate::desktop_provider::PreparedProvider,
    microphone: AudioConsent,
    speaker: AudioConsent,
    screen: crate::desktop_session::CaptureDecision,
    cancelled: impl Fn() -> bool,
    update: impl FnMut(&LivePreview),
) -> Result<LivePreview, String> {
    run_duplex(
        python,
        microphone,
        speaker,
        Route::Realtime(
            provider,
            false,
            screen == crate::desktop_session::CaptureDecision::Approved,
        ),
        cancelled,
        update,
        |stop, emit| {
            crate::win::audio::stream_capture(microphone, MAX_STREAM_CAPTURE, || stop.load(Ordering::Acquire), emit)
        },
        |_, queue| crate::win::audio::stream_playback(speaker, queue, MAX_STREAM_PLAYBACK, || false),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_duplex(
    python: &Path,
    microphone: AudioConsent,
    speaker: AudioConsent,
    route: Route<'_>,
    cancelled: impl Fn() -> bool,
    mut update: impl FnMut(&LivePreview),
    capture: impl FnOnce(&AtomicBool, &mut dyn FnMut(Vec<u8>) -> Result<(), String>) -> Result<(), String> + Send,
    playback: impl FnOnce(&AtomicBool, &PlaybackQueue) -> Result<(), String> + Send,
) -> Result<LivePreview, String> {
    if microphone != AudioConsent::Approved || speaker != AudioConsent::Approved || cancelled() {
        return Err("both local audio permissions are required".into());
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);
    let extended = matches!(&route, Route::Realtime(_, false, _));
    let screen = matches!(&route, Route::Realtime(_, false, true));
    let (owner, spec, mut state) = match route {
        #[cfg(test)]
        Route::Fixture => (
            OwnedBrain::spawn_live_fixture(python, port)?,
            SPEC,
            LivePreview::default(),
        ),
        Route::LocalDevice => (
            OwnedBrain::spawn_live_device(python, port)?,
            SPEC,
            LivePreview::default(),
        ),
        Route::Realtime(provider, fixture, screen) => {
            provider.live_disclosure()?;
            (
                OwnedBrain::spawn_realtime(python, port, provider, fixture, screen)?,
                provider.spec(),
                LivePreview::for_provider(provider.spec())?,
            )
        }
    };
    let mut transport = owner.into_transport(Duration::from_secs(20), &cancelled)?;
    if cancelled() {
        return Err("local Live startup cancelled".into());
    }
    transport.send_text(
        json!({"type":"session.create","data":{
            "mode":"dry-run","modes":["dry-run"],"platform":"windows","input_backend":"dry-run",
            "displays":[{"id":1}]
        }})
        .to_string(),
    )?;
    let mut start_data = json!({"provider":spec,"speak":true});
    if screen {
        start_data["screen"] = json!(true);
    }
    transport.send_text(json!({"type":"live.start","data":start_data}).to_string())?;
    let deadline = Instant::now() + Duration::from_secs(22);
    while state.phase == LivePhase::Starting {
        if cancelled() || Instant::now() >= deadline {
            return Err("local Live startup cancelled or timed out".into());
        }
        match transport.recv(Duration::from_millis(50))? {
            Some(Incoming::Text(text)) => state.text(&text)?,
            Some(_) => return Err("unexpected Live startup data".into()),
            None => {}
        }
    }
    if state.phase != LivePhase::Listening || cancelled() {
        return Err("local Live session not active".into());
    }
    update(&state);
    let stop = AtomicBool::new(false);
    let queue = PlaybackQueue::default();
    let (tx, rx) = sync_channel::<Vec<u8>>(INPUT_CAPACITY);
    let (screen_tx, screen_rx) = sync_channel::<Vec<u8>>(1);
    thread::scope(|scope| {
        let cleanup = Cleanup {
            stop: &stop,
            queue: &queue,
        };
        let stop_ref = &stop;
        let queue_ref = &queue;
        let capture_thread = scope.spawn(move || {
            capture(stop_ref, &mut |pcm| {
                if stop_ref.load(Ordering::Acquire) {
                    return Err("capture stopped".into());
                }
                if pcm.len() != CHUNK_BYTES {
                    return Err("invalid Live capture chunk".into());
                }
                tx.try_send(pcm)
                    .map_err(|_| "Live capture queue unavailable or full".into())
            })
        });
        let playback_thread = scope.spawn(move || playback(stop_ref, queue_ref));
        let screen_thread = screen.then(|| {
            scope.spawn(move || {
                let _apartment = crate::desktop_runtime::Apartment::enter()?;
                let mut capture = crate::win::capture::WinCapture::primary_only(None)?;
                let bounds = capture.display_bounds(1).ok_or("primary display unavailable")?;
                let plan = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &[])
                    .map_err(|_| "screen scope unavailable")?;
                while !stop_ref.load(Ordering::Acquire) {
                    let frame = capture.grab(1, &plan)?;
                    if frame.owner.is_some() || frame.jpeg.is_empty() || frame.jpeg.len() > MAX_SCREEN_BYTES {
                        return Err("invalid Live screen frame".into());
                    }
                    if stop_ref.load(Ordering::Acquire) {
                        break;
                    }
                    match screen_tx.try_send(frame.jpeg) {
                        Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                    }
                    let until = Instant::now() + SCREEN_INTERVAL;
                    while !stop_ref.load(Ordering::Acquire) && Instant::now() < until {
                        thread::sleep(Duration::from_millis(50));
                    }
                }
                Ok::<(), String>(())
            })
        });
        let outcome: Result<(), String> = (|| {
            let start = Instant::now();
            let deadline = start + Duration::from_secs(if extended { 310 } else { 10 });
            let mut seq = 0u32;
            let mut screen_seq = 0u32;
            let mut last_screen: Option<Instant> = None;
            let mut capture_end = None;
            let mut generation = state.voice_generation();
            loop {
                if cancelled() || Instant::now() >= deadline {
                    return Err("local Live cancelled or timed out".into());
                }
                if playback_thread.is_finished() {
                    return Err("Live playback ended early".into());
                }
                match rx.try_recv() {
                    Ok(pcm) => {
                        if cancelled() {
                            return Err("local Live cancelled".into());
                        }
                        seq += 1;
                        if seq > if extended { 3000 } else { 150 } {
                            return Err("Live capture limit exceeded".into());
                        }
                        transport.send_binary(media::encode(
                            MediaKind::AudioIn,
                            start.elapsed().as_secs_f64(),
                            seq,
                            &pcm,
                        ))?;
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => {
                        capture_end.get_or_insert_with(Instant::now);
                    }
                }
                if cancelled() {
                    return Err("local Live cancelled".into());
                }
                if screen {
                    if screen_thread.as_ref().is_some_and(|worker| worker.is_finished()) {
                        return Err("Live screen capture ended early".into());
                    }
                    if screen_seq < MAX_SCREEN_FRAMES
                        && last_screen.is_none_or(|last| last.elapsed() >= SCREEN_INTERVAL)
                        && let Ok(jpeg) = screen_rx.try_recv()
                    {
                        if cancelled() {
                            return Err("Live screen sharing cancelled".into());
                        }
                        screen_seq += 1;
                        transport.send_binary(media::encode(
                            MediaKind::ScreenFrame,
                            start.elapsed().as_secs_f64(),
                            screen_seq,
                            &jpeg,
                        ))?;
                        last_screen = Some(Instant::now());
                    }
                }
                match transport.recv(Duration::from_millis(15))? {
                    Some(Incoming::Text(text)) => {
                        state.text(&text)?;
                        update(&state);
                    }
                    Some(Incoming::Binary(bytes)) => state.voice(&bytes)?,
                    Some(Incoming::Closed) => return Err("local Live child closed".into()),
                    None => {}
                }
                if cancelled() {
                    return Err("local Live cancelled".into());
                }
                if state.voice_generation() != generation {
                    queue.interrupt()?;
                    generation = state.voice_generation();
                }
                while let Some(pcm) = state.pop_voice() {
                    let epoch = queue.generation()?.ok_or("Live playback queue closed")?;
                    for part in pcm.chunks(CHUNK_BYTES) {
                        queue.push(epoch, part.to_vec())?;
                    }
                }
                let drain = Duration::from_millis(if extended { 5000 } else { 900 });
                if capture_end.is_some_and(|end| end.elapsed() >= drain) {
                    break;
                }
            }
            // End devices before sending the stop event. Late media cannot
            // enter playback, even during the acknowledgement wait.
            stop.store(true, Ordering::Release);
            queue.close();
            state.stop();
            transport.send_text(json!({"type":"live.stop","data":{}}).to_string())?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while state.phase != LivePhase::Closed {
                if cancelled() || Instant::now() >= deadline {
                    return Err("Live stop acknowledgement unavailable".into());
                }
                match transport.recv(Duration::from_millis(50))? {
                    Some(Incoming::Text(text)) => state.text(&text)?,
                    Some(Incoming::Binary(bytes)) => state.voice(&bytes)?,
                    Some(Incoming::Closed) => return Err("Live closed without acknowledgement".into()),
                    None => {}
                }
            }
            Ok(())
        })();
        drop(cleanup);
        drop(transport);
        let capture_result = capture_thread.join().map_err(|_| "Live capture worker failed")?;
        let playback_result = playback_thread.join().map_err(|_| "Live playback worker failed")?;
        let screen_result = screen_thread.map(|worker| worker.join().map_err(|_| "Live screen worker failed"));
        outcome?;
        if let Some(result) = screen_result {
            result??;
        }
        capture_result?;
        playback_result?;
        update(&state);
        Ok(state)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denial_precedes_child_or_devices() {
        assert!(
            run_local_device(
                Path::new("missing"),
                AudioConsent::Denied,
                AudioConsent::Approved,
                || false
            )
            .is_err()
        );
    }

    #[test]
    fn owned_cloud_relay_with_mock_devices_and_no_external_connection() {
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let provider = crate::desktop_provider::PreparedProvider::test_live_selection();
        let mut updates = 0;
        let result = run_duplex(
            Path::new(&python),
            AudioConsent::Approved,
            AudioConsent::Approved,
            Route::Realtime(&provider, true, false),
            || false,
            |_| updates += 1,
            |_, emit| {
                emit(vec![0; CHUNK_BYTES])?;
                thread::sleep(Duration::from_millis(300));
                Ok(())
            },
            |stop, queue| {
                while !stop.load(Ordering::Acquire) {
                    let Some(epoch) = queue.generation()? else {
                        break;
                    };
                    let _ = queue.pop(epoch)?;
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.phase, LivePhase::Closed);
        assert_eq!(result.final_replies, 1);
        assert_eq!(result.voice_frames, 1);
        assert!(updates >= 3);
    }

    #[test]
    fn same_duplex_pump_with_mock_devices() {
        let Ok(python) = std::env::var("FREEFALL_PYTHON") else {
            eprintln!("skipped: FREEFALL_PYTHON not configured");
            return;
        };
        let result = run_duplex(
            Path::new(&python),
            AudioConsent::Approved,
            AudioConsent::Approved,
            Route::Fixture,
            || false,
            |_| {},
            |stop, emit| {
                let tone = 2000i16.to_le_bytes().repeat(2400);
                for _ in 0..2 {
                    for pcm in [
                        tone.clone(),
                        vec![0; CHUNK_BYTES],
                        vec![0; CHUNK_BYTES],
                        vec![0; CHUNK_BYTES],
                        vec![0; CHUNK_BYTES],
                    ] {
                        if stop.load(Ordering::Acquire) {
                            return Err("mock capture stopped".into());
                        }
                        emit(pcm)?;
                        thread::sleep(Duration::from_millis(100));
                    }
                    thread::sleep(Duration::from_millis(300));
                }
                Ok(())
            },
            |stop, queue| {
                while !stop.load(Ordering::Acquire) {
                    let Some(epoch) = queue.generation()? else {
                        break;
                    };
                    let _ = queue.pop(epoch)?;
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.phase, LivePhase::Closed);
        assert_eq!(result.final_replies, 2);
        assert_eq!(result.voice_frames, 2);
        assert_eq!(result.interruptions, 1);
    }
}
