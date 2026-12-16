//! Local audio contract, matching the existing brain protocol.
//! No device, network or filesystem is touched here.

use std::time::Duration;

pub const SAMPLE_RATE: u32 = 24_000;
pub const BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * 2;
pub const MAX_RECORDING: Duration = Duration::from_secs(15);
pub const MAX_STREAM_CAPTURE: Duration = Duration::from_secs(300);
pub const MAX_STREAM_PLAYBACK: Duration = Duration::from_secs(320);
pub const MAX_PCM_BYTES: usize = BYTES_PER_SECOND * 15;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AudioConsent {
    Denied,
    Approved,
}

/// A bounded PCM16 little-endian mono recording. Deliberately no Debug or
/// serialization implementation; never print or persist the samples.
pub struct LocalPcm(Vec<u8>);

impl LocalPcm {
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.is_empty() || bytes.len() % 2 != 0 || bytes.len() > MAX_PCM_BYTES {
            return Err("invalid local PCM16 audio".into());
        }
        Ok(Self(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.0.len() as f64 / BYTES_PER_SECOND as f64)
    }

    /// The shared client accepts chunks of at most one second.
    pub fn chunks(&self) -> impl Iterator<Item = &[u8]> {
        self.0.chunks(BYTES_PER_SECOND)
    }
}

pub fn recording_bytes(consent: AudioConsent, duration: Duration) -> Result<usize, String> {
    if consent != AudioConsent::Approved {
        return Err("microphone recording not approved".into());
    }
    if duration.is_zero() || duration > MAX_RECORDING {
        return Err("recording duration must be between one sample and 15 seconds".into());
    }
    let frames = (duration.as_nanos() * SAMPLE_RATE as u128 / 1_000_000_000) as usize;
    if frames == 0 {
        return Err("recording duration below one sample".into());
    }
    Ok(frames * 2)
}

/// Streaming is bounded independently of the in-memory recording contract.
pub fn streaming_bytes(consent: AudioConsent, duration: Duration) -> Result<usize, String> {
    if consent != AudioConsent::Approved || duration.is_zero() || duration > MAX_STREAM_CAPTURE {
        return Err("streaming capture requires approval and a bounded duration".into());
    }
    if duration.as_nanos() % 100_000_000 != 0 {
        return Err("stream duration must align to 100 ms audio chunks".into());
    }
    Ok((duration.as_millis() as usize / 100) * 4800)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_consent_and_recording_limit() {
        assert!(recording_bytes(AudioConsent::Denied, Duration::from_secs(1)).is_err());
        assert!(recording_bytes(AudioConsent::Approved, Duration::ZERO).is_err());
        assert!(recording_bytes(AudioConsent::Approved, Duration::from_nanos(1)).is_err());
        assert!(recording_bytes(AudioConsent::Approved, MAX_RECORDING + Duration::from_nanos(1)).is_err());
        assert_eq!(
            recording_bytes(AudioConsent::Approved, MAX_RECORDING).unwrap(),
            MAX_PCM_BYTES
        );
        assert_eq!(
            recording_bytes(AudioConsent::Approved, Duration::from_millis(100)).unwrap(),
            4800
        );
    }

    #[test]
    fn streaming_limit_does_not_extend_local_recording() {
        assert_eq!(
            streaming_bytes(AudioConsent::Approved, MAX_STREAM_CAPTURE).unwrap(),
            3000 * 4800
        );
        assert!(streaming_bytes(AudioConsent::Denied, MAX_STREAM_CAPTURE).is_err());
        assert!(streaming_bytes(AudioConsent::Approved, Duration::ZERO).is_err());
        assert!(streaming_bytes(AudioConsent::Approved, Duration::from_millis(101)).is_err());
        assert!(streaming_bytes(AudioConsent::Approved, MAX_STREAM_CAPTURE + Duration::from_millis(100)).is_err());
        assert!(recording_bytes(AudioConsent::Approved, MAX_STREAM_CAPTURE).is_err());
    }

    #[test]
    fn pcm_chunks_are_even_and_bounded() {
        for invalid in [vec![], vec![1], vec![0; MAX_PCM_BYTES + 2]] {
            assert!(LocalPcm::new(invalid).is_err());
        }
        let pcm = LocalPcm::new(vec![0; BYTES_PER_SECOND * 2 + 4]).unwrap();
        assert_eq!(
            pcm.chunks().map(<[u8]>::len).collect::<Vec<_>>(),
            vec![BYTES_PER_SECOND, BYTES_PER_SECOND, 4]
        );
        assert!(pcm.duration() > Duration::from_secs(2));
    }
}
