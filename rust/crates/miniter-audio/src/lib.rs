#[cfg(feature = "media")]
pub mod beats;
#[cfg(feature = "media")]
pub mod codecs;
#[cfg(feature = "media")]
pub mod decode;
#[cfg(feature = "media")]
pub mod dsp;
#[cfg(feature = "media")]
pub mod loudness;
#[cfg(feature = "media")]
pub mod mix;
#[cfg(feature = "media")]
pub mod mp3;
pub mod playback;
#[cfg(feature = "media")]
pub mod probe;
#[cfg(feature = "media")]
pub mod util;
pub mod wav;
#[cfg(feature = "media")]
pub mod waveform;

#[cfg(feature = "media")]
pub use beats::{
    BeatDetectError, BeatDetectorConfig, BeatTrack, detect_beats, detect_beats_bytes,
    detect_beats_bytes_with_config, detect_beats_with_config, pick_onsets,
};
#[cfg(feature = "media")]
pub use decode::{
    DecodeAudioError, DecodedAudio, decode_audio_f32, decode_audio_f32_bytes, probe_has_audio_track,
};
#[cfg(feature = "media")]
pub use loudness::{
    ErrorCode, ExportMastering, LoudnessProfile, apply_export_mastering, integrated_lufs,
};
#[cfg(feature = "media")]
pub use mix::{
    AudioMixError, MixConfig, MixedAudio, mix_project_audio, mix_project_audio_with_source_map,
};
#[cfg(feature = "media")]
pub use mp3::{Mp3WriteError, write_mp3};
#[cfg(feature = "media")]
pub use probe::AudioMeta;
pub use wav::{WavWriteError, write_pcm16_wav};
#[cfg(feature = "media")]
pub use waveform::WaveformData;
