//! Sound from the server (spec §6, "Sound"): PCM blocks on a short queue the
//! app drains, dropping the oldest when it falls behind.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ironrdp_rdpsnd::client::RdpsndClientHandler;
use ironrdp_rdpsnd::pdu::{AudioFormat, PitchPdu, VolumePdu, WaveFormat};
use tokio::sync::Notify;

/// How much sound waits for the app before the oldest is dropped.
pub const MAX_QUEUED_MS: u32 = 500;

/// One block of 16-bit interleaved PCM.
#[derive(Clone, PartialEq, Eq)]
pub struct AudioChunk {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm: Vec<u8>,
}

impl std::fmt::Debug for AudioChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioChunk")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("bytes", &self.pcm.len())
            .finish()
    }
}

impl AudioChunk {
    /// The block's length in milliseconds.
    pub fn millis(&self) -> u32 {
        let per_second = u64::from(self.sample_rate) * u64::from(self.channels) * 2;
        if per_second == 0 {
            return 0;
        }
        u32::try_from(
            (self.pcm.len() as u64)
                .saturating_mul(1000)
                .div_ceil(per_second),
        )
        .unwrap_or(u32::MAX)
    }
}

/// Sound waiting for the app. Closing it ends [`AudioQueue::next`].
#[derive(Debug, Default)]
pub struct AudioQueue {
    chunks: Mutex<AudioBacklog>,
    ready: Notify,
    closed: AtomicBool,
}

#[derive(Debug, Default)]
struct AudioBacklog {
    chunks: VecDeque<AudioChunk>,
    millis: u64,
    bytes: usize,
}
impl AudioBacklog {
    fn pop_front(&mut self) -> Option<AudioChunk> {
        let chunk = self.chunks.pop_front()?;
        self.millis -= u64::from(chunk.millis());
        self.bytes -= chunk.pcm.len();
        Some(chunk)
    }
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }
}

impl AudioQueue {
    fn lock(&self) -> MutexGuard<'_, AudioBacklog> {
        self.chunks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a block, dropping the oldest while more than [`MAX_QUEUED_MS`] wait.
    pub fn push(&self, chunk: AudioChunk) {
        // A byte ceiling also bounds malformed formats with enormous rates.
        const MAX_BYTES: usize = 1024 * 1024;
        let millis = chunk.millis();
        if self.closed.load(Ordering::Acquire)
            || millis == 0
            || millis > MAX_QUEUED_MS
            || chunk.pcm.len() > MAX_BYTES
        {
            return;
        }
        {
            let mut chunks = self.lock();
            chunks.millis += u64::from(millis);
            chunks.bytes += chunk.pcm.len();
            chunks.chunks.push_back(chunk);
            while chunks.millis > u64::from(MAX_QUEUED_MS) || chunks.bytes > MAX_BYTES {
                chunks.pop_front();
            }
        }
        self.ready.notify_one();
    }

    /// The next block; `None` once the queue is closed and empty.
    pub async fn next(&self) -> Option<AudioChunk> {
        loop {
            let notified = self.ready.notified();
            if let Some(chunk) = self.lock().pop_front() {
                return Some(chunk);
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            notified.await;
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.ready.notify_waiters();
        self.ready.notify_one();
    }
}

const fn pcm(rate: u32) -> AudioFormat {
    AudioFormat {
        format: WaveFormat::PCM,
        n_channels: 2,
        n_samples_per_sec: rate,
        n_avg_bytes_per_sec: rate * 4,
        n_block_align: 4,
        bits_per_sample: 16,
        data: None,
    }
}

/// 16-bit stereo PCM, best first.
static FORMATS: [AudioFormat; 3] = [pcm(48_000), pcm(44_100), pcm(22_050)];

/// Hands the server's sound to the queue. Wave confirms are sent by IronRDP.
#[derive(Debug)]
pub(crate) struct Speaker {
    pub(crate) queue: Arc<AudioQueue>,
}

impl RdpsndClientHandler for Speaker {
    fn get_formats(&self) -> &[AudioFormat] {
        &FORMATS
    }

    fn wave(&mut self, format: &AudioFormat, _ts: u32, data: Cow<'_, [u8]>) {
        if format.format != WaveFormat::PCM || format.bits_per_sample != 16 {
            return;
        }
        self.queue.push(AudioChunk {
            sample_rate: format.n_samples_per_sec,
            channels: format.n_channels,
            pcm: data.into_owned(),
        });
    }

    fn set_volume(&mut self, _: VolumePdu) {}

    fn set_pitch(&mut self, _: PitchPdu) {}

    fn close(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(ms: u32) -> AudioChunk {
        AudioChunk {
            sample_rate: 48_000,
            channels: 2,
            pcm: vec![0; (48 * 4 * ms) as usize],
        }
    }

    #[test]
    fn chunks_know_their_length() {
        assert_eq!(chunk(20).millis(), 20);
        let empty = AudioChunk {
            sample_rate: 0,
            channels: 0,
            pcm: vec![1],
        };
        assert_eq!(empty.millis(), 0);
    }

    #[tokio::test]
    async fn the_queue_drops_the_oldest_past_its_limit() {
        let q = AudioQueue::default();
        for i in 0..30u8 {
            let mut c = chunk(20);
            c.pcm[0] = i;
            q.push(c);
        }
        // 30 blocks of 20 ms: only the newest 500 ms (25) remain.
        assert_eq!(q.next().await.unwrap().pcm[0], 5);
        q.close();
        let mut left = 1;
        while q.next().await.is_some() {
            left += 1;
        }
        assert_eq!(left, 25);
    }

    #[tokio::test]
    async fn a_waiting_reader_wakes_for_a_push_or_a_close() {
        let q = Arc::new(AudioQueue::default());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::task::yield_now().await;
        q.push(chunk(20));
        assert!(reader.await.unwrap().is_some());
        let reader = tokio::spawn({
            let q = q.clone();
            async move { q.next().await }
        });
        tokio::task::yield_now().await;
        q.close();
        assert!(reader.await.unwrap().is_none());
    }

    #[test]
    fn only_16_bit_pcm_is_queued() {
        let q = Arc::new(AudioQueue::default());
        let mut s = Speaker { queue: q.clone() };
        let mut odd = pcm(44_100);
        odd.format = WaveFormat::ADPCM;
        s.wave(&odd, 0, Cow::Borrowed(&[0; 8]));
        s.wave(&FORMATS[1], 0, Cow::Borrowed(&[0; 8]));
        let c = q.lock().pop_front().unwrap();
        assert_eq!((c.sample_rate, c.channels, c.pcm.len()), (44_100, 2, 8));
        assert!(q.lock().is_empty());
    }
}

#[cfg(test)]
mod budget_tests {
    use super::*;
    #[tokio::test]
    async fn tiny_packets_and_invalid_formats_are_bounded() {
        let q = AudioQueue::default();
        for _ in 0..20_000 {
            q.push(AudioChunk {
                sample_rate: 48_000,
                channels: 2,
                pcm: vec![0; 96],
            });
        }
        q.push(AudioChunk {
            sample_rate: 0,
            channels: 0,
            pcm: vec![1],
        });
        q.close();
        let mut count = 0;
        while q.next().await.is_some() {
            count += 1;
        }
        assert_eq!(count, 500);
    }
}
