use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(feature = "output")]
mod output;
#[cfg(feature = "output")]
pub use output::*;
#[cfg(feature = "resample")]
mod resample;
#[cfg(feature = "resample")]
pub use resample::*;
#[cfg(all(feature = "media", feature = "output"))]
mod preview;
#[cfg(all(feature = "media", feature = "output"))]
pub use preview::PreviewPlayer;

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

    pub fn samples_per_second(self) -> usize {
        self.samples_for_seconds(1.0)
    }

    pub fn samples_for_seconds(self, seconds: f32) -> usize {
        let frames = (self.sample_rate as f64 * f64::from(seconds)) as usize;
        frames.saturating_mul(self.channels as usize)
    }
}

#[derive(Clone)]
pub struct SampleSender(Arc<Mutex<rtrb::Producer<f32>>>);

#[derive(Clone)]
pub struct SampleReceiver(Arc<Mutex<rtrb::Consumer<f32>>>);

pub fn sample_queue(capacity: usize) -> (SampleSender, SampleReceiver) {
    let (tx, rx) = rtrb::RingBuffer::new(capacity.max(1));
    (
        SampleSender(Arc::new(Mutex::new(tx))),
        SampleReceiver(Arc::new(Mutex::new(rx))),
    )
}

impl SampleSender {
    pub fn len(&self) -> usize {
        let tx = self.0.lock().unwrap();
        tx.buffer().capacity() - tx.slots()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&self, sample: f32) -> bool {
        self.push_frames(&[sample], 1) == 1
    }

    pub fn extend(&self, samples: impl IntoIterator<Item = f32>) -> usize {
        let mut tx = self.0.lock().unwrap();
        let mut count = 0;
        for sample in samples {
            if tx.is_abandoned() || tx.push(sample).is_err() {
                break;
            }
            count += 1;
        }
        count
    }

    pub fn push_frames(&self, samples: &[f32], channels: usize) -> usize {
        let mut tx = self.0.lock().unwrap();
        if channels == 0 || tx.is_abandoned() {
            return 0;
        }
        let frames = samples.len().min(tx.slots()) / channels;
        if frames > 0 {
            tx.push_entire_slice(&samples[..frames * channels]).unwrap();
        }
        frames
    }
}

impl SampleReceiver {
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().slots()
    }

    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }

    pub fn pop(&self) -> Option<f32> {
        self.0.try_lock().ok()?.pop().ok()
    }

    pub fn clear(&self, clock: &FrameClock) {
        let mut rx = self.0.lock().unwrap();
        let count = rx.slots();
        if count > 0 {
            rx.read_chunk(count).unwrap().commit_all();
        }
        clock.reset();
    }
}

#[derive(Clone, Default)]
pub struct FrameClock(Arc<AtomicU64>);

impl FrameClock {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn consumed(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
    pub fn add(&self, frames: u64) {
        self.0.fetch_add(frames, Ordering::AcqRel);
    }
    pub fn take(&self) -> u64 {
        self.0.swap(0, Ordering::AcqRel)
    }
    pub fn reset(&self) {
        self.0.store(0, Ordering::Release);
    }
    pub fn seconds(&self, sample_rate: u32) -> f64 {
        if sample_rate == 0 {
            0.0
        } else {
            self.consumed() as f64 / sample_rate as f64
        }
    }
}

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
        sample.into()
    }
}

macro_rules! integer_samples {
    ($($signed:ty => $unsigned:ty),*) => {$(
        impl OutputSample for $signed {
            fn from_f32(sample: f32) -> Self {
                (sample * -(<$signed>::MIN as f32)).round() as Self
            }
        }
        impl OutputSample for $unsigned {
            fn from_f32(sample: f32) -> Self {
                (<$signed>::from_f32(sample) as Self) ^ (1 << (<$signed>::BITS - 1))
            }
        }
    )*};
}

integer_samples!(i8 => u8, i16 => u16, i32 => u32, i64 => u64);

pub fn fill_output<T: OutputSample>(
    data: &mut [T],
    rx: &SampleReceiver,
    channels: usize,
    gain: f32,
    clock: &FrameClock,
) -> usize {
    let Ok(mut rx) = rx.0.try_lock() else {
        data.fill(T::from_f32(0.0));
        return 0;
    };
    let channels = channels.max(1);
    let frames = data.len().min(rx.slots()) / channels;
    let count = frames * channels;
    if count > 0 {
        let chunk = rx.read_chunk(count).unwrap();
        let (head, tail) = chunk.as_slices();
        for (dst, &sample) in data.iter_mut().zip(head.iter().chain(tail)) {
            *dst = T::from_f32(sample * gain);
        }
        chunk.commit_all();
        clock.add(frames as u64);
    }
    data[count..].fill(T::from_f32(0.0));
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_backpressure_wrap_underrun_and_seek() {
        let (tx, rx) = sample_queue(5);
        let clock = FrameClock::new();
        let block = [1.0, -1.0, 0.5, -0.5, 0.25, -0.25];
        assert_eq!(tx.push_frames(&block, 2), 2);
        assert_eq!(tx.push_frames(&block[4..], 2), 0);
        let mut first = [0i16; 2];
        fill_output(&mut first, &rx, 2, 1.0, &clock);
        assert_eq!(first, [i16::MAX, i16::MIN]);
        assert_eq!(tx.push_frames(&block[4..], 2), 1);
        let mut data = [0u16; 6];
        assert_eq!(fill_output(&mut data, &rx, 2, 0.5, &clock), 2);
        assert_eq!(data, [40960, 24576, 36864, 28672, 32768, 32768]);
        assert_eq!(clock.consumed(), 3);
        tx.push_frames(&block, 2);
        rx.clear(&clock);
        assert_eq!(clock.consumed(), 0);
        assert!(tx.is_empty());
    }
}
