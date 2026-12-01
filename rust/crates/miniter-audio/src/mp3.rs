use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Mp3WriteError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("MP3 encode error: {0}")]
    Encode(String),
    #[error("Invalid sample rate")]
    InvalidSampleRate,
    #[error("Invalid channel count")]
    InvalidChannelCount,
    #[error("Invalid bitrate")]
    InvalidBitrate,
}

/// Write interleaved f32 PCM as a Layer III stream, CBR at `bitrate_kbps`, with
/// the LAME-style Info tag that keeps a decode gapless.
///
/// `channels` is 1 or 2, as [`crate::mix::MixedAudio`] carries. The bitrate is
/// snapped to the nearest value the layer allows at `sample_rate`.
pub fn write_mp3(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[f32],
    bitrate_kbps: u32,
) -> Result<(), Mp3WriteError> {
    if sample_rate == 0 {
        return Err(Mp3WriteError::InvalidSampleRate);
    }
    if channels != 1 && channels != 2 {
        return Err(Mp3WriteError::InvalidChannelCount);
    }
    if bitrate_kbps == 0 {
        return Err(Mp3WriteError::InvalidBitrate);
    }

    let mut encoder = rusty_mp3::Mp3Encoder::new(rusty_mp3::Mp3EncoderConfig {
        bitrate_kbps,
        vbr_quality: None,
    });
    encoder
        .push_pcm_f32(samples, channels, sample_rate)
        .map_err(|why| Mp3WriteError::Encode(why.to_string()))?;
    encoder.finish();

    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    loop {
        match encoder.next_packet() {
            Ok(packet) => writer.write_all(&packet)?,
            Err(rusty_mp3::Error::Eof) => break,
            Err(why) => return Err(Mp3WriteError::Encode(why.to_string())),
        }
    }
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(sample_rate: u32, channels: u16, seconds: u32, freq: f32) -> Vec<f32> {
        let frames = sample_rate as usize * seconds as usize;
        (0..frames * channels as usize)
            .map(|i| {
                let t = (i / channels as usize) as f32 / sample_rate as f32;
                (t * freq * std::f32::consts::TAU).sin() * 0.5
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    /// Correlation of the written signal against its decode, allowing for the
    /// codec delay a decoder may leave in front of the audio. Measured on a
    /// window in the middle so the delay search stays cheap.
    fn best_correlation(written: &[f32], decoded: &[f32]) -> f64 {
        let window = 2048usize;
        let probe = written.len() / 2;
        let source = &written[probe.min(written.len().saturating_sub(window))
            ..(probe + window).min(written.len())];
        let mut best = -1.0f64;
        for lag in -1400isize..=1400 {
            let start = probe as isize + lag;
            if start < 0 || start as usize + source.len() > decoded.len() {
                continue;
            }
            let other = &decoded[start as usize..start as usize + source.len()];
            let mean_s = source.iter().map(|&s| s as f64).sum::<f64>() / source.len() as f64;
            let mean_o = other.iter().map(|&s| s as f64).sum::<f64>() / other.len() as f64;
            let (mut dot, mut energy_s, mut energy_o) = (0.0, 0.0, 0.0);
            for (x, y) in source.iter().zip(other) {
                let x = *x as f64 - mean_s;
                let y = *y as f64 - mean_o;
                dot += x * y;
                energy_s += x * x;
                energy_o += y * y;
            }
            if energy_s > 0.0 && energy_o > 0.0 {
                best = best.max(dot / (energy_s.sqrt() * energy_o.sqrt()));
            }
        }
        best
    }

    #[test]
    fn an_mp3_write_decodes_back_to_the_tone() {
        let dir = std::env::temp_dir().join("miniter-mp3-write-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.mp3");
        let sample_rate = 48_000;
        let channels = 1;
        let written = tone(sample_rate, channels, 2, 997.0);
        write_mp3(&path, sample_rate, channels, &written, 192).unwrap();

        let decoded = crate::decode::decode_audio_f32(&path).unwrap();
        assert_eq!(decoded.sample_rate, sample_rate, "mp3 kept the sample rate");
        assert_eq!(decoded.channels, channels, "mp3 kept the channel count");
        assert_eq!(
            decoded.frames(),
            written.len(),
            "the Info tag kept the decode gapless"
        );
        let correlation = best_correlation(&written, &decoded.samples);
        assert!(
            correlation > 0.999,
            "the 997 Hz tone survived the round trip, measured correlation {correlation:.4}"
        );
    }

    #[test]
    fn a_stereo_mp3_write_decodes_back_to_both_channels() {
        let dir = std::env::temp_dir().join("miniter-mp3-write-stereo-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.mp3");
        let sample_rate = 44_100;
        let channels = 2;
        let written = tone(sample_rate, channels, 2, 997.0);
        write_mp3(&path, sample_rate, channels, &written, 128).unwrap();

        let decoded = crate::decode::decode_audio_f32(&path).unwrap();
        assert_eq!(decoded.channels, channels);
        let source: [Vec<f32>; 2] = [
            written.iter().step_by(2).copied().collect(),
            written.iter().skip(1).step_by(2).copied().collect(),
        ];
        let heard: [Vec<f32>; 2] = [
            decoded.samples.iter().step_by(2).copied().collect(),
            decoded.samples.iter().skip(1).step_by(2).copied().collect(),
        ];
        for (index, (written, decoded)) in source.iter().zip(heard.iter()).enumerate() {
            let correlation = best_correlation(written, decoded);
            assert!(
                correlation > 0.999,
                "channel {index} survived the round trip, measured correlation {correlation:.4}"
            );
        }
        let level = rms(&decoded.samples) / rms(&written);
        assert!(
            (level - 1.0).abs() < 0.01,
            "mp3 level matches the input, measured {level:.4}"
        );
    }

    #[test]
    fn an_mp3_write_refuses_a_channel_count_mp3_cannot_carry() {
        let dir = std::env::temp_dir().join("miniter-mp3-write-refuse-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.mp3");
        let written = tone(48_000, 3, 1, 997.0);
        let refusal = write_mp3(&path, 48_000, 3, &written, 192).unwrap_err();
        assert!(
            refusal.to_string().contains("channel"),
            "the refusal names the limit, got {refusal}"
        );
        assert!(!path.exists(), "no file was written");
    }

    #[test]
    fn an_mp3_write_refuses_a_bitrate_it_cannot_snap() {
        let dir = std::env::temp_dir().join("miniter-mp3-write-refuse-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.mp3");
        let written = tone(48_000, 1, 1, 997.0);
        let refusal = write_mp3(&path, 48_000, 1, &written, 0).unwrap_err();
        assert!(
            refusal.to_string().contains("bitrate"),
            "the refusal names the limit, got {refusal}"
        );
        assert!(!path.exists(), "no file was written");
    }
}