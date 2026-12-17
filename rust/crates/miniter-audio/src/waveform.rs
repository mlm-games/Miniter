use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::io::MediaSourceStream;

use crate::util;

#[derive(Debug, Clone)]
pub struct WaveformData {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples_per_bucket: u64,
    pub peaks: Vec<(f32, f32)>,
}

#[derive(Debug, thiserror::Error)]
pub enum WaveformError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("No audio track found")]
    NoAudioTrack,
    #[error("Invalid bucket count: must be > 0")]
    InvalidBucketCount,
    #[error("Symphonia error: {0}")]
    Symphonia(#[from] symphonia::core::errors::Error),
}

pub fn extract_waveform(path: &Path, target_buckets: usize) -> Result<WaveformData, WaveformError> {
    let (mss, ext) = util::open_mss_from_path(path)?;
    extract_waveform_stream(mss, Buckets::Mono(target_buckets), ext.as_deref())
}

pub fn extract_waveform_bytes(
    bytes: &[u8],
    target_buckets: usize,
    extension_hint: Option<&str>,
) -> Result<WaveformData, WaveformError> {
    let (mss, ext) = util::open_mss_from_bytes(bytes, extension_hint);
    extract_waveform_stream(mss, Buckets::Mono(target_buckets), ext.as_deref())
}

enum Buckets {
    Mono(usize),
    EnvelopePerSecond(u32),
}

pub fn peak_envelope(path: &Path, per_second: u32) -> Result<Vec<f32>, WaveformError> {
    let (mss, ext) = util::open_mss_from_path(path)?;
    envelope(mss, ext.as_deref(), per_second)
}

pub fn peak_envelope_bytes(
    bytes: &[u8],
    extension: Option<&str>,
    per_second: u32,
) -> Result<Vec<f32>, WaveformError> {
    let (mss, ext) = util::open_mss_from_bytes(bytes, extension);
    envelope(mss, ext.as_deref(), per_second)
}

fn envelope(
    mss: MediaSourceStream,
    extension: Option<&str>,
    per_second: u32,
) -> Result<Vec<f32>, WaveformError> {
    let data = extract_waveform_stream(mss, Buckets::EnvelopePerSecond(per_second), extension)?;
    Ok(data.peaks.into_iter().map(|(_, peak)| peak).collect())
}

fn extract_waveform_stream(
    mss: MediaSourceStream,
    buckets: Buckets,
    extension_hint: Option<&str>,
) -> Result<WaveformData, WaveformError> {
    if matches!(buckets, Buckets::Mono(0) | Buckets::EnvelopePerSecond(0)) {
        return Err(WaveformError::InvalidBucketCount);
    }

    let mut reader = util::probe(mss, extension_hint)?;

    let track = reader
        .tracks()
        .iter()
        .find(|t| t.codec_params.as_ref().and_then(|p| p.audio()).is_some())
        .ok_or(WaveformError::NoAudioTrack)?;

    let track_id = track.id;
    let audio_params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .cloned()
        .ok_or(WaveformError::NoAudioTrack)?;
    let sample_rate = audio_params.sample_rate.unwrap_or(44_100);
    let channels = audio_params
        .channels
        .as_ref()
        .map(|c| c.count() as u16)
        .unwrap_or(1);

    let total_samples = track.num_frames.unwrap_or(sample_rate as u64 * 300);
    let samples_per_bucket = match buckets {
        Buckets::Mono(target) => total_samples / target as u64,
        Buckets::EnvelopePerSecond(rate) => u64::from(sample_rate / rate),
    }
    .max(1);

    let mut decoder = crate::codecs::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())?;

    let mut peaks = Vec::new();
    let mut interleaved = Vec::<f32>::new();
    let mut bucket_min: f32 = 0.0;
    let mut bucket_max: f32 = 0.0;
    let mut bucket_has_value = false;
    let mut bucket_count: u64 = 0;

    loop {
        let packet = match muxfin::demux::media::next_for_track(&mut *reader, track_id) {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => return Err(e.into()),
        };

        let decoded = decoder.decode(&packet)?;

        let channels_usize = decoded.spec().channels().count().max(1);
        interleaved.clear();
        decoded.copy_to_vec_interleaved(&mut interleaved);

        for frame in interleaved.chunks_exact(channels_usize) {
            let mono = match buckets {
                Buckets::Mono(_) => frame.iter().sum::<f32>() / channels_usize as f32,
                Buckets::EnvelopePerSecond(_) => {
                    frame.iter().fold(0.0_f32, |peak, s| peak.max(s.abs()))
                }
            };

            if !bucket_has_value {
                bucket_min = mono;
                bucket_max = mono;
                bucket_has_value = true;
            } else {
                bucket_min = bucket_min.min(mono);
                bucket_max = bucket_max.max(mono);
            }

            bucket_count += 1;

            if bucket_count >= samples_per_bucket {
                peaks.push((bucket_min, bucket_max));
                bucket_has_value = false;
                bucket_count = 0;
            }
        }
    }

    if bucket_has_value {
        peaks.push((bucket_min, bucket_max));
    }

    Ok(WaveformData {
        sample_rate,
        channels,
        samples_per_bucket,
        peaks,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn envelope_keeps_opposite_channels_and_partial_tail() {
        let mut pcm = vec![0.0; 802];
        pcm[..2].copy_from_slice(&[1.0, -1.0]);
        pcm[801] = -0.5;
        let wav = crate::wav::encode_pcm16_wav(8000, 2, &pcm).unwrap();
        let peaks = super::peak_envelope_bytes(&wav, Some("wav"), 20).unwrap();
        assert_eq!(peaks.len(), 2);
        assert!(peaks[0] > 0.99);
        assert!((peaks[1] - 0.5).abs() < 0.001);
    }
}
