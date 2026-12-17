use rubato::audioadapter_buffers::{SizeError, direct::InterleavedSlice};
use rubato::{
    Async, FixedAsync, Resampler, Resizable, SincInterpolationParameters, WindowFunction,
};

const BLOCK: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum ResampleError {
    #[error("invalid audio rate, channel count or partial frame")]
    InvalidFormat,
    #[error("resampler setup: {0}")]
    Construction(#[from] rubato::ResamplerConstructionError),
    #[error("resampler buffers: {0}")]
    Buffers(#[from] SizeError),
    #[error("resampling: {0}")]
    Process(#[from] rubato::ResampleError),
}

pub struct StreamResampler {
    inner: Option<Async<f32>>,
    channels: usize,
    input_rate: u32,
    output_rate: u32,
    input_frames: u64,
    output_frames: u64,
    trim: usize,
    mapped: Vec<f32>,
    scratch: Vec<f32>,
}

impl StreamResampler {
    pub fn new(input_rate: u32, output_rate: u32, channels: usize) -> Result<Self, ResampleError> {
        let ratio = output_rate as f64 / input_rate as f64;
        if !(1..=256).contains(&channels) || !(1.0 / 256.0..=256.0).contains(&ratio) {
            return Err(ResampleError::InvalidFormat);
        }
        let inner = if input_rate == output_rate {
            None
        } else {
            let params = SincInterpolationParameters::new(64, WindowFunction::BlackmanHarris2);
            Some(Async::new_sinc(
                ratio,
                1.0,
                &params,
                BLOCK,
                channels,
                FixedAsync::Input,
            )?)
        };
        let trim = inner.as_ref().map_or(0, Resampler::output_delay);
        let capacity = inner.as_ref().map_or(0, Resampler::output_frames_max);
        Ok(Self {
            inner,
            channels,
            input_rate,
            output_rate,
            input_frames: 0,
            output_frames: 0,
            trim,
            mapped: Vec::new(),
            scratch: vec![0.0; capacity * channels],
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn process(
        &mut self,
        input: &[f32],
        input_channels: usize,
    ) -> Result<Vec<f32>, ResampleError> {
        if input_channels == 0 || !input.len().is_multiple_of(input_channels) {
            return Err(ResampleError::InvalidFormat);
        }
        let frames = input.len() / input_channels;
        let mut output = Vec::new();
        for chunk in input.chunks(BLOCK * input_channels) {
            let samples = if input_channels == self.channels {
                chunk
            } else {
                self.mapped.clear();
                for frame in chunk.chunks_exact(input_channels) {
                    if self.channels == 1 {
                        self.mapped
                            .push(frame.iter().sum::<f32>() / input_channels as f32);
                    } else {
                        self.mapped
                            .extend((0..self.channels).map(|c| frame[c.min(input_channels - 1)]));
                    }
                }
                &self.mapped
            };
            let Some(inner) = &mut self.inner else {
                output.extend_from_slice(samples);
                continue;
            };
            let count = samples.len() / self.channels;
            inner.set_chunk_size(count)?;
            let src = InterleavedSlice::new(samples, self.channels, count)?;
            let capacity = self.scratch.len() / self.channels;
            let mut dst = InterleavedSlice::new_mut(&mut self.scratch, self.channels, capacity)?;
            let (_, written) = inner.process_into_buffer(&src, &mut dst, None)?;
            let skip = self.trim.min(written);
            self.trim -= skip;
            output.extend_from_slice(&self.scratch[skip * self.channels..written * self.channels]);
        }
        self.input_frames += frames as u64;
        self.output_frames += (output.len() / self.channels) as u64;
        Ok(output)
    }

    pub fn flush(&mut self) -> Result<Vec<f32>, ResampleError> {
        let expected = (u128::from(self.input_frames) * u128::from(self.output_rate))
            .div_ceil(u128::from(self.input_rate)) as u64;
        let remaining = expected.saturating_sub(self.output_frames) as usize * self.channels;
        let mut tail = Vec::new();
        if remaining > 0 {
            let zeros = vec![0.0; BLOCK * self.channels];
            while tail.len() < remaining {
                tail.extend(self.process(&zeros, self.channels)?);
            }
            tail.truncate(remaining);
        }
        self.reset();
        Ok(tail)
    }

    pub fn reset(&mut self) {
        if let Some(inner) = &mut self.inner {
            inner.reset();
            self.trim = inner.output_delay();
        }
        self.input_frames = 0;
        self.output_frames = 0;
    }

    pub fn process_all(
        mut self,
        input: &[f32],
        channels: usize,
    ) -> Result<Vec<f32>, ResampleError> {
        let mut out = self.process(input, channels)?;
        out.extend(self.flush()?);
        Ok(out)
    }
}

pub fn resample_interleaved(
    input: &[f32],
    from: u32,
    to: u32,
    channels: usize,
) -> Result<Vec<f32>, ResampleError> {
    StreamResampler::new(from, to, channels)?.process_all(input, channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_boundaries_preserve_stereo_duration_and_tail() {
        let input: Vec<_> = (0..4410)
            .flat_map(|i| [(i as f32 * 0.13).sin(), 0.0])
            .collect();
        let whole = resample_interleaved(&input, 44100, 48000, 2).unwrap();
        let mut stream = StreamResampler::new(44100, 48000, 2).unwrap();
        let mut split = Vec::new();
        for chunk in input.chunks(94) {
            split.extend(stream.process(chunk, 2).unwrap());
        }
        split.extend(stream.flush().unwrap());
        assert_eq!(whole.len(), 9600);
        assert_eq!(split.len(), whole.len());
        assert!(split.iter().zip(&whole).all(|(x, y)| (x - y).abs() < 1e-4));
        assert!(split.chunks_exact(2).all(|frame| frame[1] == 0.0));
        assert!(split[9500..].iter().any(|s| s.abs() > 0.8));
        assert!(stream.flush().unwrap().is_empty());
    }
}
