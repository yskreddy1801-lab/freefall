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

use crate::audio::{AudioConsent, LocalPcm, SAMPLE_RATE, recording_bytes};
use crate::live_audio::{Packetizer, PlaybackFeed, PlaybackItem};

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
    let mut pcm = Vec::new();
    capture_packets(consent, duration, &stop, &released, |packet| {
        pcm.extend_from_slice(packet);
        Ok(())
    })?;
    LocalPcm::new(pcm)
}

/// Stream 100 ms PCM blocks to a nonblocking local sink. A final shorter
/// block is emitted on successful release only. No cloud transport here.
pub fn stream_record_local(
    consent: AudioConsent,
    duration: Duration,
    stop: impl Fn() -> bool,
    released: impl Fn() -> bool,
    mut sink: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let mut packetizer = Packetizer::default();
    capture_packets(consent, duration, &stop, &released, |packet| {
        packetizer.push(packet, &mut sink)
    })?;
    cancelled(&stop)?;
    packetizer.finish(sink)
}

fn capture_packets(
    consent: AudioConsent,
    duration: Duration,
    stop: &impl Fn() -> bool,
    released: &impl Fn() -> bool,
    mut sink: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    let wanted = recording_bytes(consent, duration)?;
    cancelled(stop)?;
    if released() {
        return Err("push-to-talk released before recording started".into());
    }
    let _apartment = Apartment::enter()?;
    let stream = Stream(open(eCapture)?);
    // SAFETY: the shared capture stream was initialized on this thread.
    let capture: IAudioCaptureClient =
        unsafe { stream.0.GetService() }.map_err(|_| "microphone service unavailable")?;
    let capacity = unsafe { stream.0.GetBufferSize() }.map_err(|_| "microphone buffer unavailable")?;
    cancelled(stop)?;
    if released() {
        return Err("push-to-talk released before recording started".into());
    }
    unsafe { stream.0.Start() }.map_err(|_| "microphone start failed")?;
    let mut captured = 0;
    let deadline = Instant::now() + duration + STALL;
    while captured < wanted {
        cancelled(stop)?;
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
        let discontinuous = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0 && captured != 0;
        let valid = frames <= capacity && (silent || !data.is_null()) && !discontinuous;
        let mut packet = Vec::new();
        if valid {
            let count = (frames as usize * 2).min(wanted - captured);
            if silent {
                packet.resize(count, 0);
            } else {
                // SAFETY: packet is valid until ReleaseBuffer and count
                // is at most the returned frame count times block alignment.
                packet.extend_from_slice(unsafe { std::slice::from_raw_parts(data, count) });
            }
        }
        unsafe { capture.ReleaseBuffer(frames) }.map_err(|_| "microphone packet release failed")?;
        if !valid {
            return Err("invalid or discontinuous microphone packet".into());
        }
        cancelled(stop)?;
        if released() {
            break;
        }
        captured += packet.len();
        sink(&packet)?;
    }
    cancelled(stop)?;
    unsafe { stream.0.Stop() }.map_err(|_| "microphone stop failed")?;
    if captured == 0 {
        return Err("no audio recorded".into());
    }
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

/// Persistent local render endpoint. A generation change drops pending
/// bytes and stops/resets the WASAPI buffer before resuming. Stop closes
/// the feed. This is a bounded diagnostic primitive, not yet a Live UI.
pub fn play_stream_local(consent: AudioConsent, feed: &PlaybackFeed, stop: impl Fn() -> bool) -> Result<(), String> {
    if consent != AudioConsent::Approved {
        return Err("streaming audio playback not approved".into());
    }
    cancelled(&stop)?;
    let result = render_stream(feed, &stop);
    let _ = feed.close();
    result
}

fn render_stream(feed: &PlaybackFeed, stop: &impl Fn() -> bool) -> Result<(), String> {
    let _apartment = Apartment::enter()?;
    let stream = Stream(open(eRender)?);
    let render: IAudioRenderClient =
        unsafe { stream.0.GetService() }.map_err(|_| "audio render service unavailable")?;
    let capacity = unsafe { stream.0.GetBufferSize() }.map_err(|_| "audio render buffer unavailable")?;
    if capacity == 0 {
        return Err("empty audio render buffer".into());
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut epoch = feed.epoch()?;
    let mut pending = Vec::new();
    let mut offset = 0;
    let mut started = false;
    loop {
        cancelled(stop)?;
        if Instant::now() >= deadline {
            return Err("local streaming playback time limit reached".into());
        }
        let current = feed.epoch()?;
        if current != epoch {
            pending.clear();
            offset = 0;
            if started {
                unsafe { stream.0.Stop() }.map_err(|_| "audio interruption stop failed")?;
            }
            unsafe { stream.0.Reset() }.map_err(|_| "audio interruption reset failed")?;
            started = false;
            epoch = current;
        }
        if offset == pending.len() {
            match feed.next()? {
                PlaybackItem::Closed => return Ok(()),
                PlaybackItem::Empty => {
                    std::thread::sleep(POLL);
                    continue;
                }
                PlaybackItem::Chunk(generation, pcm) if generation == epoch => {
                    pending = pcm;
                    offset = 0;
                }
                PlaybackItem::Chunk(_, _) => continue,
            }
        }
        let padding = unsafe { stream.0.GetCurrentPadding() }.map_err(|_| "audio render padding unavailable")?;
        let free = capacity.checked_sub(padding).ok_or("invalid audio render padding")?;
        let frames = free.min(((pending.len() - offset) / 2) as u32);
        if frames == 0 {
            std::thread::sleep(POLL);
            continue;
        }
        cancelled(stop)?;
        if feed.epoch()? != epoch {
            continue;
        }
        // SAFETY: request fits the available endpoint capacity.
        let data = unsafe { render.GetBuffer(frames) }.map_err(|_| "audio render packet unavailable")?;
        if data.is_null() {
            let _ = unsafe { render.ReleaseBuffer(0, 0) };
            return Err("invalid audio render packet".into());
        }
        let count = frames as usize * 2;
        // SAFETY: distinct buffers, both valid for count; no fallible calls
        // between acquisition and release other than ReleaseBuffer itself.
        unsafe { std::ptr::copy_nonoverlapping(pending[offset..].as_ptr(), data, count) };
        unsafe { render.ReleaseBuffer(frames, 0) }.map_err(|_| "audio render packet release failed")?;
        offset += count;
        cancelled(stop)?;
        if feed.epoch()? != epoch {
            continue;
        }
        if !started {
            unsafe { stream.0.Start() }.map_err(|_| "audio playback start failed")?;
            started = true;
        }
    }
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
        let feed = PlaybackFeed::default();
        assert!(play_stream_local(AudioConsent::Denied, &feed, || false).is_err());
        assert!(play_stream_local(AudioConsent::Approved, &feed, || true).is_err());
        assert!(
            stream_record_local(
                AudioConsent::Denied,
                Duration::from_secs(1),
                || false,
                || false,
                |_| Ok(())
            )
            .is_err()
        );
    }

    #[test]
    fn pcm_format_matches_wire_contract() {
        let f = format();
        let (channels, rate, align, bits) = (f.nChannels, f.nSamplesPerSec, f.nBlockAlign, f.wBitsPerSample);
        assert_eq!((channels, rate, align, bits), (1, 24_000, 2, 16));
    }
}
