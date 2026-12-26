//! RDP sound: a thread per session pulls PCM chunks from the session and
//! plays them on the default output device, converting to the device's rate,
//! channel count and sample format.
//!
//! `HALO_MUTE` (any value) drains the sound without opening a device, for
//! test runs against `test-rdpd`, whose test tone would otherwise play.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use halo_ffi::{AudioChunk, GraphicalSession};

/// Sound buffered before playback starts (or restarts after running dry).
const PREBUFFER_SECS: f64 = 0.06;
/// More than this is queued: drop the oldest, so the sound doesn't lag.
const MAX_QUEUE_SECS: f64 = 0.3;

/// Plays `session`'s sound until the session ends.
pub fn play(session: Arc<GraphicalSession>) {
    // Tests talk to `test-rdpd`, whose tone mustn't play on a developer's speakers.
    let muted = cfg!(test) || std::env::var_os("HALO_MUTE").is_some();
    let spawned = std::thread::Builder::new()
        .name("halo-audio".into())
        .spawn(move || {
            let mut output: Option<Output> = None;
            let mut failed = muted;
            while let Some(chunk) = iced::futures::executor::block_on(session.next_audio()) {
                if failed {
                    continue;
                }
                if output.is_none() {
                    match Output::open() {
                        Ok(o) => output = Some(o),
                        Err(e) => {
                            eprintln!("halo: no sound: {e}");
                            failed = true;
                            continue;
                        }
                    }
                }
                if let Some(o) = &output {
                    o.queue
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(&chunk);
                }
            }
        });
    if let Err(e) = spawned {
        eprintln!("halo: no sound: couldn't start its thread: {e}");
    }
}

/// An open output stream and the sound waiting for it.
struct Output {
    queue: Arc<Mutex<Queue>>,
    _stream: cpal::Stream,
}

impl Output {
    fn open() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("there's no output device")?;
        let supported = device.default_output_config().map_err(|e| e.to_string())?;
        let config = supported.config();
        let queue = Arc::new(Mutex::new(Queue::default()));
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build::<f32>(&device, &config, queue.clone()),
            SampleFormat::I16 => build::<i16>(&device, &config, queue.clone()),
            SampleFormat::U16 => build::<u16>(&device, &config, queue.clone()),
            SampleFormat::I32 => build::<i32>(&device, &config, queue.clone()),
            other => {
                return Err(format!(
                    "the device's sample format ({other}) isn't supported"
                ))
            }
        }?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Self {
            queue,
            _stream: stream,
        })
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    queue: Arc<Mutex<Queue>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let (channels, rate) = (usize::from(config.channels), config.sample_rate);
    let mut scratch = Vec::new();
    device
        .build_output_stream(
            *config,
            move |out: &mut [T], _| {
                scratch.resize(out.len(), 0.0f32);
                queue.lock().unwrap_or_else(PoisonError::into_inner).fill(
                    &mut scratch,
                    channels,
                    rate,
                );
                for (o, s) in out.iter_mut().zip(&scratch) {
                    *o = T::from_sample(*s);
                }
            },
            |e| eprintln!("halo: sound output error: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
}

/// Sound from the session, waiting to be played.
#[derive(Default)]
struct Queue {
    /// Interleaved samples at the source's rate and channel count.
    samples: VecDeque<f32>,
    rate: u32,
    channels: usize,
    /// Next source position, relative to the first queued frame.
    position: f64,
    playing: bool,
}

impl Queue {
    fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1)
    }

    /// Adds a chunk of 16-bit little-endian interleaved PCM.
    fn push(&mut self, chunk: &AudioChunk) {
        let channels = usize::from(chunk.channels.max(1));
        if chunk.sample_rate != self.rate || channels != self.channels {
            // A new format: what's queued in the old one can't be mixed in.
            self.samples.clear();
            self.position = 0.0;
            self.playing = false;
            self.rate = chunk.sample_rate;
            self.channels = channels;
        }
        self.samples.extend(
            chunk
                .pcm
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0),
        );
        let max = (f64::from(self.rate) * MAX_QUEUE_SECS) as usize;
        let excess = self.frames().saturating_sub(max);
        self.samples.drain(..excess * self.channels);
    }

    /// The source's sample for output channel `c` of frame `frame`.
    fn sample(&self, frame: usize, c: usize, out_channels: usize) -> f32 {
        let at = |ch: usize| self.samples[frame * self.channels + ch];
        match (self.channels, out_channels) {
            (n, m) if n == m => at(c),
            // Stereo (or more) to mono: the average.
            (n, 1) => (0..n).map(at).sum::<f32>() / n as f32,
            // Mono to stereo, or any other mix: repeat the channels.
            (n, _) => at(c % n),
        }
    }

    /// Fills `out` (interleaved, `channels` per frame, at `rate`) with queued
    /// sound, resampled linearly; silence when there isn't enough.
    fn fill(&mut self, out: &mut [f32], channels: usize, rate: u32) {
        out.fill(0.0);
        if self.rate == 0 || channels == 0 {
            return;
        }
        if !self.playing {
            if self.frames() < (f64::from(self.rate) * PREBUFFER_SECS) as usize {
                return;
            }
            self.playing = true;
        }
        let step = f64::from(self.rate) / f64::from(rate);
        for frame in out.chunks_exact_mut(channels) {
            // Consume whole steps before interpolation, including any that
            // crossed a callback boundary while the input ran dry.
            while self.position >= 1.0 && self.frames() > 0 {
                self.samples.drain(..self.channels);
                self.position -= 1.0;
            }
            if self.frames() < 2 {
                // Ran dry: wait for a fresh prebuffer.
                self.playing = false;
                return;
            }
            let t = self.position as f32;
            for (c, o) in frame.iter_mut().enumerate() {
                let (a, b) = (self.sample(0, c, channels), self.sample(1, c, channels));
                *o = a + (b - a) * t;
            }
            self.position += step;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(rate: u32, channels: u16, samples: &[i16]) -> AudioChunk {
        AudioChunk {
            sample_rate: rate,
            channels,
            pcm: samples.iter().flat_map(|s| s.to_le_bytes()).collect(),
        }
    }

    #[test]
    fn nothing_plays_until_the_prebuffer_fills() {
        let mut q = Queue::default();
        q.push(&chunk(1000, 1, &[16384; 10]));
        let mut out = [1.0; 4];
        q.fill(&mut out, 1, 1000);
        assert_eq!(out, [0.0; 4], "10 ms is less than the prebuffer");
        q.push(&chunk(1000, 1, &[16384; 100]));
        q.fill(&mut out, 1, 1000);
        assert_eq!(out, [0.5; 4]);
    }

    #[test]
    fn the_same_rate_passes_through_and_mono_fills_both_channels() {
        let mut q = Queue::default();
        let ramp: Vec<i16> = (0..100).map(|i| i * 100).collect();
        q.push(&chunk(1000, 1, &ramp));
        let mut out = [0.0; 6];
        q.fill(&mut out, 2, 1000);
        let expected = [0.0, 0.0, 100.0, 100.0, 200.0, 200.0].map(|v: f32| v / 32768.0);
        for (o, e) in out.iter().zip(expected) {
            assert!((o - e).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn half_the_rate_doubles_each_frame_by_interpolating() {
        let mut q = Queue::default();
        let ramp: Vec<i16> = (0..100).map(|i| i * 100).collect();
        q.push(&chunk(1000, 1, &ramp));
        let mut out = [0.0; 4];
        q.fill(&mut out, 1, 2000);
        let expected = [0.0, 50.0, 100.0, 150.0].map(|v: f32| v / 32768.0);
        for (o, e) in out.iter().zip(expected) {
            assert!((o - e).abs() < 1e-6, "{out:?}");
        }
    }

    #[test]
    fn downsampling_skips_pending_frames_after_refill() {
        // The first output consumes three source frames, but only two
        // have arrived. Starvation can occur inside or between callbacks.
        for len in [1, 2] {
            let mut q = Queue::default();
            q.push(&chunk(30, 1, &[8192, 0]));
            let mut out = [0.0; 2];
            q.fill(&mut out[..len], 1, 10);
            assert_eq!(out, [0.25, 0.0]);
            q.push(&chunk(30, 1, &[-16384, 16384, 0]));
            q.fill(&mut out[..1], 1, 10);
            assert_eq!(out[0], 0.5);
        }
    }

    #[test]
    fn stereo_to_mono_averages_and_a_long_queue_is_trimmed() {
        let mut q = Queue::default();
        let frames: Vec<i16> = (0..2000).flat_map(|_| [1000, 3000]).collect();
        q.push(&chunk(1000, 2, &frames));
        assert_eq!(q.frames(), 300, "trimmed to 300 ms");
        let mut out = [0.0; 1];
        q.fill(&mut out, 1, 1000);
        assert!((out[0] - 2000.0 / 32768.0).abs() < 1e-6);
    }

    /// Opens the real default output device and plays silence for a moment.
    /// Ignored by default: CI has no sound device. Run it with
    /// `cargo test -p halo-desktop -- --ignored the_default_output`.
    #[test]
    #[ignore = "needs a sound device"]
    fn the_default_output_device_opens_and_plays() {
        let output = Output::open().expect("open the default output device");
        output
            .queue
            .lock()
            .unwrap()
            .push(&chunk(48_000, 2, &[0; 48_000 * 2 / 5]));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            output.queue.lock().unwrap().frames() < 48_000 / 5,
            "the device took some of the sound"
        );
    }

    #[test]
    fn a_new_format_drops_the_old_sound() {
        let mut q = Queue::default();
        q.push(&chunk(1000, 1, &[1; 100]));
        q.push(&chunk(2000, 2, &[2; 10]));
        assert_eq!((q.rate, q.channels, q.frames()), (2000, 2, 5));
    }
}
