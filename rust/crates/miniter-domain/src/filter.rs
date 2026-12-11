use crate::mask::BlendMode;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Value;

#[allow(dead_code)]
fn default_effect_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoEffect {
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    pub filter: VideoFilter,
}

impl VideoEffect {
    pub fn new(filter: VideoFilter) -> Self {
        Self {
            enabled: true,
            filter,
        }
    }

    /// Singleton semantics: at most one of these filter types may be
    /// active on a clip; adding a second replaces the first.
    pub fn is_singleton(filter: &VideoFilter) -> bool {
        matches!(
            filter,
            VideoFilter::Crop { .. }
                | VideoFilter::Speed { .. }
                | VideoFilter::Reverse
                | VideoFilter::CanvasBackground { .. }
        )
    }

    /// Discriminant key used to find a conflicting singleton.
    pub fn singleton_key(filter: &VideoFilter) -> Option<&'static str> {
        match filter {
            VideoFilter::Crop { .. } => Some("Crop"),
            VideoFilter::Speed { .. } => Some("Speed"),
            VideoFilter::Reverse => Some("Reverse"),
            VideoFilter::CanvasBackground { .. } => Some("CanvasBackground"),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for VideoEffect {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;

        if value.get("filter").is_some() {
            #[derive(Deserialize)]
            struct Wire {
                enabled: Option<bool>,
                filter: VideoFilter,
            }

            let wire: Wire = serde_json::from_value(value).map_err(de::Error::custom)?;
            Ok(Self {
                enabled: wire.enabled.unwrap_or(true),
                filter: wire.filter,
            })
        } else {
            let filter: VideoFilter = serde_json::from_value(value).map_err(de::Error::custom)?;
            Ok(Self::new(filter))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum VideoFilter {
    Brightness {
        value: f32,
    },
    Contrast {
        value: f32,
    },
    Saturation {
        value: f32,
    },
    Grayscale,
    Blur {
        radius: f32,
        #[serde(default)]
        kind: BlurKind,
        #[serde(default)]
        angle: f32,
    },
    Sharpen {
        amount: f32,
    },
    Sepia,

    Hue {
        degrees: f32,
    },
    Crop {
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    },
    Rotate {
        degrees: f32,
    },
    Flip {
        horizontal: bool,
        vertical: bool,
    },
    Transform {
        scale: f32,
        #[serde(default)]
        scale_y: Option<f32>,
        translate_x: f32,
        translate_y: f32,
        rotate: f32,
    },
    Speed {
        factor: f64,
    },
    /// Reverse playback: frames are sampled back-to-front from the
    /// source range.
    Reverse,
    /// Canvas background fill for letterboxed frames: replaces the default
    /// black bars when the source aspect differs from the export frame.
    CanvasBackground {
        #[serde(default)]
        mode: CanvasBackgroundMode,
        /// Solid color as ARGB hex (matches `TextStyle` color encoding).
        /// Used when `mode` is `Color`.
        #[serde(default = "default_canvas_color")]
        color: String,
        /// Blur radius in pixels for `Blur` mode.
        #[serde(default = "default_canvas_blur")]
        blur_radius: f32,
    },
    ColorGrade {
        #[serde(default)]
        brightness: f32,
        #[serde(default = "default_grade_unity")]
        contrast: f32,
        #[serde(default = "default_grade_unity")]
        saturation: f32,
        #[serde(default)]
        vibrance: f32,
        #[serde(default)]
        temperature: f32,
        #[serde(default)]
        tint: f32,
        #[serde(default)]
        exposure: f32,
        #[serde(default = "default_grade_unity")]
        gamma: f32,
        #[serde(default)]
        lift: f32,
        #[serde(default = "default_grade_unity")]
        gain: f32,
        #[serde(default)]
        highlights: f32,
        #[serde(default)]
        shadows: f32,
    },
    ChromaKey {
        #[serde(default = "default_chroma_key_color")]
        key_color: String,
        #[serde(default = "default_chroma_tolerance")]
        tolerance: f32,
        #[serde(default = "default_chroma_softness")]
        softness: f32,
        #[serde(default = "default_chroma_spill")]
        spill: f32,
        #[serde(default)]
        spill_suppression: f32,
        #[serde(default)]
        choke: f32,
    },
    /// Path to a `.cube` LUT applied to the encoded values. An empty or
    /// unreadable file leaves the frame unchanged.
    Lut {
        #[serde(default)]
        path: String,
        #[serde(default = "default_lut_strength")]
        strength: f32,
    },
    Mosaic {
        #[serde(default)]
        kind: MosaicKind,
        #[serde(default = "default_mosaic_size")]
        size: f32,
    },
    Posterize {
        #[serde(default = "default_posterize_levels")]
        levels: f32,
    },
    Duotone {
        #[serde(default = "default_duotone_dark")]
        dark: String,
        #[serde(default = "default_duotone_light")]
        light: String,
    },
    Grain {
        #[serde(default = "default_grain_amount")]
        amount: f32,
        #[serde(default = "default_grain_size")]
        size: f32,
    },
    Vignette {
        #[serde(default = "default_vignette_amount")]
        amount: f32,
        #[serde(default = "default_vignette_radius")]
        radius: f32,
        #[serde(default = "default_vignette_softness")]
        softness: f32,
    },
    /// Invert RGB (alpha preserved).
    Invert,
    /// Solarize: values at or above mid-grey invert (255 - v), below pass through.
    Solarize,
    /// Mirror the right half onto the left (vertical axis at center).
    MirrorHorizontal,
    /// Mirror the bottom half onto the top (horizontal axis at center).
    MirrorVertical,
    /// Radial chromatic aberration: R and B channels sampled along the
    /// offset direction from frame center by `offset` pixels.
    ChromaticAberration {
        #[serde(default = "default_chromatic_aberration_offset")]
        offset: f32,
    },
    /// Swirl/twirl around frame center; `amount` is the peak rotation in
    /// radians at the center, falling off with distance.
    Swirl {
        #[serde(default = "default_swirl_amount")]
        amount: f32,
    },
    /// Sobel edge detection on luminance, edges as bright lines on black.
    EdgeDetect,
    /// One-click auto enhance: exposure lift, contrast and saturation
    /// stretch, plus a touch of sharpening. Params use the same units as
    /// the standalone Brightness/Contrast/Saturation/Sharpen filters.
    Enhance {
        #[serde(default)]
        brightness: f32,
        #[serde(default = "default_grade_unity")]
        contrast: f32,
        #[serde(default = "default_grade_unity")]
        saturation: f32,
        #[serde(default)]
        sharpness: f32,
    },
    /// Motion stabilization: per-sample correction offsets keyed by
    /// SOURCE time (microseconds), as normalized fractions of frame
    /// width/height to shift the image by at that time. Computed by the
    /// editor's analyze pass; empty offsets render unchanged.
    Stabilize {
        #[serde(default = "default_stabilize_smoothness")]
        smoothness: f32,
        #[serde(default)]
        offsets: Vec<StabilizeOffset>,
    },
    /// Cutout background blur: key out `key_color` with the same matte
    /// math as ChromaKey, keep the subject sharp, blur everything behind
    /// it. For chroma-keyed footage; empty key color keeps green screen.
    BackgroundBlur {
        #[serde(default = "default_chroma_key_color")]
        key_color: String,
        #[serde(default = "default_chroma_tolerance")]
        tolerance: f32,
        #[serde(default = "default_chroma_softness")]
        softness: f32,
        #[serde(default = "default_bg_blur_radius")]
        radius: f32,
    },
    /// ML subject cutout blur: a salient-subject segmentation mask keeps
    /// the subject sharp while the background is blurred by `radius`
    /// pixels. Needs a registered segmentation model (media-native
    /// `register_subject_model`); without one frames render unchanged.
    /// `feather` (0..1) softens the mask edge.
    SubjectBlur {
        #[serde(default = "default_subject_blur_radius")]
        radius: f32,
        #[serde(default = "default_subject_blur_feather")]
        feather: f32,
    },
    /// ML subject alpha cutout: the salient subject stays opaque and the
    /// background becomes transparent, for compositing over lower tracks.
    /// Needs a registered segmentation model; without one frames render
    /// unchanged. `feather` (0..1) softens the mask edge.
    SubjectCutout {
        #[serde(default = "default_subject_blur_feather")]
        feather: f32,
    },
    Opacity {
        value: f32,
    },
    BlendMode {
        mode: BlendMode,
    },
}

/// One stabilization correction sample: shift the frame by
/// (`dx` * width, `dy` * height) at source time `at_us`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct StabilizeOffset {
    pub at_us: i64,
    pub dx: f32,
    pub dy: f32,
}

fn default_stabilize_smoothness() -> f32 {
    0.5
}

fn default_bg_blur_radius() -> f32 {
    12.0
}

fn default_subject_blur_radius() -> f32 {
    18.0
}

fn default_subject_blur_feather() -> f32 {
    0.35
}

fn default_canvas_color() -> String {
    "FF000000".to_string()
}

fn default_canvas_blur() -> f32 {
    24.0
}

fn default_grade_unity() -> f32 {
    1.0
}

fn default_chroma_key_color() -> String {
    "FF00FF00".to_string()
}

fn default_chroma_tolerance() -> f32 {
    0.25
}

fn default_chroma_softness() -> f32 {
    0.1
}

fn default_chroma_spill() -> f32 {
    0.0
}

fn default_mosaic_size() -> f32 {
    16.0
}

fn default_vignette_amount() -> f32 {
    0.5
}

fn default_vignette_radius() -> f32 {
    0.6
}

fn default_vignette_softness() -> f32 {
    0.4
}

fn default_posterize_levels() -> f32 {
    8.0
}

fn default_duotone_dark() -> String {
    "FF1A1A3E".to_string()
}

fn default_duotone_light() -> String {
    "FFF2C14E".to_string()
}

fn default_grain_amount() -> f32 {
    0.15
}

fn default_grain_size() -> f32 {
    2.0
}

fn default_lut_strength() -> f32 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum BlurKind {
    #[default]
    Stack,
    Box,
    Gaussian,
    Motion,
    Radial,
    Zoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum MosaicKind {
    #[default]
    Square,
    Hexagon,
    Triangle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum CanvasBackgroundMode {
    /// Solid `color` fill.
    #[default]
    Color,
    /// Source frame scaled to cover, blurred by `blur_radius`, dimmed.
    Blur,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum AudioFilter {
    Volume {
        value: f32,
    },
    FadeIn {
        duration_us: i64,
    },
    FadeOut {
        duration_us: i64,
    },
    Normalize,
    /// Reverse playback of the clip's audio samples.
    Reverse,
    /// Constant-power stereo pan: -1.0 is full left, 0.0 is centred, 1.0 is
    /// full right. Mono sources pan from centre; values outside [-1, 1] clamp.
    Pan {
        value: f32,
    },
    /// Play one source channel (0-based): mono clipitems split off a
    /// multichannel file carry exactly one. Out-of-range indices silence.
    Channel {
        index: u16,
    },
    /// Graphic equaliser preset applied to the clip's decoded samples.
    Equalizer {
        #[serde(default)]
        preset: EqPreset,
    },
    /// Room reverb mixed under the clip's dry signal.
    Reverb {
        #[serde(default)]
        preset: ReverbPreset,
    },
    /// Lowers this clip's level while anything mixed before it is loud, which
    /// ducks a music bed under a voiceover on another track.
    Ducking {
        #[serde(default = "default_ducking_amount")]
        amount: f32,
        #[serde(default = "default_ducking_release_ms")]
        release_ms: i64,
    },
    Denoise {
        #[serde(default = "default_denoise_amount")]
        amount: f32,
    },
    /// Duration-preserving pitch shift by `semitones` (positive is higher:
    /// +12 is chipmunk octave-up, -12 is deep-voice octave-down).
    PitchShift {
        #[serde(default)]
        semitones: f32,
    },
    /// Ring modulation at `frequency_hz` (robot voice at ~30 Hz).
    RingMod {
        #[serde(default = "default_ring_mod_hz")]
        frequency_hz: f32,
    },
    /// Stereo echo: dry signal plus repeats every `time_us` decaying by
    /// feedback, wet level `mix` (0..1).
    Delay {
        #[serde(default = "default_delay_time_us")]
        time_us: i64,
        #[serde(default = "default_delay_feedback")]
        feedback: f32,
        #[serde(default = "default_delay_mix")]
        mix: f32,
    },
    /// Amplitude tremolo: gain LFO at `rate_hz`, `depth` 0..1.
    Tremolo {
        #[serde(default = "default_tremolo_rate_hz")]
        rate_hz: f32,
        #[serde(default = "default_tremolo_depth")]
        depth: f32,
    },
    /// Bit-depth reduction to `bits` bits per sample (lo-fi crush).
    BitCrush {
        #[serde(default = "default_bitcrush_bits")]
        bits: f32,
    },
    /// Flanger: short modulated delay sweep, `rate_hz` LFO over
    /// `depth_ms` sweep depth.
    Flanger {
        #[serde(default = "default_flanger_rate_hz")]
        rate_hz: f32,
        #[serde(default = "default_flanger_depth_ms")]
        depth_ms: f32,
    },
    /// Chorus: widened modulated-delay ensemble around a `depth_ms`
    /// sweep on a 20 ms base delay, wet level `mix` (0..1).
    Chorus {
        #[serde(default = "default_chorus_rate_hz")]
        rate_hz: f32,
        #[serde(default = "default_chorus_depth_ms")]
        depth_ms: f32,
        #[serde(default = "default_chorus_mix")]
        mix: f32,
    },
    /// Soft-clipping drive distortion, `drive` >= 1 (tanh waveshape,
    /// loudness-normalized so small signals stay near unity).
    Distortion {
        #[serde(default = "default_distortion_drive")]
        drive: f32,
    },
    /// Noise gate: silence below linear `threshold` (0..1) with a
    /// `release_ms` gain ramp back up.
    Gate {
        #[serde(default = "default_gate_threshold")]
        threshold: f32,
        #[serde(default = "default_gate_release_ms")]
        release_ms: i64,
    },
    /// Peak compressor: signals above linear `threshold` are reduced by
    /// `ratio`:1 with smoothed gain.
    Compressor {
        #[serde(default = "default_compressor_threshold")]
        threshold: f32,
        #[serde(default = "default_compressor_ratio")]
        ratio: f32,
    },
    /// Peak limiter: hard ceiling at linear `ceiling` (0..1) with
    /// lookahead-free smoothed gain.
    Limiter {
        #[serde(default = "default_limiter_ceiling")]
        ceiling: f32,
    },
    /// ML voice isolation: replace the clip audio with the separated
    /// vocals stem (HTDemucs). No-op when no separator model is
    /// registered with the audio engine.
    VoiceIsolate,
}

fn default_ducking_amount() -> f32 {
    0.6
}

fn default_ducking_release_ms() -> i64 {
    400
}

fn default_denoise_amount() -> f32 {
    0.5
}

fn default_ring_mod_hz() -> f32 {
    30.0
}

fn default_chromatic_aberration_offset() -> f32 {
    6.0
}

fn default_swirl_amount() -> f32 {
    2.0
}

fn default_delay_time_us() -> i64 {
    250_000
}

fn default_delay_feedback() -> f32 {
    0.35
}

fn default_delay_mix() -> f32 {
    0.3
}

fn default_tremolo_rate_hz() -> f32 {
    5.0
}

fn default_tremolo_depth() -> f32 {
    0.5
}

fn default_bitcrush_bits() -> f32 {
    8.0
}

fn default_flanger_rate_hz() -> f32 {
    0.25
}

fn default_flanger_depth_ms() -> f32 {
    3.0
}

fn default_chorus_rate_hz() -> f32 {
    0.3
}

fn default_chorus_depth_ms() -> f32 {
    8.0
}

fn default_chorus_mix() -> f32 {
    0.5
}

fn default_distortion_drive() -> f32 {
    4.0
}

fn default_gate_threshold() -> f32 {
    0.05
}

fn default_gate_release_ms() -> i64 {
    100
}

fn default_compressor_threshold() -> f32 {
    0.5
}

fn default_compressor_ratio() -> f32 {
    4.0
}

fn default_limiter_ceiling() -> f32 {
    0.95
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum EqPreset {
    #[default]
    Natural,
    AmRadio,
    BassBooster,
    BassReducer,
    BgmMode,
    HipHop,
    Jazz,
    Pop,
    RnB,
    Rock,
    TrebleBooster,
    TrebleReducer,
    Voice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[non_exhaustive]
pub enum ReverbPreset {
    #[default]
    Studio,
    Bathroom,
    Cathedral,
    Cave,
    Arena,
    Church,
    ConcertHall,
    EchoRoom,
    HallDelay,
    SpringReverb,
}
