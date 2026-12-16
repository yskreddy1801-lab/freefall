//! Bounded Live PCM adapters. No device, file or network access here.
//! The producer must hold the current playback generation. Interrupting
//! invalidates both queued packets and packets produced by an old turn.

use std::collections::VecDeque;
use std::sync::Mutex;

pub const CHUNK_BYTES: usize = 4800; // 100 ms, PCM16 LE mono 24 kHz
const MAX_QUEUE_BYTES: usize = CHUNK_BYTES * 20;

#[derive(Default)]
pub struct Chunker {
    pending: Vec<u8>,
}

impl Chunker {
    pub fn feed(&mut self, pcm: &[u8], mut emit: impl FnMut(Vec<u8>) -> Result<(), String>) -> Result<(), String> {
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > 48_000 {
            return Err("invalid streaming capture packet".into());
        }
        let mut rest = pcm;
        while !rest.is_empty() {
            let n = (CHUNK_BYTES - self.pending.len()).min(rest.len());
            self.pending.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.pending.len() == CHUNK_BYTES {
                emit(std::mem::take(&mut self.pending))?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct QueueState {
    epoch: u64,
    closed: bool,
    bytes: usize,
    packets: VecDeque<Vec<u8>>,
}

#[derive(Default)]
pub struct PlaybackQueue {
    state: Mutex<QueueState>,
}

impl PlaybackQueue {
    pub fn generation(&self) -> Result<Option<u64>, String> {
        let state = self.state.lock().map_err(|_| "playback queue unavailable")?;
        Ok((!state.closed).then_some(state.epoch))
    }

    /// A stale producer is rejected even if it races with interruption.
    /// An overflow closes the entire queue; never accumulate latent speech.
    pub fn push(&self, epoch: u64, pcm: Vec<u8>) -> Result<(), String> {
        if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > CHUNK_BYTES {
            return Err("invalid streaming playback packet".into());
        }
        let mut s = self.state.lock().map_err(|_| "playback queue unavailable")?;
        if s.closed || s.epoch != epoch {
            return Err("stale or closed playback generation".into());
        }
        if s.bytes + pcm.len() > MAX_QUEUE_BYTES {
            s.closed = true;
            s.packets.clear();
            s.bytes = 0;
            return Err("playback queue overflow; closed".into());
        }
        s.bytes += pcm.len();
        s.packets.push_back(pcm);
        Ok(())
    }

    pub fn pop(&self, epoch: u64) -> Result<Option<Vec<u8>>, String> {
        let mut s = self.state.lock().map_err(|_| "playback queue unavailable")?;
        if s.closed || s.epoch != epoch {
            return Ok(None);
        }
        let packet = s.packets.pop_front();
        if let Some(ref pcm) = packet {
            s.bytes -= pcm.len();
        }
        Ok(packet)
    }

    pub fn interrupt(&self) -> Result<u64, String> {
        let mut s = self.state.lock().map_err(|_| "playback queue unavailable")?;
        if s.closed {
            return Err("playback queue closed".into());
        }
        s.packets.clear();
        s.bytes = 0;
        s.epoch = s.epoch.checked_add(1).ok_or("playback generation exhausted")?;
        Ok(s.epoch)
    }

    pub fn close(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.closed = true;
            s.packets.clear();
            s.bytes = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_chunking_preserves_sample_order() {
        let mut chunker = Chunker::default();
        let pcm: Vec<u8> = (0..9600).map(|i| (i % 251) as u8).collect();
        let mut chunks = Vec::new();
        for fragment in pcm.chunks(1600) {
            chunker
                .feed(fragment, |chunk| {
                    chunks.push(chunk);
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks.concat(), pcm);
        assert!(chunker.feed(&[1], |_| Ok(())).is_err());
        assert!(chunker.feed(&[], |_| Ok(())).is_err());
    }

    #[test]
    fn interruption_rejects_stale_generation_and_close_is_permanent() {
        let queue = PlaybackQueue::default();
        let old = queue.generation().unwrap().unwrap();
        queue.push(old, vec![1; CHUNK_BYTES]).unwrap();
        let next = queue.interrupt().unwrap();
        assert!(queue.pop(old).unwrap().is_none());
        assert!(queue.push(old, vec![0; CHUNK_BYTES]).is_err());
        assert!(queue.pop(next).unwrap().is_none());
        queue.push(next, vec![2; CHUNK_BYTES]).unwrap();
        assert_eq!(queue.pop(next).unwrap(), Some(vec![2; CHUNK_BYTES]));
        queue.close();
        assert!(queue.generation().unwrap().is_none());
        assert!(queue.interrupt().is_err());
        assert!(queue.push(next, vec![0; 2]).is_err());
    }

    #[test]
    fn overflow_is_terminal() {
        let queue = PlaybackQueue::default();
        for _ in 0..20 {
            queue.push(0, vec![0; CHUNK_BYTES]).unwrap();
        }
        assert!(queue.push(0, vec![0; 2]).is_err());
        assert!(queue.generation().unwrap().is_none());
        assert!(queue.pop(0).unwrap().is_none());
    }
}
