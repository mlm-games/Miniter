//! Realtime playback plumbing shared by the apps: a bounded interleaved
//! sample queue between a producer and the device callback, the device-frame
//! clock, gain, sample conversion and, behind the `output` feature, a cpal
//! output stream.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

/// Interleaved format the output device consumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFormat {
    pub channels: u16,
    pub sample_rate: u32,
}

impl OutputFormat {
    pub const fn new(channels: u16, sample_rate: u32) -> Self {
        Self {
            channels,
            sample_rate,
        }
    }

    /// Samples one second of this format holds.
    pub fn samples_per_second(self) -> usize {
        self.sample_rate as usize * self.channels.max(1) as usize
    }

    /// Samples `seconds` of this format holds.
    pub fn samples_for_seconds(self, seconds: f32) -> usize {
        (self.samples_per_second() as f32 * seconds.max(0.0)) as usize
    }
}

/// Producer side of the playback queue.
#[derive(Clone)]
pub struct SampleSender(Sender<f32>);

/// Consumer side of the playback queue, cloned into the device callback.
#[derive(Clone)]
pub struct SampleReceiver(Receiver<f32>);

/// Bounded queue of interleaved f32 samples. Pushing never blocks: when the
/// queue is full the newest sample is dropped, so a slow device can never stall
/// the producer and a fast one never starves the callback.
pub fn sample_queue(capacity: usize) -> (SampleSender, SampleReceiver) {
    let (tx, rx) = bounded(capacity.max(1));
    (SampleSender(tx), SampleReceiver(rx))
}

impl SampleSender {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&self, sample: f32) -> bool {
        match self.0.try_send(sample) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
        }
    }

    /// Pushes as many samples as fit and returns how many were accepted.
    pub fn extend(&self, samples: impl IntoIterator<Item = f32>) -> usize {
        let mut pushed = 0;
        for sample in samples {
            if !self.push(sample) {
                break;
            }
            pushed += 1;
        }
        pushed
    }
}

impl SampleReceiver {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn pop(&self) -> Option<f32> {
        self.0.try_recv().ok()
    }
}

/// Device frames delivered to the callback since the last reset. The audio
/// hardware position is the playback master clock: it counts only frames that
/// actually reached the device.
#[derive(Clone, Default)]
pub struct FrameClock {
    frames: Arc<AtomicU64>,
}

impl FrameClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn consumed(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }

    pub fn add(&self, frames: u64) {
        self.frames.fetch_add(frames, Ordering::AcqRel);
    }

    pub fn reset(&self) {
        self.frames.store(0, Ordering::Release);
    }

    pub fn seconds(&self, sample_rate: u32) -> f64 {
        if sample_rate == 0 {
            0.0
        } else {
            self.consumed() as f64 / sample_rate as f64
        }
    }
}

/// Linear gain shared between the UI and the audio callback.
#[derive(Clone)]
pub struct Gain(Arc<AtomicU32>);

impl Gain {
    pub fn new(value: f32) -> Self {
        Self(Arc::new(AtomicU32::new(value.max(0.0).to_bits())))
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Acquire))
    }

    pub fn set(&self, value: f32) {
        self.0.store(value.max(0.0).to_bits(), Ordering::Release);
    }
}

impl Default for Gain {
    fn default() -> Self {
        Self::new(1.0)
    }
}

/// One sample type an output device may ask for.
pub trait OutputSample: Copy {
    fn from_f32(sample: f32) -> Self;
}

impl OutputSample for f32 {
    fn from_f32(sample: f32) -> Self {
        sample
    }
}

impl OutputSample for f64 {
    fn from_f32(sample: f32) -> Self {
        f64::from(sample)
    }
}

impl OutputSample for i16 {
    fn from_f32(sample: f32) -> Self {
        (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
    }
}

impl OutputSample for i32 {
    fn from_f32(sample: f32) -> Self {
        (sample.clamp(-1.0, 1.0) * i32::MAX as f32) as i32
    }
}

impl OutputSample for i8 {
    fn from_f32(sample: f32) -> Self {
        (sample.clamp(-1.0, 1.0) * i8::MAX as f32) as i8
    }
}

impl OutputSample for u16 {
    fn from_f32(sample: f32) -> Self {
        ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16
    }
}

impl OutputSample for u8 {
    fn from_f32(sample: f32) -> Self {
        ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * u8::MAX as f32) as u8
    }
}

/// Pulls whole interleaved frames from the queue into the device buffer,
/// applies `gain`, silences what the queue cannot supply, and advances
/// `clock` by the frames consumed. Returns the frames consumed.
pub fn fill_output<T: OutputSample>(
    data: &mut [T],
    rx: &SampleReceiver,
    channels: usize,
    gain: f32,
    clock: &FrameClock,
) -> usize {
    let channels = channels.max(1);
    let mut consumed = 0;
    while consumed + channels <= data.len() && rx.len() >= channels {
        for slot in &mut data[consumed..consumed + channels] {
            *slot = T::from_f32(rx.pop().unwrap_or(0.0) * gain);
        }
        consumed += channels;
    }
    for slot in &mut data[consumed..] {
        *slot = T::from_f32(0.0);
    }
    let frames = consumed / channels;
    clock.add(frames as u64);
    frames
}

#[cfg(feature = "output")]
pub use cpal_output::{OutputError, OutputStream, open_output};

#[cfg(feature = "output")]
mod cpal_output {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    use super::*;

    #[derive(Debug, thiserror::Error)]
    pub enum OutputError {
        #[error("no default output audio device")]
        NoDevice,
        #[error("audio device: {0}")]
        Device(#[from] cpal::Error),
        #[error("unsupported output sample format: {0:?}")]
        UnsupportedFormat(cpal::SampleFormat),
    }

    /// A running output stream feeding the default device from the queue.
    pub struct OutputStream {
        stream: cpal::Stream,
        format: OutputFormat,
    }

    impl OutputStream {
        pub fn format(&self) -> OutputFormat {
            self.format
        }

        pub fn play(&self) -> Result<(), OutputError> {
            self.stream.play().map_err(Into::into)
        }
    }

    /// Opens the default output device with its preferred config. Samples are
    /// read from `rx`, scaled by `gain`, and the frames sent are added to
    /// `clock`.
    pub fn open_output(
        rx: SampleReceiver,
        gain: Gain,
        clock: FrameClock,
    ) -> Result<OutputStream, OutputError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(OutputError::NoDevice)?;
        let supported = device.default_output_config()?;
        let sample_format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let format = OutputFormat::new(config.channels, config.sample_rate);
        let channels = config.channels as usize;
        let err_fn = |err| eprintln!("audio output stream error: {err}");

        macro_rules! build {
            ($t:ty) => {{
                let rx = rx.clone();
                let gain = gain.clone();
                let clock = clock.clone();
                device.build_output_stream(
                    config.clone(),
                    move |data: &mut [$t], _: &cpal::OutputCallbackInfo| {
                        fill_output(data, &rx, channels, gain.get(), &clock);
                    },
                    err_fn,
                    None,
                )?
            }};
        }

        let stream = match sample_format {
            cpal::SampleFormat::I8 => build!(i8),
            cpal::SampleFormat::I16 => build!(i16),
            cpal::SampleFormat::I32 => build!(i32),
            cpal::SampleFormat::U8 => build!(u8),
            cpal::SampleFormat::U16 => build!(u16),
            cpal::SampleFormat::U32 => build!(u32),
            cpal::SampleFormat::F32 => build!(f32),
            cpal::SampleFormat::F64 => build!(f64),
            other => return Err(OutputError::UnsupportedFormat(other)),
        };

        Ok(OutputStream { stream, format })
    }
}

#[cfg(feature = "resample")]
pub use rubato_resample::{ResampleError, StreamResampler};

#[cfg(feature = "resample")]
mod rubato_resample {
    use rubato::{Fft, FixedSync, Indexing, InterleavedSlice, Resampler};

    #[derive(Debug, thiserror::Error)]
    pub enum ResampleError {
        #[error("resampler setup: {0}")]
        Construction(#[from] rubato::ResamplerConstructionError),
        #[error("resampler buffers: {0}")]
        Buffers(#[from] rubato::ResamplerError),
    }

    /// Streaming interleaved f32 conversion between two sample rates. Input is
    /// mapped to the output channel count (average when downmixing to mono,
    /// duplicate when upmixing), so the caller only supplies its own layout.
    pub struct StreamResampler {
        inner: Fft<f32>,
        channels: usize,
        input_frames_needed: usize,
        input_buf: Vec<f32>,
        input_pos: usize,
        output_buf: Vec<f32>,
        output_capacity: usize,
    }

    impl StreamResampler {
        pub fn new(
            input_rate: u32,
            output_rate: u32,
            channels: usize,
        ) -> Result<Self, ResampleError> {
            let channels = channels.max(1);
            let chunk = 512
                .min(input_rate.max(output_rate) as usize / 10)
                .max(64);
            let inner = Fft::<f32>::new(
                input_rate as usize,
                output_rate as usize,
                chunk,
                channels,
                FixedSync::Input,
            )?;
            let input_frames_needed = inner.input_frames_next();
            let output_capacity = inner.output_frames_max();
            Ok(Self {
                inner,
                channels,
                input_frames_needed,
                input_buf: vec![0.0; input_frames_needed * channels],
                input_pos: 0,
                output_buf: vec![0.0; output_capacity * channels],
                output_capacity,
            })
        }

        pub fn channels(&self) -> usize {
            self.channels
        }

        /// Resamples one interleaved block and returns everything produced.
        pub fn process(
            &mut self,
            input: &[f32],
            input_channels: usize,
        ) -> Result<Vec<f32>, ResampleError> {
            let input_channels = input_channels.max(1);
            let in_frames = input.len() / input_channels;
            if in_frames == 0 {
                return Ok(Vec::new());
            }

            let needed = (self.input_pos + in_frames) * self.channels;
            if needed > self.input_buf.len() {
                self.input_buf.resize(needed, 0.0);
            }
            for frame in 0..in_frames {
                let pos = (self.input_pos + frame) * self.channels;
                for ch in 0..self.channels {
                    self.input_buf[pos + ch] = mapped_sample(input, frame, ch, input_channels, self.channels);
                }
            }
            self.input_pos += in_frames;

            let mut output = Vec::new();
            while self.input_pos >= self.input_frames_needed {
                let total = self.input_frames_needed * self.channels;
                let written = {
                    let input_adapter = InterleavedSlice::new(
                        &self.input_buf[..total],
                        self.channels,
                        self.input_frames_needed,
                    )?;
                    let capacity = self.output_capacity * self.channels;
                    let mut output_adapter = InterleavedSlice::new_mut(
                        &mut self.output_buf[..capacity],
                        self.channels,
                        self.output_capacity,
                    )?;
                    self.inner
                        .process_into_buffer(&input_adapter, &mut output_adapter, None)?
                        .1
                };
                output.extend_from_slice(&self.output_buf[..written * self.channels]);
                self.input_buf
                    .copy_within(total..self.input_pos * self.channels, 0);
                self.input_pos -= self.input_frames_needed;
            }
            Ok(output)
        }

        /// Resamples whatever is buffered, padding the last partial chunk with
        /// silence.
        pub fn flush(&mut self) -> Result<Vec<f32>, ResampleError> {
            if self.input_pos == 0 {
                return Ok(Vec::new());
            }
            let total = self.input_frames_needed * self.channels;
            let used = self.input_pos * self.channels;
            self.input_buf[used..total].fill(0.0);
            let written = {
                let input_adapter = InterleavedSlice::new(
                    &self.input_buf[..total],
                    self.channels,
                    self.input_frames_needed,
                )?;
                let capacity = self.output_capacity * self.channels;
                let mut output_adapter = InterleavedSlice::new_mut(
                    &mut self.output_buf[..capacity],
                    self.channels,
                    self.output_capacity,
                )?;
                let indexing = Indexing::new().partial_len(self.input_pos);
                self.inner
                    .process_into_buffer(&input_adapter, &mut output_adapter, Some(&indexing))?
                    .1
            };
            self.input_pos = 0;
            Ok(self.output_buf[..written * self.channels].to_vec())
        }

        pub fn reset(&mut self) {
            self.input_pos = 0;
            self.inner.reset();
        }
    }

    fn mapped_sample(
        input: &[f32],
        frame: usize,
        out_ch: usize,
        in_channels: usize,
        out_channels: usize,
    ) -> f32 {
        let base = frame * in_channels;
        if out_channels == 1 && in_channels > 1 {
            let mut sum = 0.0;
            for ch in 0..in_channels {
                sum += input.get(base + ch).copied().unwrap_or(0.0);
            }
            sum / in_channels as f32
        } else if in_channels == 1 {
            input.get(base).copied().unwrap_or(0.0)
        } else {
            let ch = out_ch.min(in_channels - 1);
            input.get(base + ch).copied().unwrap_or(0.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_scales_the_full_range() {
        assert_eq!(f32::from_f32(0.5), 0.5);
        assert_eq!(i16::from_f32(1.0), i16::MAX);
        assert_eq!(i16::from_f32(-1.0), -i16::MAX);
        assert_eq!(u16::from_f32(0.0), u16::MAX / 2);
        assert_eq!(i8::from_f32(2.0), i8::MAX);
        assert_eq!(u8::from_f32(-2.0), 0);
    }

    #[test]
    fn fill_pulls_whole_frames_and_counts_them() {
        let (tx, rx) = sample_queue(8);
        let clock = FrameClock::new();
        for sample in [0.1, 0.2, 0.3, 0.4, 0.5] {
            tx.push(sample);
        }
        let mut data = [9.0f32; 6];
        let frames = fill_output(&mut data, &rx, 2, 2.0, &clock);
        assert_eq!(frames, 2);
        assert_eq!(data, [0.2, 0.4, 0.6, 0.8, 0.0, 0.0]);
        assert_eq!(clock.consumed(), 2);
        assert_eq!(rx.len(), 1);
    }

    #[test]
    fn a_full_queue_drops_the_newest_sample() {
        let (tx, rx) = sample_queue(2);
        assert!(tx.push(0.25));
        assert!(tx.push(0.5));
        assert!(!tx.push(0.75));
        assert_eq!(rx.len(), 2);
        assert_eq!(rx.pop(), Some(0.25));
    }

    #[test]
    fn clock_reports_seconds_and_resets() {
        let clock = FrameClock::new();
        clock.add(24_000);
        assert_eq!(clock.seconds(48_000), 0.5);
        clock.reset();
        assert_eq!(clock.consumed(), 0);
    }

    #[test]
    fn gain_round_trips() {
        let gain = Gain::default();
        assert_eq!(gain.get(), 1.0);
        gain.set(0.25);
        assert_eq!(gain.get(), 0.25);
        gain.set(-1.0);
        assert_eq!(gain.get(), 0.0);
    }
}
