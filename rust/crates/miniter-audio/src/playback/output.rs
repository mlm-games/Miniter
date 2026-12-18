use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SizedSample};

use super::{FrameClock, Gain, OutputFormat, OutputSample, SampleReceiver, fill_output};

impl OutputSample for cpal::I24 {
    fn from_f32(sample: f32) -> Self {
        Self::new_unchecked(i32::from_f32(sample) >> 8)
    }
}

impl OutputSample for cpal::U24 {
    fn from_f32(sample: f32) -> Self {
        Self::new_unchecked((u32::from_f32(sample) >> 8) as i32)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error("audio output unavailable")]
    NoDevice,
    #[error("audio device: {0}")]
    Device(#[from] cpal::Error),
    #[error("unsupported output sample format: {0:?}")]
    UnsupportedFormat(SampleFormat),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

fn host() -> cpal::Host {
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    if cpal::available_hosts().contains(&cpal::HostId::AudioWorklet)
        && let Ok(host) = cpal::host_from_id(cpal::HostId::AudioWorklet)
    {
        return host;
    }
    cpal::default_host()
}

fn describe(device: cpal::Device) -> Option<AudioDevice> {
    Some(AudioDevice {
        id: device.id().ok()?.to_string(),
        name: device.description().ok()?.name().to_owned(),
    })
}

pub fn input_devices() -> Result<Vec<AudioDevice>, OutputError> {
    Ok(cpal::default_host()
        .input_devices()?
        .filter_map(describe)
        .collect())
}

pub fn output_devices() -> Result<Vec<AudioDevice>, OutputError> {
    Ok(host().output_devices()?.filter_map(describe).collect())
}

pub struct OutputDevice {
    device: cpal::Device,
    config: cpal::SupportedStreamConfig,
}

impl OutputDevice {
    pub fn select(id: Option<&str>, preferred_rate: Option<u32>) -> Result<Self, OutputError> {
        let host = host();
        let device = match id.filter(|s| !s.is_empty()) {
            None => host.default_output_device(),
            Some(id) => host.device_by_id(&id.parse::<cpal::DeviceId>()?),
        }
        .ok_or(OutputError::NoDevice)?;
        let default = device.default_output_config()?;
        let config = preferred_rate
            .and_then(|rate| {
                device
                    .supported_output_configs()
                    .ok()?
                    .filter(|c| {
                        c.channels() == default.channels()
                            && c.sample_format() == default.sample_format()
                    })
                    .find_map(|c| c.try_with_sample_rate(rate))
            })
            .unwrap_or(default);
        if config.channels() == 0 || config.sample_rate() == 0 {
            return Err(OutputError::NoDevice);
        }
        Ok(Self { device, config })
    }

    pub fn format(&self) -> OutputFormat {
        OutputFormat::new(self.config.channels(), self.config.sample_rate())
    }

    pub fn open_queue(
        self,
        rx: SampleReceiver,
        gain: Gain,
        clock: FrameClock,
        playing: Arc<AtomicBool>,
    ) -> Result<OutputStream, OutputError> {
        let channels = usize::from(self.config.channels());
        self.open_source(move |buffer| {
            if playing.load(Ordering::Acquire) {
                fill_output(buffer, &rx, channels, gain.get(), &clock);
            } else {
                buffer.fill(0.0);
            }
        })
    }

    pub fn open_source(
        self,
        mut source: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<OutputStream, OutputError> {
        let format = self.format();
        let healthy = Arc::new(AtomicBool::new(true));
        let status = healthy.clone();
        let error = move |err: cpal::Error| {
            use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
            if !matches!(err.kind(), DeviceChanged | RealtimeDenied | Xrun) {
                status.store(false, Ordering::Release);
            }
            log::warn!("audio output: {err}");
        };
        let config = self.config.config();
        macro_rules! build {
            ($ty:ty) => {
                self.device.build_output_stream(
                    config,
                    convert::<$ty>(format.channels, source),
                    error,
                    None,
                )?
            };
        }
        let stream = match self.config.sample_format() {
            SampleFormat::F32 => self.device.build_output_stream(
                config,
                move |buf: &mut [f32], _| source(buf),
                error,
                None,
            )?,
            SampleFormat::F64 => build!(f64),
            SampleFormat::I8 => build!(i8),
            SampleFormat::I16 => build!(i16),
            SampleFormat::I24 => build!(cpal::I24),
            SampleFormat::I32 => build!(i32),
            SampleFormat::I64 => build!(i64),
            SampleFormat::U8 => build!(u8),
            SampleFormat::U16 => build!(u16),
            SampleFormat::U24 => build!(cpal::U24),
            SampleFormat::U32 => build!(u32),
            SampleFormat::U64 => build!(u64),
            other => return Err(OutputError::UnsupportedFormat(other)),
        };
        Ok(OutputStream {
            stream,
            format,
            healthy,
        })
    }
}

fn convert<T: SizedSample + OutputSample>(
    channels: u16,
    mut source: impl FnMut(&mut [f32]) + Send + 'static,
) -> impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static {
    let mut scratch = vec![0.0; 1024 * usize::from(channels)];
    move |data, _| {
        for block in data.chunks_mut(scratch.len()) {
            let buf = &mut scratch[..block.len()];
            source(buf);
            for (dst, &sample) in block.iter_mut().zip(buf.iter()) {
                *dst = T::from_f32(sample);
            }
        }
    }
}

pub struct OutputStream {
    stream: cpal::Stream,
    format: OutputFormat,
    healthy: Arc<AtomicBool>,
}

impl OutputStream {
    pub fn format(&self) -> OutputFormat {
        self.format
    }
    pub fn is_healthy(&self) -> bool {
        self.healthy.load(Ordering::Acquire)
    }
    pub fn health(&self) -> Arc<AtomicBool> {
        self.healthy.clone()
    }
    pub fn play(&self) -> Result<(), OutputError> {
        self.stream.play().map_err(Into::into)
    }
    pub fn pause(&self) -> Result<(), OutputError> {
        self.stream.pause().map_err(Into::into)
    }
}

pub fn open_output(
    rx: SampleReceiver,
    gain: Gain,
    clock: FrameClock,
) -> Result<OutputStream, OutputError> {
    OutputDevice::select(None, None)?.open_queue(rx, gain, clock, Arc::new(AtomicBool::new(true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twenty_four_bit_conversion_keeps_the_full_range() {
        assert_eq!(cpal::I24::from_f32(-1.0).inner(), -8_388_608);
        assert_eq!(cpal::I24::from_f32(0.0).inner(), 0);
        assert_eq!(cpal::I24::from_f32(1.0).inner(), 8_388_607);
        assert_eq!(cpal::U24::from_f32(-1.0).inner(), 0);
        assert_eq!(cpal::U24::from_f32(0.0).inner(), 8_388_608);
        assert_eq!(cpal::U24::from_f32(1.0).inner(), 16_777_215);
    }
}
