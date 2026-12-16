//! Bounded local recording/playback using shared-mode WASAPI.
//! Call on a dedicated worker, never the GUI thread. No cloud, loopback,
//! file output or automatic microphone startup. Device failures are terminal.

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, EDataFlow, IAudioCaptureClient,
    IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eCapture, eMultimedia,
    eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};

use crate::audio::{AudioConsent, LocalPcm, SAMPLE_RATE, recording_bytes, streaming_bytes};
use crate::audio_stream::{CHUNK_BYTES, Chunker, PlaybackQueue};

const POLL: Duration = Duration::from_millis(10);
const STALL: Duration = Duration::from_secs(2);
const BUFFER_DURATION_100NS: i64 = 1_000_000;

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self, String> {
        // SAFETY: this function is called on the audio owner thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|_| "audio COM initialization failed")?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: balance successful CoInitializeEx on the same thread,
        // after all audio client/service references are released.
        unsafe { CoUninitialize() };
    }
}

fn cancelled(check: &impl Fn() -> bool) -> Result<(), String> {
    if check() { Err("audio cancelled".into()) } else { Ok(()) }
}

fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 1, // WAVE_FORMAT_PCM
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    }
}

fn open(flow: EDataFlow) -> Result<IAudioClient, String> {
    // SAFETY: COM is initialized on this thread; format is a valid PCM
    // description, and the interface references stay on the owner thread.
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|_| "audio device enumeration unavailable")?;
        let device = enumerator
            .GetDefaultAudioEndpoint(flow, eMultimedia)
            .map_err(|_| "default audio device unavailable")?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|_| "audio device activation failed")?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION_100NS,
                0,
                &format(),
                None,
            )
            .map_err(|_| "audio device does not accept 24 kHz mono PCM")?;
        Ok(client)
    }
}

/// Stop/reset on all exits, including cancellation and native errors.
struct Stream(IAudioClient);

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: same initialized owner thread, no outstanding packet.
        unsafe {
            let _ = self.0.Stop();
            let _ = self.0.Reset();
        }
    }
}

/// Record only after explicit microphone approval. Cancellation discards
/// the entire recording. No partial sample buffer is returned on error.
/// The OS may reject access or a device may disappear; never auto-switch.
pub fn record_local(consent: AudioConsent, duration: Duration, stop: impl Fn() -> bool) -> Result<LocalPcm, String> {
    record_until_release(consent, duration, stop, || false)
}

/// Release is a successful finish, distinct from cancellation. A release
/// before startup or before the first packet returns no recording.
pub fn record_until_release(
    consent: AudioConsent,
    duration: Duration,
    stop: impl Fn() -> bool,
    released: impl Fn() -> bool,
) -> Result<LocalPcm, String> {
    let wanted = recording_bytes(consent, duration)?;
    let mut pcm = Vec::with_capacity(wanted);
    capture_packets(wanted, duration, stop, released, |packet| {
        pcm.extend_from_slice(packet);
        Ok(())
    })?;
    LocalPcm::new(pcm)
}

/// Deliver 100 ms chunks as they arrive, not after accumulating the
/// recording. The callback must be nonblocking; backpressure is terminal.
/// Streaming uses a separate bounded duration policy.
pub fn stream_capture(
    consent: AudioConsent,
    duration: Duration,
    stop: impl Fn() -> bool,
    emit: impl FnMut(Vec<u8>) -> Result<(), String>,
) -> Result<(), String> {
    let wanted = streaming_bytes(consent, duration)?;
    if wanted % CHUNK_BYTES != 0 {
        return Err("stream duration must align to 100 ms audio chunks".into());
    }
    let mut chunker = Chunker::default();
    let mut emit = emit;
    capture_packets(
        wanted,
        duration,
        stop,
        || false,
        |packet| chunker.feed(packet, &mut emit),
    )
}

fn capture_packets(
    wanted: usize,
    duration: Duration,
    stop: impl Fn() -> bool,
    released: impl Fn() -> bool,
    mut emit: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    cancelled(&stop)?;
    if released() {
        return Err("push-to-talk released before recording started".into());
    }
    let _apartment = Apartment::enter()?;
    let stream = Stream(open(eCapture)?);
    // SAFETY: the shared capture stream was initialized on this thread.
    let capture: IAudioCaptureClient =
        unsafe { stream.0.GetService() }.map_err(|_| "microphone service unavailable")?;
    let capacity = unsafe { stream.0.GetBufferSize() }.map_err(|_| "microphone buffer unavailable")?;
    cancelled(&stop)?;
    if released() {
        return Err("push-to-talk released before recording started".into());
    }
    unsafe { stream.0.Start() }.map_err(|_| "microphone start failed")?;
    let mut sent = 0usize;
    let deadline = Instant::now() + duration + STALL;
    while sent < wanted {
        cancelled(&stop)?;
        if released() {
            break;
        }
        if Instant::now() >= deadline {
            return Err("microphone recording timed out".into());
        }
        // SAFETY: capture packet queries and release are on one thread.
        let next = unsafe { capture.GetNextPacketSize() }.map_err(|_| "microphone packet query failed")?;
        if next == 0 {
            std::thread::sleep(POLL);
            continue;
        }
        let mut data = std::ptr::null_mut();
        let mut frames = 0;
        let mut flags = 0;
        // SAFETY: valid writable outputs. Successful nonempty packet is
        // released before returning, including malformed-packet paths.
        unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
            .map_err(|_| "microphone packet read failed")?;
        if frames == 0 {
            unsafe { capture.ReleaseBuffer(0) }.map_err(|_| "microphone packet release failed")?;
            std::thread::sleep(POLL);
            continue;
        }
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let discontinuous = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 && sent != 0;
        let valid = frames <= capacity && (silent || !data.is_null()) && !discontinuous;
        let packet = if valid {
            let count = (frames as usize * 2).min(wanted - sent);
            if silent {
                vec![0; count]
            } else {
                // SAFETY: packet is valid until ReleaseBuffer and count
                // is at most the returned frame count times block alignment.
                unsafe { std::slice::from_raw_parts(data, count) }.to_vec()
            }
        } else {
            Vec::new()
        };
        unsafe { capture.ReleaseBuffer(frames) }.map_err(|_| "microphone packet release failed")?;
        if !valid {
            return Err("invalid or discontinuous microphone packet".into());
        }
        cancelled(&stop)?;
        // The device packet is released before calling user code.
        // Larger endpoint packets are split before passing to the chunker.
        for part in packet.chunks(48_000) {
            cancelled(&stop)?;
            emit(part)?;
            sent += part.len();
        }
    }
    cancelled(&stop)?;
    unsafe { stream.0.Stop() }.map_err(|_| "microphone stop failed")?;
    Ok(())
}

/// Play one bounded recording on the default render endpoint, with explicit
/// approval separate from recording. Cancel discards queued device audio.
pub fn play_local(consent: AudioConsent, pcm: &LocalPcm, stop: impl Fn() -> bool) -> Result<(), String> {
    if consent != AudioConsent::Approved {
        return Err("local audio playback not approved".into());
    }
    cancelled(&stop)?;
    let _apartment = Apartment::enter()?;
    let stream = Stream(open(eRender)?);
    let render: IAudioRenderClient =
        unsafe { stream.0.GetService() }.map_err(|_| "audio render service unavailable")?;
    let capacity = unsafe { stream.0.GetBufferSize() }.map_err(|_| "audio render buffer unavailable")?;
    if capacity == 0 {
        return Err("empty audio render buffer".into());
    }
    let deadline = Instant::now() + pcm.duration() + STALL;
    let mut offset = 0usize;
    let mut started = false;
    while offset < pcm.bytes().len() {
        cancelled(&stop)?;
        if Instant::now() >= deadline {
            return Err("audio playback timed out".into());
        }
        let padding = unsafe { stream.0.GetCurrentPadding() }.map_err(|_| "audio render padding unavailable")?;
        let free = capacity.checked_sub(padding).ok_or("invalid audio render padding")?;
        let frames = free.min(((pcm.bytes().len() - offset) / 2) as u32);
        if frames == 0 {
            std::thread::sleep(POLL);
            continue;
        }
        // SAFETY: requested frames fit the endpoint's available capacity.
        let data = unsafe { render.GetBuffer(frames) }.map_err(|_| "audio render packet unavailable")?;
        if data.is_null() {
            let _ = unsafe { render.ReleaseBuffer(0, 0) };
            return Err("invalid audio render packet".into());
        }
        let count = frames as usize * 2;
        // SAFETY: source and endpoint buffers are distinct, valid for count.
        unsafe { std::ptr::copy_nonoverlapping(pcm.bytes()[offset..].as_ptr(), data, count) };
        unsafe { render.ReleaseBuffer(frames, 0) }.map_err(|_| "audio render packet release failed")?;
        offset += count;
        if !started {
            cancelled(&stop)?;
            unsafe { stream.0.Start() }.map_err(|_| "audio playback start failed")?;
            started = true;
        }
    }
    loop {
        cancelled(&stop)?;
        if unsafe { stream.0.GetCurrentPadding() }.map_err(|_| "audio drain failed")? == 0 {
            break;
        }
        if Instant::now() >= deadline {
            return Err("audio drain timed out".into());
        }
        std::thread::sleep(POLL);
    }
    unsafe { stream.0.Stop() }.map_err(|_| "audio playback stop failed".to_owned())
}

/// Persistent shared-mode output for bounded Live packets. On interruption,
/// discard the partially submitted packet and stop/reset the device before
/// accepting the next generation. A driver call may delay cancellation.
pub fn stream_playback(
    consent: AudioConsent,
    queue: &PlaybackQueue,
    duration: Duration,
    stop: impl Fn() -> bool,
) -> Result<(), String> {
    if consent != AudioConsent::Approved || duration.is_zero() || duration > crate::audio::MAX_STREAM_PLAYBACK {
        return Err("stream playback requires approval and a bounded duration".into());
    }
    cancelled(&stop)?;
    let Some(mut epoch) = queue.generation()? else {
        return Ok(());
    };
    let _apartment = Apartment::enter()?;
    let stream = Stream(open(eRender)?);
    let render: IAudioRenderClient =
        unsafe { stream.0.GetService() }.map_err(|_| "audio render service unavailable")?;
    let capacity = unsafe { stream.0.GetBufferSize() }.map_err(|_| "audio render buffer unavailable")?;
    if capacity == 0 {
        return Err("empty streaming render buffer".into());
    }
    let deadline = Instant::now() + duration;
    let mut started = false;
    let mut packet = Vec::new();
    let mut offset = 0usize;
    while Instant::now() < deadline {
        let Some(current) = queue.generation()? else {
            return Ok(());
        };
        cancelled(&stop)?;
        if current != epoch {
            if started {
                unsafe { stream.0.Stop() }.map_err(|_| "stream interruption stop failed")?;
            }
            unsafe { stream.0.Reset() }.map_err(|_| "stream interruption reset failed")?;
            started = false;
            packet.clear();
            offset = 0;
            epoch = current;
        }
        if offset == packet.len() {
            let Some(next) = queue.pop(epoch)? else {
                std::thread::sleep(POLL);
                continue;
            };
            packet = next;
            offset = 0;
        }
        let padding = unsafe { stream.0.GetCurrentPadding() }.map_err(|_| "stream render padding unavailable")?;
        let free = capacity
            .checked_sub(padding)
            .ok_or("invalid streaming render padding")?;
        let frames = free.min(((packet.len() - offset) / 2) as u32);
        if frames == 0 {
            std::thread::sleep(POLL);
            continue;
        }
        cancelled(&stop)?;
        if queue.generation()? != Some(epoch) {
            continue;
        }
        // SAFETY: requested frames fit the available render buffer.
        let data = unsafe { render.GetBuffer(frames) }.map_err(|_| "stream render packet unavailable")?;
        if data.is_null() {
            let _ = unsafe { render.ReleaseBuffer(0, 0) };
            return Err("invalid streaming render packet".into());
        }
        let count = frames as usize * 2;
        // SAFETY: both distinct buffers contain at least count bytes.
        unsafe { std::ptr::copy_nonoverlapping(packet[offset..].as_ptr(), data, count) };
        unsafe { render.ReleaseBuffer(frames, 0) }.map_err(|_| "stream render packet release failed")?;
        offset += count;
        // Interrupt may have raced with the write. Do not start playback of
        // a stale generation; the next iteration resets the endpoint.
        if !started && queue.generation()? == Some(epoch) {
            cancelled(&stop)?;
            unsafe { stream.0.Start() }.map_err(|_| "stream playback start failed")?;
            started = true;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denial_and_cancellation_precede_device_access() {
        assert!(record_local(AudioConsent::Denied, Duration::from_secs(1), || false).is_err());
        assert!(record_local(AudioConsent::Approved, Duration::from_secs(1), || true).is_err());
        assert!(record_until_release(AudioConsent::Approved, Duration::from_secs(1), || false, || true).is_err());
        let pcm = LocalPcm::new(vec![0; 4800]).unwrap();
        assert!(play_local(AudioConsent::Denied, &pcm, || false).is_err());
        assert!(play_local(AudioConsent::Approved, &pcm, || true).is_err());
        assert!(
            stream_capture(
                AudioConsent::Denied,
                Duration::from_secs(1),
                || false,
                |_| panic!("denied")
            )
            .is_err()
        );
        assert!(
            stream_capture(
                AudioConsent::Approved,
                Duration::from_secs(1),
                || true,
                |_| panic!("cancelled")
            )
            .is_err()
        );
        let queue = PlaybackQueue::default();
        assert!(stream_playback(AudioConsent::Denied, &queue, Duration::from_secs(1), || false).is_err());
        assert!(stream_playback(AudioConsent::Approved, &queue, Duration::from_secs(1), || true).is_err());
    }

    #[test]
    fn pcm_format_matches_wire_contract() {
        let f = format();
        let (channels, rate, align, bits) = (f.nChannels, f.nSamplesPerSec, f.nBlockAlign, f.wBitsPerSample);
        assert_eq!((channels, rate, align, bits), (1, 24_000, 2, 16));
    }
}
