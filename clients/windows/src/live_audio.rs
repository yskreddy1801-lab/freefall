//! Bounded audio transfer between an owner thread and a Live transport.
//! Pure state: no native devices or networking.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::audio::MAX_PCM_BYTES;

pub const CHUNK_BYTES: usize = 4_800; // 100 ms of PCM16 mono at 24 kHz.
pub const PLAYBACK_LIMIT: usize = 96_000;

/// Pack a native microphone's variable packet sizes into protocol chunks.
/// The sink must be nonblocking; backpressure ends capture rather than
/// retaining unbounded microphone data. Only release can flush a tail.
#[derive(Default)]
pub struct Packetizer {
    pending: Vec<u8>,
    total: usize,
    finished: bool,
}

impl Packetizer {
    pub fn push(&mut self, mut pcm: &[u8], mut sink: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        if self.finished || pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > MAX_PCM_BYTES - self.total {
            return Err("invalid or oversized streaming microphone packet".into());
        }
        self.total += pcm.len();
        while !pcm.is_empty() {
            let n = pcm.len().min(CHUNK_BYTES - self.pending.len());
            self.pending.extend_from_slice(&pcm[..n]);
            pcm = &pcm[n..];
            if self.pending.len() == CHUNK_BYTES {
                if let Err(error) = sink(&self.pending) {
                    self.pending.clear();
                    self.finished = true;
                    return Err(error);
                }
                self.pending.clear();
            }
        }
        Ok(())
    }

    pub fn finish(&mut self, mut sink: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        if self.finished || self.total == 0 {
            return Err("no active audio recording".into());
        }
        self.finished = true;
        let tail = std::mem::take(&mut self.pending);
        if !tail.is_empty() {
            sink(&tail)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct State {
    queue: VecDeque<Vec<u8>>,
    bytes: usize,
    epoch: u64,
    closed: bool,
}

/// A playback queue with a generation barrier. Interrupt clears queued
/// audio and tells the device owner to reset its in-flight render buffer.
/// No method waits on the device or the network.
#[derive(Clone, Default)]
pub struct PlaybackFeed(Arc<Mutex<State>>);

pub enum PlaybackItem {
    Chunk(u64, Vec<u8>),
    Empty,
    Closed,
}

impl PlaybackFeed {
    pub fn enqueue(&self, pcm: &[u8]) -> Result<(), String> {
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > 48_000 {
            return Err("invalid Live PCM".into());
        }
        let mut s = self.0.lock().map_err(|_| "playback queue unavailable")?;
        if s.closed {
            return Err("playback queue closed".into());
        }
        if s.bytes + pcm.len() > PLAYBACK_LIMIT {
            s.queue.clear();
            s.bytes = 0;
            s.closed = true;
            s.epoch = s.epoch.wrapping_add(1);
            return Err("Live playback queue overflow".into());
        }
        // Limit in-flight work to one 100 ms block, independent of the
        // provider's frame size.
        for chunk in pcm.chunks(CHUNK_BYTES) {
            s.queue.push_back(chunk.to_vec());
        }
        s.bytes += pcm.len();
        Ok(())
    }

    pub fn epoch(&self) -> Result<u64, String> {
        let s = self.0.lock().map_err(|_| "playback queue unavailable")?;
        Ok(s.epoch)
    }

    pub fn next(&self) -> Result<PlaybackItem, String> {
        let mut s = self.0.lock().map_err(|_| "playback queue unavailable")?;
        if s.closed {
            return Ok(PlaybackItem::Closed);
        }
        if let Some(pcm) = s.queue.pop_front() {
            s.bytes -= pcm.len();
            Ok(PlaybackItem::Chunk(s.epoch, pcm))
        } else {
            Ok(PlaybackItem::Empty)
        }
    }

    pub fn interrupt(&self) -> Result<(), String> {
        self.clear(false)
    }

    pub fn close(&self) -> Result<(), String> {
        self.clear(true)
    }

    fn clear(&self, close: bool) -> Result<(), String> {
        let mut s = self.0.lock().map_err(|_| "playback queue unavailable")?;
        s.queue.clear();
        s.bytes = 0;
        s.epoch = s.epoch.wrapping_add(1);
        s.closed |= close;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_packets_and_release_tail_preserve_order() {
        let mut p = Packetizer::default();
        let mut out = Vec::new();
        let mut sink = |bytes: &[u8]| {
            out.push(bytes.to_vec());
            Ok(())
        };
        p.push(&vec![1; 2_000], &mut sink).unwrap();
        p.push(&vec![2; 4_800], &mut sink).unwrap();
        p.finish(&mut sink).unwrap();
        assert_eq!(out[0], [vec![1; 2000], vec![2; 2800]].concat());
        assert_eq!(out[1], vec![2; 2000]);
        assert!(p.push(&[0, 0], |_| Ok(())).is_err());
    }

    #[test]
    fn backpressure_closes_microphone_packetizer() {
        let mut p = Packetizer::default();
        assert!(p.push(&[0; CHUNK_BYTES], |_| Err("queue full".into())).is_err());
        assert!(p.push(&[0, 0], |_| Ok(())).is_err());
        assert!(p.finish(|_| Ok(())).is_err());
    }

    #[test]
    fn interruption_invalidates_inflight_and_queued_audio() {
        let feed = PlaybackFeed::default();
        feed.enqueue(&[1; CHUNK_BYTES * 2]).unwrap();
        let PlaybackItem::Chunk(old, first) = feed.next().unwrap() else {
            panic!("missing first packet");
        };
        assert_eq!(first.len(), CHUNK_BYTES);
        feed.interrupt().unwrap();
        assert_ne!(old, feed.epoch().unwrap());
        assert!(matches!(feed.next().unwrap(), PlaybackItem::Empty));
        feed.enqueue(&[2; CHUNK_BYTES]).unwrap();
        let PlaybackItem::Chunk(new, pcm) = feed.next().unwrap() else {
            panic!("missing new packet");
        };
        assert_ne!(old, new);
        assert_eq!(pcm, vec![2; CHUNK_BYTES]);
        feed.close().unwrap();
        assert!(feed.enqueue(&[0, 0]).is_err());
        assert!(matches!(feed.next().unwrap(), PlaybackItem::Closed));
    }

    #[test]
    fn overflow_is_terminal() {
        let feed = PlaybackFeed::default();
        feed.enqueue(&[0; 48_000]).unwrap();
        feed.enqueue(&[0; 48_000]).unwrap();
        assert!(feed.enqueue(&[0, 0]).is_err());
        assert!(matches!(feed.next().unwrap(), PlaybackItem::Closed));
    }
}
