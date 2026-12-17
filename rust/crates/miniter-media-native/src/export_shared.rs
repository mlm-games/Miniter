use crate::filters;
use crate::mux::{MkvMuxer, Mp4Muxer, OpusTrackConfigOut};
use fast_image_resize::images::{Image, ImageRef};
use fast_image_resize::{PixelType, Resizer};
use fontdue::{Font, FontSettings};
use miniter_audio::mix::MixedAudio;

use miniter_domain::Project;
use miniter_domain::filter::{BlurKind, MosaicKind, VideoFilter};
use miniter_domain::mask::{
    BlendMode, MaskComposition, MaskEffect, MaskMode, MaskOperation, MaskPoint, MaskShape,
    MaskSource, MaskTransform, MaskVertex,
};
use miniter_domain::shape::{ShapeKind, ShapeStyle};
use miniter_domain::text_overlay::{TextAlignment, TextOverlay};
use miniter_domain::time::TimeRange;
use miniter_domain::transition::TransitionKind;
use miniter_render_plan::transition_blend::wipe_coverage;
use std::io::Write;

pub(crate) fn audio_track_config(audio: &EncodedOpus, sample_rate: u32) -> OpusTrackConfigOut {
    OpusTrackConfigOut {
        sample_rate,
        channels: audio.channels,
        preskip_48k: audio.preskip_48k,
    }
}

/// Clamp a profile audio bitrate (kbps) to the range the Opus encoders
/// accept. The UI clamps 32..=510, but profiles can arrive from disk or
/// older versions with anything, so every encode path goes through this.
pub(crate) fn normalize_audio_bitrate_kbps(requested: u32) -> u32 {
    requested.clamp(32, OPUS_MAX_BITRATE_KBPS)
}

/// Absolute ceiling for Opus (libopus tops out at 510 kbps).
pub(crate) const OPUS_MAX_BITRATE_KBPS: u32 = 510;

pub(crate) const GIF_MAX_LONG_EDGE: u32 = 640;
pub(crate) const GIF_MAX_FPS: f64 = 50.0;
pub(crate) const GIF_QUANTIZE_SPEED: i32 = 10;

pub(crate) fn gif_dimensions(width: u32, height: u32) -> (u32, u32) {
    let long_edge = width.max(height);
    if long_edge <= GIF_MAX_LONG_EDGE {
        return (width, height);
    }
    let scale = f64::from(GIF_MAX_LONG_EDGE) / f64::from(long_edge);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

pub(crate) fn gif_frame_rate(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 {
        fps.min(GIF_MAX_FPS)
    } else {
        30.0
    }
}

/// Floor for video ABR targets. Below this the rate controller cannot
/// converge sanely, so every video path clamps up (never down into a
/// silent CQP mode that ignores the caller's rate request).
pub(crate) const MIN_VIDEO_BITRATE_KBPS: u32 = 500;

/// Ceiling for video ABR targets. 200 Mbps exceeds any sane export; the cap
/// exists so a corrupt profile value can never overflow the kbps→bps
/// multiply (u32::MAX kbps * 1000 would wrap).
pub(crate) const MAX_VIDEO_BITRATE_KBPS: u32 = 200_000;

/// Normalize a profile video bitrate (kbps) into encoder bps.
///
/// Single choke point: every H.264/AV1 session (SW and HW, native and wasm)
/// goes through this, so no call site multiplies raw profile values and the
/// `kbps * 1000` overflow class is gone by construction (`saturating_mul`).
pub(crate) fn video_bitrate_bps(bitrate_kbps: u32) -> u32 {
    bitrate_kbps
        .clamp(MIN_VIDEO_BITRATE_KBPS, MAX_VIDEO_BITRATE_KBPS)
        .saturating_mul(1000)
}

/// Opus supports 8/12/16/24/48 kHz. Snap a profile value to the nearest
/// supported rate so a corrupt/legacy profile can never fail encoder init.
pub(crate) fn normalize_audio_sample_rate(requested: u32) -> u32 {
    const SUPPORTED: [u32; 5] = [8_000, 12_000, 16_000, 24_000, 48_000];
    if requested == 0 {
        return 48_000;
    }
    let mut best = SUPPORTED[4];
    let mut best_dist = u32::MAX;
    for rate in SUPPORTED {
        let dist = requested.abs_diff(rate);
        if dist < best_dist {
            best_dist = dist;
            best = rate;
        }
    }
    best
}

/// Mix config resolved from the export profile (was `MixConfig::default()`
/// everywhere, which silently dropped the profile's `audio_sample_rate`).
pub(crate) fn mix_config_for_profile(sample_rate: u32) -> miniter_audio::mix::MixConfig {
    miniter_audio::mix::MixConfig {
        sample_rate: normalize_audio_sample_rate(sample_rate),
        channels: 2,
    }
}

pub(crate) fn mix_audio_in_range(mixed: MixedAudio, range: Option<TimeRange>) -> MixedAudio {
    let Some(range) = range else {
        return mixed;
    };
    let channels = mixed.channels.max(1) as usize;
    let frames = mixed.samples.len() / channels;
    let (first, last) = audio_sample_bounds(range, mixed.sample_rate);
    let first = first.min(frames);
    let last = last.clamp(first, frames);
    MixedAudio {
        sample_rate: mixed.sample_rate,
        channels: mixed.channels,
        samples: mixed.samples[first * channels..last * channels].to_vec(),
    }
}

fn audio_sample_bounds(range: TimeRange, sample_rate: u32) -> (usize, usize) {
    let rate = sample_rate.max(1) as i128;
    let first = (range.start.as_micros().max(0) as i128 * rate) / 1_000_000;
    let last = ((range.end.as_micros().max(0) as i128 * rate) + 999_999) / 1_000_000;
    (first as usize, last as usize)
}

pub(crate) fn apply_export_mastering_from_profile(project: &Project, mixed: &mut MixedAudio) {
    let Some(target_lufs) = project.export_profile.loudness_normalization.target_lufs() else {
        return;
    };
    let outcome = miniter_audio::loudness::apply_export_mastering(
        &mut mixed.samples,
        mixed.sample_rate,
        mixed.channels,
        target_lufs,
        project.export_profile.limiter_ceiling_db,
    );
    log::info!(
        "export mastering: measured {:?} LUFS, loudness gain {:.2} dB, ceiling gain {:.2} dB",
        outcome.measured_lufs,
        outcome.loudness_gain_db,
        outcome.ceiling_gain_db,
    );
}

/// Write audio packets to an MP4 muxer.
/// `start_anchor_us` must be 0: mixed audio is already timeline-aligned, so
/// adding the first decoded video PTS would shift audio out of sync.
pub(crate) fn write_audio_packets<W: Write>(
    muxer: &mut Mp4Muxer<W>,
    audio: &EncodedOpus,
    start_anchor_us: u64,
) -> Result<(), crate::mux::MuxError> {
    debug_assert_eq!(
        start_anchor_us, 0,
        "audio is timeline-aligned; non-zero anchor shifts audio"
    );
    for packet in &audio.packets {
        let pts = start_anchor_us.saturating_add(packet.pts_us);
        muxer.write_audio_sample_at(pts, &packet.bytes)?;
    }
    Ok(())
}

/// Write audio packets to a Matroska muxer (same timeline-aligned
/// contract as [`write_audio_packets`]).
pub(crate) fn write_audio_packets_mkv<W: Write>(
    muxer: &mut MkvMuxer<W>,
    audio: &EncodedOpus,
) -> Result<(), crate::mux::MuxError> {
    for packet in &audio.packets {
        muxer.write_audio_sample_at(packet.pts_us, &packet.bytes)?;
    }
    Ok(())
}

/// Map an f64 fps to an exact rational (num, den) for IVF/rav1e timebases.
/// Handles NTSC-style rates (24000/1001 etc.) instead of rounding to int.
pub(crate) fn fps_to_rational(fps: f64) -> (u32, u32) {
    if !fps.is_finite() || fps <= 0.0 {
        return (30, 1);
    }
    const NTSC: &[(f64, (u32, u32))] = &[
        (24000.0 / 1001.0, (24000, 1001)),
        (30000.0 / 1001.0, (30000, 1001)),
        (60000.0 / 1001.0, (60000, 1001)),
        (120000.0 / 1001.0, (120000, 1001)),
    ];
    for (target, rational) in NTSC {
        if (fps - target).abs() < 0.01 {
            return *rational;
        }
    }
    let rounded = fps.round();
    if (fps - rounded).abs() < 0.005 && (1.0..=240.0).contains(&rounded) {
        return (rounded as u32, 1);
    }
    let num = (fps * 1000.0).round().max(1.0) as u32;
    (num, 1000)
}

/// Convert a PTS in microseconds to IVF timebase ticks: pts_us * num / (den * 1e6).
pub(crate) fn pts_us_to_timebase(pts_us: u64, fps_num: u32, fps_den: u32) -> u64 {
    let num = fps_num.max(1) as u128;
    let den = fps_den.max(1) as u128;
    ((pts_us as u128 * num) / (den * 1_000_000)).min(u64::MAX as u128) as u64
}

/// Write soft subtitle samples to an MP4 muxer.
pub(crate) fn write_soft_subtitle_samples<W: Write>(
    muxer: &mut Mp4Muxer<W>,
    samples: &[SoftSubtitleSample],
) -> Result<(), crate::mux::MuxError> {
    for sample in samples {
        muxer.write_subtitle_sample_at(
            sample.start_us.max(0) as u64,
            sample.duration_us.max(1) as u64,
            &sample.text,
        )?;
    }
    Ok(())
}

/// Write soft subtitle samples to a Matroska muxer.
///
/// `Ssa`/`Ass` tracks emit per-event Blocks (styling preserved);
/// `MovText`/unconfigured tracks fall back to plain UTF-8 text.
pub(crate) fn write_soft_subtitle_samples_mkv<W: Write>(
    muxer: &mut MkvMuxer<W>,
    samples: &[SoftSubtitleSample],
) -> Result<(), crate::mux::MuxError> {
    for (index, sample) in samples.iter().enumerate() {
        let read_order = (index + 1) as u32;
        if let Some(event) = sample.ass_event.as_ref() {
            muxer.write_ass_event_at(
                sample.start_us.max(0) as u64,
                sample.duration_us.max(1) as u64,
                read_order,
                event,
            )?;
        } else {
            muxer.write_subtitle_sample_at(
                sample.start_us.max(0) as u64,
                sample.duration_us.max(1) as u64,
                &sample.text,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn clip_subtitle_samples_to_range(
    samples: Vec<SoftSubtitleSample>,
    range: Option<TimeRange>,
) -> Vec<SoftSubtitleSample> {
    let Some(range) = range else {
        return samples;
    };
    let range_start = range.start.as_micros();
    let range_end = range.end.as_micros();
    let mut clipped = Vec::with_capacity(samples.len());
    for sample in samples {
        let start = sample.start_us.max(range_start);
        let end = (sample.start_us + sample.duration_us).min(range_end);
        if end <= start {
            continue;
        }
        clipped.push(SoftSubtitleSample {
            start_us: start - range_start,
            duration_us: end - start,
            text: sample.text,
            ass_event: sample.ass_event,
        });
    }
    clipped
}

/// A soft subtitle cue mapped onto the export timeline.
///
/// `ass_event` carries the full Dialogue event (style, margins, effect)
/// for `Ssa`/`Ass` Matroska tracks; `text` is the plain-text fallback
/// used for MP4/MovText tracks and burn-in rendering.
#[derive(Debug, Clone)]
pub(crate) struct SoftSubtitleSample {
    pub start_us: i64,
    pub duration_us: i64,
    pub text: String,
    pub ass_event: Option<muxfin::codec::ass::AssEvent>,
}

#[derive(Debug, Clone)]
pub(crate) struct EncodedOpusPacket {
    pub pts_us: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct EncodedOpus {
    pub channels: u16,
    pub packets: Vec<EncodedOpusPacket>,
    /// Encoder sample rate the packets were produced at (Opus-supported
    /// rate, post-normalization, not mix rate....). Used for the MP4
    /// audio track declaration; the Ogg muxer always signals 48 kHz.
    pub sample_rate: u32,
    /// Encoder lookahead in 48 kHz samples (RFC 7845 `pre-skip`): decoders
    /// trim this many samples off the start on playback. Packet PTS are
    /// already delay-compensated, so this is metadata, not a second offset.
    pub preskip_48k: u16,
}

pub(crate) fn transparent_rgba(width: usize, height: usize) -> Vec<u8> {
    vec![0u8; width * height * 4]
}

pub(crate) fn opaque_black(width: usize, height: usize) -> Vec<u8> {
    let mut buf = vec![0u8; width * height * 4];
    for px in buf.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    buf
}

pub(crate) fn alpha_over(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.chunks_exact(4))
    {
        alpha_over_pixel(d, s);
    }
}

pub(crate) fn alpha_over_with_offset(
    dst: &mut [u8],
    src: &[u8],
    dst_w: usize,
    dst_h: usize,
    src_w: usize,
    src_h: usize,
    dx: i32,
    dy: i32,
) {
    debug_assert_eq!(dst.len(), dst_w * dst_h * 4);
    debug_assert_eq!(src.len(), src_w * src_h * 4);

    for y in 0..src_h as i32 {
        let ty = y + dy;
        if ty < 0 || ty >= dst_h as i32 {
            continue;
        }
        for x in 0..src_w as i32 {
            let tx = x + dx;
            if tx < 0 || tx >= dst_w as i32 {
                continue;
            }

            let si = ((y as usize * src_w) + x as usize) * 4;
            let di = ((ty as usize * dst_w) + tx as usize) * 4;

            if si + 4 <= src.len() && di + 4 <= dst.len() {
                alpha_over_pixel(&mut dst[di..di + 4], &src[si..si + 4]);
            }
        }
    }
}

pub(crate) fn alpha_over_wipe(
    dst: &mut [u8],
    src: &[u8],
    width: usize,
    height: usize,
    kind: TransitionKind,
    progress: f32,
) {
    if width == 0 || height == 0 {
        return;
    }
    let w = width as f32;
    let h = height as f32;
    let len = width * height * 4;
    if dst.len() < len || src.len() < len {
        return;
    }

    for y in 0..height {
        for x in 0..width {
            let coverage = wipe_coverage(kind, x as f32, y as f32, w, h, progress);
            if coverage <= 0.0 {
                continue;
            }
            let i = (y * width + x) * 4;
            if coverage >= 1.0 {
                alpha_over_pixel(&mut dst[i..i + 4], &src[i..i + 4]);
            } else {
                let scaled = [
                    src[i],
                    src[i + 1],
                    src[i + 2],
                    ((src[i + 3] as f32) * coverage).round().clamp(0.0, 255.0) as u8,
                ];
                alpha_over_pixel(&mut dst[i..i + 4], &scaled);
            }
        }
    }
}

pub(crate) fn alpha_over_pixel(dst: &mut [u8], src: &[u8]) {
    blend_over_pixel(dst, src, BlendMode::Normal);
}

pub fn blend_over(dst: &mut [u8], src: &[u8], mode: BlendMode) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.chunks_exact(4))
    {
        blend_over_pixel(d, s, mode);
    }
}

fn blend_channel(mode: BlendMode, cb: f32, cs: f32) -> f32 {
    fn hard_light(cb: f32, cs: f32) -> f32 {
        if cs <= 0.5 {
            2.0 * cs * cb
        } else {
            1.0 - 2.0 * (1.0 - cs) * (1.0 - cb)
        }
    }
    fn color_dodge(cb: f32, cs: f32) -> f32 {
        if cb <= 0.0 {
            0.0
        } else if cs >= 1.0 {
            1.0
        } else {
            (cb / (1.0 - cs)).min(1.0)
        }
    }
    fn color_burn(cb: f32, cs: f32) -> f32 {
        if cb >= 1.0 {
            1.0
        } else if cs <= 0.0 {
            0.0
        } else {
            1.0 - ((1.0 - cb) / cs).min(1.0)
        }
    }
    fn reflect(cb: f32, cs: f32) -> f32 {
        if cs >= 1.0 {
            1.0
        } else {
            ((cb * cb) / (1.0 - cs)).min(1.0)
        }
    }

    match mode {
        BlendMode::Normal => cs,
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => hard_light(cs, cb),
        BlendMode::Darken => cb.min(cs),
        BlendMode::Lighten => cb.max(cs),
        BlendMode::ColorDodge => color_dodge(cb, cs),
        BlendMode::ColorBurn => color_burn(cb, cs),
        BlendMode::HardLight => hard_light(cb, cs),
        BlendMode::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 {
                    ((16.0 * cb - 12.0) * cb + 4.0) * cb
                } else {
                    cb.sqrt()
                };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        BlendMode::Difference => (cb - cs).abs(),
        BlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        BlendMode::LinearDodge => (cb + cs).min(1.0),
        BlendMode::LinearBurn => (cb + cs - 1.0).max(0.0),
        BlendMode::LinearLight => {
            if cs <= 0.5 {
                (cb + 2.0 * cs - 1.0).max(0.0)
            } else {
                (cb + 2.0 * cs - 1.0).min(1.0)
            }
        }
        BlendMode::VividLight => {
            if cs <= 0.5 {
                color_burn(cb, 2.0 * cs)
            } else {
                color_dodge(cb, 2.0 * cs - 1.0)
            }
        }
        BlendMode::PinLight => {
            if cs <= 0.5 {
                cb.min(2.0 * cs)
            } else {
                cb.max(2.0 * cs - 1.0)
            }
        }
        BlendMode::HardMix => {
            if cb + cs >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        BlendMode::Subtract => (cb - cs).max(0.0),
        BlendMode::Average => (cb + cs) * 0.5,
        BlendMode::Negation => 1.0 - (1.0 - cb - cs).abs(),
        BlendMode::Phoenix => (cb.min(cs) - cb.max(cs) + 1.0).clamp(0.0, 1.0),
        BlendMode::Reflect => reflect(cb, cs),
        BlendMode::Glow => reflect(cs, cb),
        _ => cs,
    }
}

pub fn blend_over_pixel(dst: &mut [u8], src: &[u8], mode: BlendMode) {
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;

    if sa <= 0.0 {
        return;
    }

    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }

    for c in 0..3 {
        let sv = src[c] as f32 / 255.0;
        let dv = dst[c] as f32 / 255.0;
        let out = (blend_channel(mode, dv, sv) * sa + dv * da * (1.0 - sa)) / out_a;
        dst[c] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

trait MaskScalar:
    Copy
    + std::ops::Add<Output = Self>
    + std::ops::Sub<Output = Self>
    + std::ops::Mul<Output = Self>
    + std::ops::Div<Output = Self>
{
    const HALF: Self;
}

impl MaskScalar for f32 {
    const HALF: f32 = 0.5;
}

impl MaskScalar for f64 {
    const HALF: f64 = 0.5;
}

fn mask_point_px<T: MaskScalar>(nx: T, ny: T, sin_r: T, cos_r: T, wf: T, hf: T) -> (T, T) {
    let aspect = hf / wf;
    let rx = (nx - T::HALF) * cos_r - (ny - T::HALF) * sin_r * aspect + T::HALF;
    let ry = (nx - T::HALF) * sin_r / aspect + (ny - T::HALF) * cos_r + T::HALF;
    (rx * wf, ry * hf)
}

/// Render a mask shape to a grayscale RGBA buffer.
/// White (255,255,255,255) = fully opaque mask, Black (0,0,0,0) = fully transparent.
pub(crate) fn render_mask_shape(
    shape: &MaskShape,
    transform: &MaskTransform,
    expansion: f32,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut mask = vec![0u8; width * height * 4];
    let expansion = if expansion.is_finite() {
        expansion
    } else {
        0.0
    };

    match shape {
        MaskShape::Rectangle {
            left,
            top,
            right,
            bottom,
        } => {
            let rad = transform.rotate.to_radians();
            let (sin_r, cos_r) = rad.sin_cos();
            let wf = width as f32;
            let hf = height as f32;

            let nl = left.clamp(0.0, 1.0);
            let nt = top.clamp(0.0, 1.0);
            let nr = right.clamp(0.0, 1.0);
            let nb = bottom.clamp(0.0, 1.0);
            let ncx = (nl + nr) / 2.0;
            let ncy = (nt + nb) / 2.0;
            let hw = (((nr - nl) * transform.scale / 2.0).abs() + expansion / wf).max(0.0);
            let hh = (((nb - nt) * transform.scale / 2.0).abs() + expansion / hf).max(0.0);

            let tcx = (ncx - 0.5) * transform.scale + 0.5 + transform.translate_x;
            let tcy = (ncy - 0.5) * transform.scale + 0.5 + transform.translate_y;

            let (scx, scy) = mask_point_px(tcx, tcy, sin_r, cos_r, wf, hf);

            let corners = [
                (tcx - hw, tcy - hh),
                (tcx + hw, tcy - hh),
                (tcx + hw, tcy + hh),
                (tcx - hw, tcy + hh),
            ];

            let mut min_x = wf;
            let mut max_x = 0.0f32;
            let mut min_y = hf;
            let mut max_y = 0.0f32;

            for (nx, ny) in corners {
                let (sx, sy) = mask_point_px(nx, ny, sin_r, cos_r, wf, hf);
                min_x = min_x.min(sx);
                max_x = max_x.max(sx);
                min_y = min_y.min(sy);
                max_y = max_y.max(sy);
            }

            let l = (min_x.round() as i32).clamp(0, width as i32 - 1) as usize;
            let t = (min_y.round() as i32).clamp(0, height as i32 - 1) as usize;
            let r = ((max_x.round() as i32).saturating_add(1)).clamp(l as i32 + 1, width as i32) as usize;
            let b = ((max_y.round() as i32).saturating_add(1)).clamp(t as i32 + 1, height as i32) as usize;

            let min_u = ((tcx - hw) * wf).round() - tcx * wf;
            let max_u = ((tcx + hw) * wf).round() - tcx * wf;
            let min_v = ((tcy - hh) * hf).round() - tcy * hf;
            let max_v = ((tcy + hh) * hf).round() - tcy * hf;

            for y in t..b {
                for x in l..r {
                    let px = x as f32 - scx;
                    let py = y as f32 - scy;
                    let u = px * cos_r + py * sin_r;
                    let v = -px * sin_r + py * cos_r;
                    if u >= min_u && u <= max_u && v >= min_v && v <= max_v {
                        let i = (y * width + x) * 4;
                        mask[i] = 255;
                        mask[i + 1] = 255;
                        mask[i + 2] = 255;
                        mask[i + 3] = 255;
                    }
                }
            }
        }
        MaskShape::Ellipse {
            center_x,
            center_y,
            radius_x,
            radius_y,
        } => {
            let rad = transform.rotate.to_radians();
            let (sin_r, cos_r) = rad.sin_cos();
            let wf = width as f32;
            let hf = height as f32;

            let ncx = center_x.clamp(0.0, 1.0);
            let ncy = center_y.clamp(0.0, 1.0);
            let tcx = (ncx - 0.5) * transform.scale + 0.5 + transform.translate_x;
            let tcy = (ncy - 0.5) * transform.scale + 0.5 + transform.translate_y;

            let (scx, scy) = mask_point_px(tcx, tcy, sin_r, cos_r, wf, hf);

            let rrx = (radius_x.clamp(0.0, 0.5) * transform.scale).max(0.001);
            let rry = (radius_y.clamp(0.0, 0.5) * transform.scale).max(0.001);

            let srx = (rrx * wf + expansion).max(0.0);
            let sry = (rry * hf + expansion).max(0.0);

            for y in 0..height {
                for x in 0..width {
                    let px = x as f32 - scx;
                    let py = y as f32 - scy;
                    let u = px * cos_r + py * sin_r;
                    let v = -px * sin_r + py * cos_r;
                    let dx = u / srx;
                    let dy = v / sry;
                    if dx * dx + dy * dy <= 1.0 {
                        let i = (y * width + x) * 4;
                        mask[i] = 255;
                        mask[i + 1] = 255;
                        mask[i + 2] = 255;
                        mask[i + 3] = 255;
                    }
                }
            }
        }
        _ => {}
    }

    mask
}

/// Apply a mask buffer to modulate the alpha channel of an RGBA image.
/// mask is a grayscale RGBA buffer where luminance determines opacity.
/// Composite every enabled shape mask onto a frame, in list order.
///
/// This is the renderer's per-node mask pass lifted out for callers that hold a
/// finished frame (the preview grab), so what the canvas shows matches what the
/// export writes.
pub fn apply_masks_to_frame(pixels: &mut [u8], width: u32, height: u32, masks: &[MaskEffect]) {
    let w = width as usize;
    let h = height as usize;
    if pixels.len() != w.saturating_mul(h).saturating_mul(4) {
        return;
    }
    let active: Vec<(&MaskEffect, &MaskShape, f32, bool)> = masks
        .iter()
        .filter(|m| m.enabled)
        .filter_map(|mask| {
            let MaskSource::Shape {
                shape,
                feather,
                invert,
            } = &mask.source
            else {
                return None;
            };
            Some((mask, shape, *feather, *invert))
        })
        .collect();
    if active.is_empty() {
        return;
    }
    let modes: Option<Vec<MaskMode>> = active.iter().map(|(mask, ..)| mask.mode).collect();
    let Some(modes) = modes else {
        apply_legacy_masks(pixels, w, h, &active);
        return;
    };
    let start = modes.first().map_or(0.0, |mode| mode.start());
    let mut coverage = vec![start; w * h];
    for ((mask, shape, feather, invert), mode) in active.into_iter().zip(modes) {
        let values = mask_values(mask, shape, feather, invert, w, h);
        for (acc, value) in coverage.iter_mut().zip(values) {
            *acc = mode.combine(*acc, value).clamp(0.0, 1.0);
        }
    }
    for (px, value) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(coverage) {
        let alpha = px[3] as f32 / 255.0;
        px[3] = ((alpha * value).clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

fn apply_legacy_masks(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    masks: &[(&MaskEffect, &MaskShape, f32, bool)],
) {
    for (mask, shape, feather, invert) in masks {
        let values = mask_values(mask, shape, *feather, *invert, width, height);
        for (px, value) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(values) {
            let current = px[3] as f32 / 255.0;
            let new_alpha = match mask.composition {
                MaskComposition::Replace => current * value,
                MaskComposition::Union => current.max(value),
                MaskComposition::Intersect => current.min(value),
                MaskComposition::Subtract => (current - value).max(0.0),
                _ => current * value,
            };
            px[3] = (new_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[cfg(test)]
mod mask_frame_tests {
    use super::*;

    fn mask(left: f32, right: f32) -> MaskEffect {
        MaskEffect::shape(MaskShape::Rectangle {
            left,
            top: 0.0,
            right,
            bottom: 1.0,
        })
    }

    fn opaque(w: usize, h: usize) -> Vec<u8> {
        vec![255u8; w * h * 4]
    }

    #[test]
    fn shape_mask_clears_alpha_outside_the_shape() {
        let (w, h) = (4u32, 4u32);
        let mut pixels = opaque(w as usize, h as usize);
        apply_masks_to_frame(&mut pixels, w, h, &[mask(0.0, 0.5)]);

        let alpha = |x: usize, y: usize| pixels[(y * w as usize + x) * 4 + 3];
        assert_eq!(alpha(0, 2), 255, "inside the mask stays opaque");
        assert_eq!(alpha(3, 2), 0, "outside the mask is cleared");
    }

    #[test]
    fn disabled_masks_do_not_touch_the_frame() {
        let (w, h) = (4u32, 4u32);
        let mut pixels = opaque(w as usize, h as usize);
        let mut disabled = mask(0.0, 0.5);
        disabled.enabled = false;
        apply_masks_to_frame(&mut pixels, w, h, &[disabled]);

        assert!(pixels.iter().all(|b| *b == 255), "frame must be untouched");
    }

    #[test]
    fn mismatched_buffer_is_left_alone() {
        let mut pixels = opaque(4, 4);
        let before = pixels.clone();
        apply_masks_to_frame(&mut pixels, 100, 100, &[mask(0.0, 0.5)]);
        assert_eq!(pixels, before, "a wrong-sized buffer must not be indexed");
    }
}

pub(crate) const FLATTEN_TOLERANCE: f64 = 0.05;

fn mask_operation_value(operation: MaskOperation, pixel: &[u8]) -> f32 {
    match operation {
        MaskOperation::Alpha => pixel[3] as f32 / 255.0,
        MaskOperation::Luma => {
            let r = pixel[0] as f32 / 255.0;
            let g = pixel[1] as f32 / 255.0;
            let b = pixel[2] as f32 / 255.0;
            0.299 * r + 0.587 * g + 0.114 * b
        }
        MaskOperation::InvertAlpha => 1.0 - pixel[3] as f32 / 255.0,
        MaskOperation::InvertLuma => {
            let r = pixel[0] as f32 / 255.0;
            let g = pixel[1] as f32 / 255.0;
            let b = pixel[2] as f32 / 255.0;
            1.0 - (0.299 * r + 0.587 * g + 0.114 * b)
        }
        _ => pixel[3] as f32 / 255.0,
    }
}

fn mask_values(
    mask: &MaskEffect,
    shape: &MaskShape,
    feather: f32,
    invert: bool,
    width: usize,
    height: usize,
) -> Vec<f32> {
    let opacity = if mask.opacity.is_finite() {
        mask.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let feather = if feather.is_finite() {
        feather.max(0.0)
    } else {
        0.0
    };
    if let MaskShape::Path { vertices, closed } = shape {
        let mut values = render_path_mask(
            vertices,
            *closed,
            &mask.transform,
            mask.expansion,
            feather,
            width,
            height,
        );
        if invert {
            for value in &mut values {
                *value = 1.0 - *value;
            }
        }
        return values
            .into_iter()
            .map(|value| {
                let value = match mask.operation {
                    MaskOperation::InvertAlpha | MaskOperation::InvertLuma => 1.0 - value,
                    _ => value,
                };
                value * opacity
            })
            .collect();
    }
    let mut rgba = render_mask_shape(shape, &mask.transform, mask.expansion, width, height);
    if feather > 0.0 {
        feather_mask(&mut rgba, width, height, feather);
    }
    if invert {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = 255 - px[0];
            px[1] = 255 - px[1];
            px[2] = 255 - px[2];
            px[3] = 255 - px[3];
        }
    }
    rgba.chunks_exact(4)
        .map(|pixel| mask_operation_value(mask.operation, pixel) * opacity)
        .collect()
}

fn render_path_mask(
    vertices: &[MaskVertex],
    closed: bool,
    transform: &MaskTransform,
    expansion: f32,
    feather: f32,
    width: usize,
    height: usize,
) -> Vec<f32> {
    let mut out = vec![0.0f32; width.saturating_mul(height)];
    if width == 0 || height == 0 {
        return out;
    }
    let expansion = if expansion.is_finite() {
        expansion
    } else {
        0.0
    };
    let feather = if feather.is_finite() {
        feather.max(0.0)
    } else {
        0.0
    };
    let points = flatten_mask_path(vertices, closed, transform, width, height);
    let band = expansion.abs() + feather.max(1.0) * 0.5 + 1.0;
    for (y, row) in out.chunks_exact_mut(width).enumerate() {
        mask_row(&points, y, band, expansion, feather, row);
    }
    out
}

fn flatten_mask_path(
    vertices: &[MaskVertex],
    closed: bool,
    transform: &MaskTransform,
    width: usize,
    height: usize,
) -> Vec<[f32; 2]> {
    let n = vertices.len();
    if n == 0 || width == 0 || height == 0 {
        return Vec::new();
    }
    if vertices.iter().any(|v| {
        !v.p.x.is_finite()
            || !v.p.y.is_finite()
            || !v.t_in.x.is_finite()
            || !v.t_in.y.is_finite()
            || !v.t_out.x.is_finite()
            || !v.t_out.y.is_finite()
    }) {
        return Vec::new();
    }
    let scale = if transform.scale.is_finite() {
        transform.scale as f64
    } else {
        1.0
    };
    let tx = if transform.translate_x.is_finite() {
        transform.translate_x as f64
    } else {
        0.0
    };
    let ty = if transform.translate_y.is_finite() {
        transform.translate_y as f64
    } else {
        0.0
    };
    let rotate = if transform.rotate.is_finite() {
        transform.rotate as f64
    } else {
        0.0
    };
    let (sin_r, cos_r) = rotate.to_radians().sin_cos();
    let wf = width as f64;
    let hf = height as f64;
    let point = |p: MaskPoint| {
        let nx = (p.x as f64 - 0.5) * scale + 0.5 + tx;
        let ny = (p.y as f64 - 0.5) * scale + 0.5 + ty;
        let (rx, ry) = mask_point_px(nx, ny, sin_r, cos_r, wf, hf);
        [rx, ry]
    };
    let tangent = |t: MaskPoint| {
        let x = t.x as f64 * scale;
        let y = t.y as f64 * scale;
        let aspect = hf / wf;
        [
            (x * cos_r - y * sin_r * aspect) * wf,
            (x * sin_r / aspect + y * cos_r) * hf,
        ]
    };
    let points: Vec<[f64; 2]> = vertices.iter().map(|v| point(v.p)).collect();
    let t_in: Vec<[f64; 2]> = vertices.iter().map(|v| tangent(v.t_in)).collect();
    let t_out: Vec<[f64; 2]> = vertices.iter().map(|v| tangent(v.t_out)).collect();
    let mut segments: Vec<([f64; 2], [f64; 2], [f64; 2], [f64; 2])> = Vec::with_capacity(n);
    if n >= 2 {
        let count = if closed { n } else { n - 1 };
        for i in 0..count {
            let j = (i + 1) % n;
            let p0 = points[i];
            let p3 = points[j];
            segments.push((
                p0,
                [p0[0] + t_out[i][0], p0[1] + t_out[i][1]],
                [p3[0] + t_in[j][0], p3[1] + t_in[j][1]],
                p3,
            ));
        }
        if !closed {
            let p0 = points[n - 1];
            let p3 = points[0];
            segments.push((
                p0,
                [p0[0] + t_out[n - 1][0], p0[1] + t_out[n - 1][1]],
                [p3[0] + t_in[0][0], p3[1] + t_in[0][1]],
                p3,
            ));
        }
    }
    let mut out = Vec::new();
    out.push([points[0][0] as f32, points[0][1] as f32]);
    let tol = FLATTEN_TOLERANCE.max(1e-4);
    let last = segments.len().saturating_sub(1);
    for (i, (p0, c1, c2, p3)) in segments.iter().enumerate() {
        let straight = {
            let d1 = ((c1[0] - p0[0]).powi(2) + (c1[1] - p0[1]).powi(2)).sqrt();
            let d2 = ((c2[0] - p3[0]).powi(2) + (c2[1] - p3[1]).powi(2)).sqrt();
            d1 < 1e-12 && d2 < 1e-12
        };
        if !straight {
            let d1 = (p0[0] - 2.0 * c1[0] + c2[0]).hypot(p0[1] - 2.0 * c1[1] + c2[1]);
            let d2 = (c1[0] - 2.0 * c2[0] + p3[0]).hypot(c1[1] - 2.0 * c2[1] + p3[1]);
            let m = d1.max(d2);
            let steps = (((0.75 * m / tol).sqrt()).ceil() as usize).clamp(1, 256);
            for k in 1..steps {
                let t = k as f64 / steps as f64;
                let u = 1.0 - t;
                let x = p0[0] * (u * u * u)
                    + c1[0] * (3.0 * u * u * t)
                    + c2[0] * (3.0 * u * t * t)
                    + p3[0] * (t * t * t);
                let y = p0[1] * (u * u * u)
                    + c1[1] * (3.0 * u * u * t)
                    + c2[1] * (3.0 * u * t * t)
                    + p3[1] * (t * t * t);
                out.push([x as f32, y as f32]);
            }
        }
        if i != last {
            out.push([p3[0] as f32, p3[1] as f32]);
        }
    }
    out
}

fn falloff(s: f32, feather: f32) -> f32 {
    let w = feather.max(1.0);
    let u = (s / w + 0.5).clamp(0.0, 1.0);
    let smooth = u * u * (3.0 - 2.0 * u);
    u + (smooth - u) * feather.min(1.0)
}

fn seg_dist2(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (qx, qy) = (px - a[0], py - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        ((qx * dx + qy * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (ex, ey) = (qx - dx * t, qy - dy * t);
    ex * ex + ey * ey
}

fn mask_row(points: &[[f32; 2]], y: usize, band: f32, expansion: f32, feather: f32, out: &mut [f32]) {
    let n = points.len();
    let py = y as f32 + 0.5;
    if n < 3 {
        out.fill(falloff(-band + expansion, feather));
        return;
    }
    let mut cross: Vec<(f32, i32)> = Vec::new();
    let mut near: Vec<([f32; 2], [f32; 2], f32, f32)> = Vec::new();
    for i in 0..n {
        let a = points[i];
        let c = points[(i + 1) % n];
        if (a[1] <= py) != (c[1] <= py) {
            let t = (py - a[1]) / (c[1] - a[1]);
            cross.push((a[0] + (c[0] - a[0]) * t, if c[1] > a[1] { 1 } else { -1 }));
        }
        if py >= a[1].min(c[1]) - band && py <= a[1].max(c[1]) + band {
            near.push((a, c, a[0].min(c[0]) - band, a[0].max(c[0]) + band));
        }
    }
    cross.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut ci = 0;
    let mut wind = 0;
    let b2 = band * band;
    for (x, value) in out.iter_mut().enumerate() {
        let px = x as f32 + 0.5;
        while ci < cross.len() && cross[ci].0 < px {
            wind += cross[ci].1;
            ci += 1;
        }
        let inside = wind != 0;
        let mut d2 = b2;
        for (a, c, x0, x1) in &near {
            if px >= *x0 && px <= *x1 {
                d2 = d2.min(seg_dist2(px, py, *a, *c));
            }
        }
        let d = d2.sqrt();
        *value = falloff(if inside { d } else { -d } + expansion, feather);
    }
}

/// Apply feather (blur) to a mask buffer in-place.
pub(crate) fn feather_mask(mask: &mut [u8], width: usize, height: usize, feather_px: f32) {
    if feather_px <= 0.0 {
        return;
    }
    filters::blur_rgba(mask, width, height, feather_px);
}

pub(crate) fn flatten_on_black(img: &mut [u8]) {
    for px in img.as_chunks_mut::<4>().0 {
        let a = px[3] as f32 / 255.0;
        px[0] = ((px[0] as f32) * a).round().clamp(0.0, 255.0) as u8;
        px[1] = ((px[1] as f32) * a).round().clamp(0.0, 255.0) as u8;
        px[2] = ((px[2] as f32) * a).round().clamp(0.0, 255.0) as u8;
        px[3] = 255;
    }
}

pub(crate) fn flip_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    horizontal: bool,
    vertical: bool,
) -> Vec<u8> {
    if !horizontal && !vertical {
        return src.to_vec();
    }

    let mut out = src.to_vec();
    let stride = width * 4;

    for y in 0..height {
        let src_y = if vertical { height - 1 - y } else { y };
        for x in 0..width {
            let src_x = if horizontal { width - 1 - x } else { x };
            let di = (y * stride) + x * 4;
            let si = (src_y * stride) + src_x * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }

    out
}

pub(crate) fn rotate_rgba(src: &[u8], width: usize, height: usize, degrees: f32) -> Vec<u8> {
    if width == 0 || height == 0 {
        return src.to_vec();
    }
    let rad = degrees.to_radians();
    let (sin_r, cos_r) = rad.sin_cos();
    let mut dst = vec![0u8; width * height * 4];
    let wf = width as f32;
    let hf = height as f32;
    let cx = wf / 2.0;
    let cy = hf / 2.0;

    for y in 0..height {
        for x in 0..width {
            let px = (x as f32 - cx) * cos_r - (y as f32 - cy) * sin_r;
            let py = (x as f32 - cx) * sin_r + (y as f32 - cy) * cos_r;
            let sx = (px + cx).round().clamp(0.0, wf - 1.0) as usize;
            let sy = (py + cy).round().clamp(0.0, hf - 1.0) as usize;
            let si = sy * width * 4 + sx * 4;
            let di = y * width * 4 + x * 4;
            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    dst
}

pub(crate) fn crop_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> Vec<u8> {
    let l = (left.clamp(0.0, 1.0) * width as f32).round() as usize;
    let t = (top.clamp(0.0, 1.0) * height as f32).round() as usize;
    let r = (right.clamp(0.0, 1.0) * width as f32).round() as usize;
    let b = (bottom.clamp(0.0, 1.0) * height as f32).round() as usize;

    let l = l.min(width);
    let r = r.max(l).min(width);
    let t = t.min(height);
    let b = b.max(t).min(height);

    let new_w = r - l;
    let new_h = b - t;
    if new_w == 0 || new_h == 0 {
        return src.to_vec();
    }

    let mut out = vec![0u8; new_w * new_h * 4];
    for y in t..b {
        for x in l..r {
            let si = (y * width + x) * 4;
            let di = ((y - t) * new_w + (x - l)) * 4;
            out[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }

    out
}

pub(crate) fn crop_output_dims(
    width: usize,
    height: usize,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> (usize, usize) {
    let l = (left.clamp(0.0, 1.0) * width as f32).round() as usize;
    let t = (top.clamp(0.0, 1.0) * height as f32).round() as usize;
    let r = (right.clamp(0.0, 1.0) * width as f32).round() as usize;
    let b = (bottom.clamp(0.0, 1.0) * height as f32).round() as usize;
    let l = l.min(width);
    let r = r.max(l).min(width);
    let t = t.min(height);
    let b = b.max(t).min(height);
    (r.saturating_sub(l), b.saturating_sub(t))
}

fn fit_rgba_into_canvas_fallback(cropped: &[u8], dst_w: usize, dst_h: usize) -> Vec<u8> {
    if dst_w == 0 || dst_h == 0 {
        return transparent_rgba(dst_w, dst_h);
    }
    let mut canvas = transparent_rgba(dst_w, dst_h);
    if !cropped.len().is_multiple_of(4) || cropped.is_empty() {
        return canvas;
    }
    let src_pixels = cropped.len() / 4;
    let copy_pixels = src_pixels.min(dst_w * dst_h);
    let copy_bytes = copy_pixels * 4;
    let dst_off = (dst_w * dst_h * 4).saturating_sub(copy_bytes) / 2 / 4 * 4;
    if dst_off + copy_bytes <= canvas.len() {
        for (d, s) in canvas[dst_off..dst_off + copy_bytes]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(cropped[..copy_bytes].chunks_exact(4))
        {
            alpha_over_pixel(d, s);
        }
    }
    canvas
}

pub(crate) fn transform_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    scale_x: f32,
    scale_y: f32,
    tx: f32,
    ty: f32,
    rotate: f32,
) -> Vec<u8> {
    let zoom_x = scale_x.clamp(0.05, 50.0);
    let zoom_y = scale_y.clamp(0.05, 50.0);
    let rad = rotate.to_radians();
    let (sin_r, cos_r) = rad.sin_cos();
    let mut dst = vec![0u8; width * height * 4];
    let wf = width as f32;
    let hf = height as f32;
    let cx = 0.5;
    let cy = 0.5;

    for yd in 0..height {
        for xd in 0..width {
            let mut u = (xd as f32 + 0.5) / wf;
            let mut v = (yd as f32 + 0.5) / hf;

            let px = (u - cx) * wf;
            let py = (v - cy) * hf;
            let rx = px * cos_r + py * sin_r;
            let ry = -px * sin_r + py * cos_r;
            u = rx / wf + cx;
            v = ry / hf + cy;

            u = u - 0.5 - tx;
            v = v - 0.5 - ty;
            u /= zoom_x;
            v /= zoom_y;

            u += 0.5;
            v += 0.5;
            // Outside the source frame stays transparent (black once
            // flattened): clamping to the edge smeared border pixels into
            // streaks whenever translate/rotate/scale-out opened a gap.
            if (!(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v)) {
                continue;
            }
            let sx = (u * wf - 0.5).round().clamp(0.0, wf - 1.0) as usize;
            let sy = (v * hf - 0.5).round().clamp(0.0, hf - 1.0) as usize;
            let si = sy * width * 4 + sx * 4;
            let di = yd * width * 4 + xd * 4;
            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    dst
}

pub(crate) fn scale_rgba(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let src_ref = match ImageRef::new(src_w as u32, src_h as u32, src, PixelType::U8x4) {
        Ok(r) => r,
        Err(_) => return vec![0u8; dst_w * dst_h * 4],
    };
    let mut dst_image = Image::new(dst_w as u32, dst_h as u32, PixelType::U8x4);
    let mut resizer = Resizer::new();
    if resizer.resize(&src_ref, &mut dst_image, None).is_ok() {
        dst_image.into_vec()
    } else {
        vec![0u8; dst_w * dst_h * 4]
    }
}

pub(crate) fn fit_rgba_into_canvas(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    fit_rgba_into_canvas_with_background(src, src_w, src_h, dst_w, dst_h, None)
}

/// `fit_rgba_into_canvas` variant honoring an explicit canvas background:
/// instead of transparent bars around the fitted frame, paint a solid
/// color or a blurred cover crop. Runs before `flatten_on_black` so the
/// bars stay opaque instead of black.
pub(crate) fn fit_rgba_into_canvas_with_background(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    background: Option<(&miniter_domain::filter::CanvasBackgroundMode, &str, f32)>,
) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return transparent_rgba(dst_w, dst_h);
    }

    let scale = f64::min(dst_w as f64 / src_w as f64, dst_h as f64 / src_h as f64);
    let scaled_w = ((src_w as f64 * scale).round() as usize).max(1);
    let scaled_h = ((src_h as f64 * scale).round() as usize).max(1);

    let scaled = scale_rgba(src, src_w, src_h, scaled_w, scaled_h);
    let mut canvas = transparent_rgba(dst_w, dst_h);

    let off_x = (dst_w as i32 - scaled_w as i32) / 2;
    let off_y = (dst_h as i32 - scaled_h as i32) / 2;
    alpha_over_with_offset(
        &mut canvas,
        &scaled,
        dst_w,
        dst_h,
        scaled_w,
        scaled_h,
        off_x,
        off_y,
    );

    if let Some((mode, color, blur_radius)) = background {
        paint_canvas_background(
            &mut canvas,
            src,
            src_w,
            src_h,
            dst_w,
            dst_h,
            mode,
            color,
            blur_radius,
        );
    }

    canvas
}

/// Fill the transparent surround of a fitted frame with the canvas
/// background. `canvas` is the `dst_w`×`dst_h` buffer already containing the
/// fitted frame; `src` is the original decoded frame (used for blur covers).
pub(crate) fn paint_canvas_background(
    canvas: &mut [u8],
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    mode: &miniter_domain::filter::CanvasBackgroundMode,
    color: &str,
    blur_radius: f32,
) {
    use miniter_domain::filter::CanvasBackgroundMode;
    debug_assert_eq!(canvas.len(), dst_w * dst_h * 4);
    match mode {
        CanvasBackgroundMode::Color => {
            let fill = parse_argb_hex(color, [0, 0, 0, 255]);
            paint_transparent_surround(canvas, fill);
        }
        CanvasBackgroundMode::Blur => {
            if src_w == 0
                || src_h == 0
                || dst_w == 0
                || dst_h == 0
                || src.len() != src_w * src_h * 4
                || canvas.len() != dst_w * dst_h * 4
            {
                paint_transparent_surround(canvas, parse_argb_hex(color, [0, 0, 0, 255]));
                return;
            }
            let cover = cover_scale_rgba(src, src_w, src_h, dst_w, dst_h);
            let mut blurred = cover;
            filters::blur_rgba(&mut blurred, dst_w, dst_h, blur_radius.max(1.0));
            for px in blurred.as_chunks_mut::<4>().0 {
                for c in 0..3 {
                    px[c] = ((px[c] as f32) * 0.85).round().clamp(0.0, 255.0) as u8;
                }
                px[3] = 255;
            }
            let mut merged = blurred;
            alpha_over(&mut merged, canvas);
            canvas.copy_from_slice(&merged);
        }
        _ => {}
    }
}

/// Scale `src` to *cover* `dst_w`×`dst_h` (fill + center-crop), for blurred
/// canvas backgrounds.
fn cover_scale_rgba(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    let scale = f64::max(dst_w as f64 / src_w as f64, dst_h as f64 / src_h as f64);
    let scaled_w = ((src_w as f64 * scale).round() as usize).max(1);
    let scaled_h = ((src_h as f64 * scale).round() as usize).max(1);
    let scaled = scale_rgba(src, src_w, src_h, scaled_w, scaled_h);
    let off_x = (scaled_w as i32 - dst_w as i32).max(0) / 2;
    let off_y = (scaled_h as i32 - dst_h as i32).max(0) / 2;
    let mut out = vec![0u8; dst_w * dst_h * 4];
    for y in 0..dst_h {
        for x in 0..dst_w {
            let si = ((y + off_y as usize) * scaled_w + (x + off_x as usize)) * 4;
            let di = (y * dst_w + x) * 4;
            if si + 4 <= scaled.len() {
                out[di..di + 4].copy_from_slice(&scaled[si..si + 4]);
            }
        }
    }
    out
}

fn paint_transparent_surround(canvas: &mut [u8], fill: [u8; 4]) {
    for px in canvas.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            px.copy_from_slice(&fill);
        }
    }
}

/// Extract the canvas-background spec from a clip's active filter list, if
/// any. Shared by native and WASM render paths.
pub(crate) fn canvas_background_spec(
    filter_list: &[VideoFilter],
) -> Option<(&miniter_domain::filter::CanvasBackgroundMode, &str, f32)> {
    filter_list.iter().find_map(|f| match f {
        VideoFilter::CanvasBackground {
            mode,
            color,
            blur_radius,
        } => Some((mode, color.as_str(), *blur_radius)),
        _ => None,
    })
}

fn stabilize_offset_at(
    offsets: &[miniter_domain::filter::StabilizeOffset],
    at_us: i64,
) -> Option<(f32, f32)> {
    let first = offsets.first()?;
    if at_us <= first.at_us {
        return Some((first.dx, first.dy));
    }
    let last = offsets.last()?;
    if at_us >= last.at_us {
        return Some((last.dx, last.dy));
    }
    let idx = offsets.partition_point(|o| o.at_us <= at_us);
    let b = &offsets[idx];
    let a = &offsets[idx - 1];
    let span = (b.at_us - a.at_us).max(1) as f32;
    let t = (at_us - a.at_us) as f32 / span;
    Some((a.dx + (b.dx - a.dx) * t, a.dy + (b.dy - a.dy) * t))
}

pub(crate) fn apply_video_filters(
    pixels: &mut Vec<u8>,
    width: usize,
    height: usize,
    filter_list: &[VideoFilter],
    source_pts_us: i64,
) {
    let w = width;
    let h = height;
    for filter in filter_list {
        match filter {
            VideoFilter::Enhance {
                brightness,
                contrast,
                saturation,
                sharpness,
            } => {
                filters::adjust_brightness(pixels, *brightness);
                filters::adjust_contrast(pixels, *contrast);
                filters::adjust_saturation(pixels, *saturation);
                filters::sharpen_rgba(pixels, w, h, *sharpness);
            }
            VideoFilter::Stabilize { offsets, .. } => {
                if let Some((dx, dy)) = stabilize_offset_at(offsets, source_pts_us) {
                    let margin =
                        offsets.iter().fold(0f32, |m, o| m.max(o.dx.abs()).max(o.dy.abs()));
                    let zoom = 1.0 + 2.0 * margin;
                    *pixels = transform_rgba(pixels, w, h, zoom, zoom, dx, dy, 0.0);
                }
            }
            VideoFilter::BackgroundBlur {
                key_color,
                tolerance,
                softness,
                radius,
            } => {
                let key = parse_argb_hex(key_color, [0, 255, 0, 255]);
                let (kcb, kcr) = filters::chroma_components(
                    key[0] as f32 / 255.0,
                    key[1] as f32 / 255.0,
                    key[2] as f32 / 255.0,
                );
                let tol = tolerance.clamp(0.0, 1.0);
                let soft = softness.clamp(1.0 / 255.0, 1.0);
                let mut blurred = pixels.clone();
                filters::blur_gaussian_rgba(&mut blurred, w, h, *radius);
                for (px, bg) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(blurred.as_chunks::<4>().0)
                {
                    let matte = filters::chroma_matte(
                        px[0] as f32 / 255.0,
                        px[1] as f32 / 255.0,
                        px[2] as f32 / 255.0,
                        kcb,
                        kcr,
                        tol,
                        soft,
                    );
                    if matte < 1.0 {
                        for c in 0..4 {
                            px[c] = (bg[c] as f32
                                + (px[c] as f32 - bg[c] as f32) * matte)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
            VideoFilter::SubjectBlur { radius, feather } => {
                crate::subject_segment::apply_subject_background_blur(pixels, w, h, *radius, *feather);
            }
            VideoFilter::SubjectCutout { feather } => {
                crate::subject_segment::apply_subject_cutout(pixels, w, h, *feather);
            }
            VideoFilter::Brightness { value } => filters::adjust_brightness(pixels, *value),
            VideoFilter::Contrast { value } => filters::adjust_contrast(pixels, *value),
            VideoFilter::Saturation { value } => filters::adjust_saturation(pixels, *value),
            VideoFilter::ColorGrade {
                brightness,
                contrast,
                saturation,
                vibrance,
                temperature,
                tint,
                exposure,
                gamma,
                lift,
                gain,
                highlights,
                shadows,
            } => filters::apply_color_grade(
                pixels,
                &filters::ColorGrade {
                    brightness: *brightness,
                    contrast: *contrast,
                    saturation: *saturation,
                    vibrance: *vibrance,
                    temperature: *temperature,
                    tint: *tint,
                    exposure: *exposure,
                    gamma: *gamma,
                    lift: *lift,
                    gain: *gain,
                    highlights: *highlights,
                    shadows: *shadows,
                },
            ),
            VideoFilter::Vignette {
                amount,
                radius,
                softness,
            } => filters::apply_vignette(pixels, w, h, *amount, *radius, *softness),
            VideoFilter::Grayscale => filters::apply_grayscale(pixels),
            VideoFilter::Posterize { levels } => filters::apply_posterize(pixels, *levels),
            VideoFilter::Duotone { dark, light } => {
                let dark_rgb = parse_argb_hex(dark, [0, 0, 0, 255]);
                let light_rgb = parse_argb_hex(light, [255, 255, 255, 255]);
                filters::apply_duotone(
                    pixels,
                    [dark_rgb[0], dark_rgb[1], dark_rgb[2]],
                    [light_rgb[0], light_rgb[1], light_rgb[2]],
                );
            }
            VideoFilter::Grain { amount, size } => {
                filters::apply_grain(pixels, w, h, *amount, *size)
            }
            VideoFilter::ChromaKey {
                key_color,
                tolerance,
                softness,
                spill,
                spill_suppression,
                choke,
            } => {
                let key = parse_argb_hex(key_color, [0, 255, 0, 255]);
                filters::apply_chroma_key(
                    pixels,
                    w,
                    h,
                    [key[0], key[1], key[2]],
                    *tolerance,
                    *softness,
                    *spill,
                    *spill_suppression,
                    *choke,
                );
            }
            VideoFilter::Lut { path, strength } => {
                filters::apply_cube_lut_file(pixels, path, *strength)
            }
            VideoFilter::Mosaic { kind, size } => match kind {
                MosaicKind::Square => filters::mosaic_square(pixels, w, h, *size),
                MosaicKind::Hexagon => filters::mosaic_hexagon(pixels, w, h, *size),
                MosaicKind::Triangle => filters::mosaic_triangle(pixels, w, h, *size),
                _ => filters::mosaic_square(pixels, w, h, *size),
            },
            VideoFilter::Sepia => filters::apply_sepia(pixels),
            VideoFilter::Invert => filters::apply_invert(pixels),
            VideoFilter::Solarize => filters::apply_solarize(pixels),
            VideoFilter::MirrorHorizontal => filters::apply_mirror(pixels, w, h, true),
            VideoFilter::MirrorVertical => filters::apply_mirror(pixels, w, h, false),
            VideoFilter::ChromaticAberration { offset } => {
                filters::apply_chromatic_aberration(pixels, w, h, *offset)
            }
            VideoFilter::Swirl { amount } => filters::apply_swirl(pixels, w, h, *amount),
            VideoFilter::EdgeDetect => filters::apply_edge_detect(pixels, w, h),
            VideoFilter::Blur {
                radius,
                kind,
                angle,
            } => match kind {
                BlurKind::Box => filters::blur_box_rgba(pixels, w, h, *radius),
                BlurKind::Gaussian => filters::blur_gaussian_rgba(pixels, w, h, *radius),
                BlurKind::Motion => filters::blur_motion_rgba(pixels, w, h, *radius, *angle),
                BlurKind::Radial => filters::blur_radial_rgba(pixels, w, h, *radius),
                BlurKind::Zoom => filters::blur_zoom_rgba(pixels, w, h, *radius),
                _ => filters::blur_rgba(pixels, w, h, *radius),
            },
            VideoFilter::Sharpen { amount } => filters::sharpen_rgba(pixels, w, h, *amount),
            VideoFilter::Opacity { value } => filters::scale_alpha(pixels, *value),
            VideoFilter::Hue { degrees } => filters::adjust_hue(pixels, *degrees),
            VideoFilter::Flip {
                horizontal,
                vertical,
            } => {
                *pixels = flip_rgba(pixels, w, h, *horizontal, *vertical);
            }
            VideoFilter::Rotate { degrees } => {
                *pixels = rotate_rgba(pixels, w, h, *degrees);
            }
            VideoFilter::Crop {
                left,
                top,
                right,
                bottom,
            } => {
                // `right` and `bottom` are insets from the opposite edge, as the
                // properties UI labels them and as the preview reads them. The
                // crop helpers below take both as edges, so convert once here.
                let right_edge = 1.0 - right.clamp(0.0, 1.0);
                let bottom_edge = 1.0 - bottom.clamp(0.0, 1.0);
                let cropped = crop_rgba(pixels, w, h, *left, *top, right_edge, bottom_edge);
                if cropped.len() == w.saturating_mul(h).saturating_mul(4) {
                    *pixels = cropped;
                } else {
                    let (cw, ch) = crop_output_dims(w, h, *left, *top, right_edge, bottom_edge);
                    if cw == 0 || ch == 0 || cropped.len() != cw * ch * 4 {
                        *pixels = fit_rgba_into_canvas_fallback(&cropped, w, h);
                    } else {
                        *pixels = fit_rgba_into_canvas(&cropped, cw, ch, w, h);
                    }
                }
            }
            VideoFilter::Transform {
                scale,
                scale_y,
                translate_x,
                translate_y,
                rotate,
            } => {
                *pixels = transform_rgba(
                    pixels,
                    w,
                    h,
                    *scale,
                    scale_y.unwrap_or(*scale),
                    *translate_x,
                    *translate_y,
                    *rotate,
                );
            }
            VideoFilter::Reverse => {}
            VideoFilter::Speed { .. } => {}
            _ => {}
        }
    }
}

pub(crate) use rediakit_bitstream::has_annexb_start_code;

pub(crate) fn strip_leading_temporal_delimiters(data: &[u8]) -> &[u8] {
    let mut pos = 0usize;
    while pos + 2 <= data.len() {
        if data[pos] != 0x12 || data[pos + 1] != 0x00 {
            break;
        }
        pos += 2;
    }
    &data[pos..]
}

pub(crate) fn normalize_even_dimension(value: u32, fallback: u32) -> u32 {
    let mut dim = if value > 0 { value } else { fallback };
    if dim % 2 != 0 {
        dim = dim.saturating_sub(1);
    }
    dim.max(2)
}

pub(crate) fn strip_ass_override_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;

    for ch in text.chars() {
        match ch {
            '{' if !in_tag => in_tag = true,
            '}' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }

    out
}

pub(crate) fn font_bytes_for_path(
    font_path: Option<&str>,
    registered_files: &std::collections::HashMap<String, Vec<u8>>,
) -> Option<Vec<u8>> {
    let path = font_path.filter(|p| !p.is_empty())?;
    // Wasm/container picks live in the registered-file map, not the fs.
    if let Some(bytes) = registered_files.get(path)
        && !bytes.is_empty()
    {
        return Some(bytes.clone());
    }
    if std::path::Path::new(path).exists()
        && let Ok(bytes) = std::fs::read(path)
        && !bytes.is_empty()
    {
        return Some(bytes);
    }
    None
}

pub(crate) fn render_text_overlay(
    overlay: &TextOverlay,
    width: usize,
    height: usize,
    font_path: Option<&str>,
) -> Vec<u8> {
    render_text_overlay_with_files(
        overlay,
        width,
        height,
        font_path,
        &std::collections::HashMap::new(),
    )
}

/// `render_text_overlay` variant that also resolves `wasm://` / staged picks
/// from the export's registered-file map before trying the filesystem.
pub(crate) fn render_text_overlay_with_files(
    overlay: &TextOverlay,
    width: usize,
    height: usize,
    font_path: Option<&str>,
    registered_files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<u8> {
    if overlay.style.curve_radius.abs() >= 0.5 {
        return render_text_overlay_curved(overlay, width, height, font_path, registered_files);
    }
    render_text_overlay_straight(overlay, width, height, font_path, registered_files)
}

pub(crate) fn render_shape_overlay(
    style: &ShapeStyle,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut canvas = transparent_rgba(width, height);
    if width == 0 || height == 0 {
        return canvas;
    }
    let w = width as f32;
    let h = height as f32;
    let cx = style.position_x.clamp(0.0, 1.0) * w;
    let cy = style.position_y.clamp(0.0, 1.0) * h;
    let sw = (style.width.max(0.0) * h).max(1.0);
    let sh = (style.resolved_height() * h).max(1.0);
    let fill = parse_argb_hex(&style.fill_color, [255, 255, 255, 255]);
    let gradient_end = style
        .gradient_end
        .as_ref()
        .map(|c| parse_argb_hex(c, fill));
    let grad_rad = style.gradient_angle.to_radians();
    let (grad_dy, grad_dx) = grad_rad.sin_cos();
    let stroke = style
        .stroke_color
        .as_ref()
        .map(|c| parse_argb_hex(c, [0, 0, 0, 255]));
    let mut stroke_half = (style.stroke_width.max(0.0) * h) / 2.0;
    if matches!(style.kind, ShapeKind::Line) && stroke_half <= 0.0 {
        stroke_half = (0.015 * h) / 2.0;
    }
    let line_color = stroke.unwrap_or(fill);
    let pts = shape_polygon(style, sw, sh);
    if pts.is_empty() {
        return canvas;
    }
    let closed = !matches!(style.kind, ShapeKind::Line);
    let rot = style.rotation.to_radians();
    let (sin_r, cos_r) = rot.sin_cos();
    let margin = stroke_half + 2.0;
    let x0 = (cx - sw / 2.0 - margin).floor().max(0.0) as i32;
    let x1 = (cx + sw / 2.0 + margin).ceil().min(w) as i32;
    let y0 = (cy - sh / 2.0 - margin).floor().max(0.0) as i32;
    let y1 = (cy + sh / 2.0 + margin).ceil().min(h) as i32;
    for py in y0..y1 {
        for px in x0..x1 {
            let mut fill_cov = 0.0f32;
            let mut fill_sum = [0.0f32; 4];
            let mut stroke_cov = 0.0f32;
            for sy in 0..2 {
                for sx in 0..2 {
                    let gx = px as f32 + 0.25 + sx as f32 * 0.5;
                    let gy = py as f32 + 0.25 + sy as f32 * 0.5;
                    let dx = gx - cx;
                    let dy = gy - cy;
                    let lx = dx * cos_r + dy * sin_r;
                    let ly = -dx * sin_r + dy * cos_r;
                    if closed {
                        if shape_contains(style, &pts, sw, sh, lx, ly) {
                            fill_cov += 0.25;
                            let fc = match gradient_end {
                                Some(end) => {
                                    let span = sw.max(sh).max(1.0);
                                    let t = if style.gradient_radial {
                                        (lx * lx + ly * ly).sqrt() / (span / 2.0)
                                    } else {
                                        (lx * grad_dx + ly * grad_dy) / span + 0.5
                                    }
                                    .clamp(0.0, 1.0);
                                    [
                                        fill[0] as f32 + (end[0] as f32 - fill[0] as f32) * t,
                                        fill[1] as f32 + (end[1] as f32 - fill[1] as f32) * t,
                                        fill[2] as f32 + (end[2] as f32 - fill[2] as f32) * t,
                                        fill[3] as f32 + (end[3] as f32 - fill[3] as f32) * t,
                                    ]
                                }
                                None => [
                                    fill[0] as f32,
                                    fill[1] as f32,
                                    fill[2] as f32,
                                    fill[3] as f32,
                                ],
                            };
                            for i in 0..4 {
                                fill_sum[i] += fc[i];
                            }
                        }
                        if stroke.is_some() && stroke_half > 0.0 {
                            if shape_edge_distance(&pts, lx, ly) <= stroke_half {
                                stroke_cov += 0.25;
                            }
                        }
                    } else if shape_edge_distance(&pts, lx, ly) <= stroke_half {
                        stroke_cov += 0.25;
                    }
                }
            }
            if fill_cov <= 0.0 && stroke_cov <= 0.0 {
                continue;
            }
            let idx = (py as usize * width + px as usize) * 4;
            let mut acc = [0.0f32; 4];
            let over = |acc: &mut [f32; 4], col: [u8; 4], cov: f32| {
                if cov <= 0.0 {
                    return;
                }
                let sa = col[3] as f32 / 255.0 * cov;
                let da = acc[3];
                let oa = sa + da * (1.0 - sa);
                if oa <= 0.0 {
                    return;
                }
                for i in 0..3 {
                    acc[i] = (col[i] as f32 * sa + acc[i] * da * (1.0 - sa)) / oa;
                }
                acc[3] = oa;
            };
            if closed {
                if fill_cov > 0.0 {
                    let n = fill_cov * 4.0;
                    let avg = [
                        (fill_sum[0] / n).round().clamp(0.0, 255.0) as u8,
                        (fill_sum[1] / n).round().clamp(0.0, 255.0) as u8,
                        (fill_sum[2] / n).round().clamp(0.0, 255.0) as u8,
                        (fill_sum[3] / n).round().clamp(0.0, 255.0) as u8,
                    ];
                    over(&mut acc, avg, fill_cov);
                }
                if let Some(sc) = stroke {
                    over(&mut acc, sc, stroke_cov);
                }
            } else {
                over(&mut acc, line_color, stroke_cov);
            }
            canvas[idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            canvas[idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            canvas[idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            canvas[idx + 3] = (acc[3] * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    canvas
}

fn shape_polygon(style: &ShapeStyle, sw: f32, sh: f32) -> Vec<(f32, f32)> {
    let hw = sw / 2.0;
    let hh = sh / 2.0;
    match style.kind {
        ShapeKind::Square => vec![
            (-hw, -hh),
            (hw, -hh),
            (hw, hh),
            (-hw, hh),
        ],
        ShapeKind::Circle => (0..48)
            .map(|i| {
                let a = std::f32::consts::TAU * i as f32 / 48.0;
                (a.cos() * hw, a.sin() * hh)
            })
            .collect(),
        ShapeKind::Triangle => vec![(0.0, -hh), (-hw, hh), (hw, hh)],
        ShapeKind::Parallelogram => {
            let lean = sw * 0.25;
            vec![
                (-hw + lean, -hh),
                (hw, -hh),
                (hw - lean, hh),
                (-hw, hh),
            ]
        }
        ShapeKind::Trapezoid => {
            let tw = sw * 0.275;
            vec![(-tw, -hh), (tw, -hh), (hw, hh), (-hw, hh)]
        }
        ShapeKind::Line => vec![(-hw, 0.0), (hw, 0.0)],
        ShapeKind::Arrow => {
            let shaft = sh * 0.18;
            let head = sh * 0.5;
            vec![
                (-hw, -shaft),
                (hw - head, -shaft),
                (hw - head, -hh),
                (hw, 0.0),
                (hw - head, hh),
                (hw - head, shaft),
                (-hw, shaft),
            ]
        }
        ShapeKind::Polygon => {
            let n = style.sides.clamp(3, 12).max(3);
            (0..n)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * i as f32 / n as f32;
                    (a.cos() * hw, a.sin() * hh)
                })
                .collect()
        }
        ShapeKind::Star => {
            let n = style.points.clamp(3, 24).max(3);
            let inner = style.inner_radius.clamp(0.05, 1.0);
            (0..n * 2)
                .map(|i| {
                    let r = if i % 2 == 0 { 1.0 } else { inner };
                    let a = -std::f32::consts::FRAC_PI_2
                        + std::f32::consts::TAU * (i / 2) as f32 / n as f32
                        + if i % 2 == 0 {
                            0.0
                        } else {
                            std::f32::consts::PI / n as f32
                        };
                    (a.cos() * hw * r, a.sin() * hh * r)
                })
                .collect()
        }
        ShapeKind::Heart => (0..64)
            .map(|i| {
                let t = std::f32::consts::TAU * i as f32 / 64.0;
                let x = 16.0 * t.sin().powi(3);
                let y = 13.0 * t.cos() - 5.0 * (2.0 * t).cos() - 2.0 * (3.0 * t).cos()
                    - (4.0 * t).cos();
                (x / 32.0 * sw, -y / 29.0 * sh)
            })
            .collect(),
        _ => vec![(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)],
    }
}

fn shape_contains(style: &ShapeStyle, pts: &[(f32, f32)], sw: f32, sh: f32, x: f32, y: f32) -> bool {
    if matches!(style.kind, ShapeKind::Square) && style.corner_radius > 0.0 {
        let r = style.corner_radius.clamp(0.0, 1.0) * (sw.min(sh) / 2.0);
        let qx = x.abs() - (sw / 2.0 - r);
        let qy = y.abs() - (sh / 2.0 - r);
        let ax = qx.max(0.0);
        let ay = qy.max(0.0);
        return (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r <= 0.0;
    }
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn shape_edge_distance(pts: &[(f32, f32)], x: f32, y: f32) -> f32 {
    let mut best = f32::INFINITY;
    let n = pts.len();
    let edges = if n == 2 { 1 } else { n };
    for i in 0..edges {
        let (ax, ay) = pts[i];
        let (bx, by) = pts[(i + 1) % n];
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((x - ax) * dx + (y - ay) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let ex = ax + dx * t - x;
        let ey = ay + dy * t - y;
        best = best.min((ex * ex + ey * ey).sqrt());
    }
    best
}

fn render_text_overlay_straight(
    overlay: &TextOverlay,
    width: usize,
    height: usize,
    font_path: Option<&str>,
    registered_files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<u8> {
    let mut canvas = transparent_rgba(width, height);
    let lines: Vec<&str> = overlay.text.lines().collect();
    if lines.is_empty() {
        return canvas;
    }

    let font_data: Vec<u8> = match font_bytes_for_path(font_path, registered_files) {
        Some(data) => data,
        None => include_bytes!("../fonts/NotoSans-Regular.ttf").to_vec(),
    };
    let Ok(font) = Font::from_bytes(font_data.as_slice(), FontSettings::default()) else {
        log::warn!("Failed to load font; rendering transparent text layer");
        return canvas;
    };
    let font_size = overlay.style.font_size.max(1.0);
    let italic_shear = if overlay.style.italic { 0.2 } else { 0.0 };

    let fg = parse_argb_hex(&overlay.style.color, [255, 255, 255, 255]);
    let bg = overlay
        .style
        .background_color
        .as_ref()
        .map(|c| parse_argb_hex(c, [0, 0, 0, 0]));
    let outline_color = overlay
        .style
        .outline_color
        .as_ref()
        .map(|c| parse_argb_hex(c, [0, 0, 0, 255]));
    let outline_width = if outline_color.is_some() {
        let w = overlay.style.outline_width.max(0.0).round() as i32;
        let w = if w == 0 { 2 } else { w };
        w.min((font_size * 0.5).round().max(1.0) as i32)
    } else {
        0
    };
    let has_outline = outline_width > 0;

    let (ascent, descent, line_gap) = font
        .horizontal_line_metrics(font_size)
        .map(|lm| (lm.ascent, lm.descent, lm.line_gap))
        .unwrap_or((font_size * 0.8, -font_size * 0.2, 0.0));
    let line_height = (ascent - descent + line_gap).ceil().max(font_size);

    let anchor_x = (overlay.style.position_x * width as f32) as i32;
    let anchor_y = (overlay.style.position_y * height as f32) as i32;
    let total_text_h = (line_height * lines.len() as f32 - line_gap.max(0.0)).max(0.0);
    let start_y = anchor_y - (total_text_h / 2.0).round() as i32;

    struct GlyphInfo {
        metrics: fontdue::Metrics,
        bitmap: Vec<u8>,
    }

    let mut line_glyphs: Vec<Vec<GlyphInfo>> = Vec::with_capacity(lines.len());
    let mut line_widths: Vec<f32> = Vec::with_capacity(lines.len());

    for line in &lines {
        let mut glyphs = Vec::with_capacity(line.chars().count());
        let mut w = 0.0f32;
        let mut prev_ch: Option<char> = None;
        for ch in line.chars() {
            if let Some(prev) = prev_ch
                && let Some(kern) = font.horizontal_kern(prev, ch, font_size)
            {
                w += kern;
            }
            let (metrics, bitmap) = font.rasterize(ch, font_size);
            w += metrics.advance_width;
            glyphs.push(GlyphInfo { metrics, bitmap });
            prev_ch = Some(ch);
        }
        line_widths.push(w);
        line_glyphs.push(glyphs);
    }
    let max_line_w = line_widths.iter().cloned().fold(0.0f32, f32::max);

    if let Some(bg_color) = bg {
        let pad = (outline_width + 4).max(8);
        let bg_w = (max_line_w.ceil() as i32) + pad * 2;
        let bg_h = (line_height * lines.len() as f32).ceil() as i32 + pad * 2;
        let bg_x = match overlay.style.alignment {
            TextAlignment::Left => anchor_x - pad,
            TextAlignment::Center => anchor_x - bg_w / 2,
            TextAlignment::Right => anchor_x - bg_w + pad,
            _ => anchor_x - pad,
        };
        let bg_y = start_y - pad;
        draw_rect(&mut canvas, width, height, bg_x, bg_y, bg_w, bg_h, bg_color);
    }

    for (line_idx, glyphs) in line_glyphs.iter().enumerate() {
        let line_w = line_widths[line_idx];
        let base_x = match overlay.style.alignment {
            TextAlignment::Left => anchor_x as f32,
            TextAlignment::Center => anchor_x as f32 - line_w / 2.0,
            TextAlignment::Right => anchor_x as f32 - line_w,
            _ => anchor_x as f32,
        };
        let baseline_y = start_y as f32 + (line_idx as f32 * line_height) + ascent;

        let mut pen_x = base_x;
        let line_chars: Vec<char> = lines[line_idx].chars().collect();
        let mut prev_char: Option<char> = None;
        for (ch_idx, g) in glyphs.iter().enumerate() {
            let ch = line_chars[ch_idx];
            if let Some(prev) = prev_char
                && let Some(kern) = font.horizontal_kern(prev, ch, font_size)
            {
                pen_x += kern;
            }
            let m = &g.metrics;
            let gx = pen_x + m.xmin as f32;
            let gy = baseline_y - m.height as f32 - m.ymin as f32;

            if overlay.style.shadow {
                let soff = 1.max((font_size / 20.0).round() as i32);
                blit_glyph(
                    &mut canvas,
                    width,
                    height,
                    &g.bitmap,
                    m.width,
                    m.height,
                    gx as i32 + soff,
                    gy as i32 + soff,
                    [0, 0, 0, 128],
                    italic_shear,
                );
            }

            if has_outline && let Some(oc) = outline_color {
                for oy in -outline_width..=outline_width {
                    for ox in -outline_width..=outline_width {
                        if ox == 0 && oy == 0 {
                            continue;
                        }
                        blit_glyph(
                            &mut canvas,
                            width,
                            height,
                            &g.bitmap,
                            m.width,
                            m.height,
                            gx as i32 + ox,
                            gy as i32 + oy,
                            oc,
                            italic_shear,
                        );
                    }
                }
            }

            blit_glyph(
                &mut canvas,
                width,
                height,
                &g.bitmap,
                m.width,
                m.height,
                gx as i32,
                gy as i32,
                fg,
                italic_shear,
            );

            if overlay.style.bold {
                blit_glyph(
                    &mut canvas,
                    width,
                    height,
                    &g.bitmap,
                    m.width,
                    m.height,
                    gx as i32 + 1,
                    gy as i32,
                    fg,
                    italic_shear,
                );
            }

            pen_x += m.advance_width;
            prev_char = Some(ch);
        }
    }

    canvas
}

fn render_text_overlay_curved(
    overlay: &TextOverlay,
    width: usize,
    height: usize,
    font_path: Option<&str>,
    registered_files: &std::collections::HashMap<String, Vec<u8>>,
) -> Vec<u8> {
    let mut canvas = transparent_rgba(width, height);
    let lines: Vec<&str> = overlay.text.lines().collect();
    if lines.is_empty() {
        return canvas;
    }

    let font_data: Vec<u8> = match font_bytes_for_path(font_path, registered_files) {
        Some(data) => data,
        None => include_bytes!("../fonts/NotoSans-Regular.ttf").to_vec(),
    };
    let Ok(font) = Font::from_bytes(font_data.as_slice(), FontSettings::default()) else {
        log::warn!("Failed to load font; rendering transparent text layer");
        return canvas;
    };
    let font_size = overlay.style.font_size.max(1.0);
    let italic_shear = if overlay.style.italic { 0.2 } else { 0.0 };

    let fg = parse_argb_hex(&overlay.style.color, [255, 255, 255, 255]);
    let bg = overlay
        .style
        .background_color
        .as_ref()
        .map(|c| parse_argb_hex(c, [0, 0, 0, 0]));
    let outline_color = overlay
        .style
        .outline_color
        .as_ref()
        .map(|c| parse_argb_hex(c, [0, 0, 0, 255]));
    let outline_width = if outline_color.is_some() {
        let w = overlay.style.outline_width.max(0.0).round() as i32;
        let w = if w == 0 { 2 } else { w };
        w.min((font_size * 0.5).round().max(1.0) as i32)
    } else {
        0
    };
    let has_outline = outline_width > 0;

    let (ascent, descent, line_gap) = font
        .horizontal_line_metrics(font_size)
        .map(|lm| (lm.ascent, lm.descent, lm.line_gap))
        .unwrap_or((font_size * 0.8, -font_size * 0.2, 0.0));
    let line_height = (ascent - descent + line_gap).ceil().max(font_size);

    let anchor_x = (overlay.style.position_x * width as f32) as i32;
    let anchor_y = (overlay.style.position_y * height as f32) as i32;
    let total_text_h = (line_height * lines.len() as f32 - line_gap.max(0.0)).max(0.0);
    let start_y = anchor_y - (total_text_h / 2.0).round() as i32;

    struct GlyphInfo {
        metrics: fontdue::Metrics,
        bitmap: Vec<u8>,
    }

    let mut line_glyphs: Vec<Vec<GlyphInfo>> = Vec::with_capacity(lines.len());
    let mut line_widths: Vec<f32> = Vec::with_capacity(lines.len());

    for line in &lines {
        let mut glyphs = Vec::with_capacity(line.chars().count());
        let mut w = 0.0f32;
        let mut prev_ch: Option<char> = None;
        for ch in line.chars() {
            if let Some(prev) = prev_ch
                && let Some(kern) = font.horizontal_kern(prev, ch, font_size)
            {
                w += kern;
            }
            let (metrics, bitmap) = font.rasterize(ch, font_size);
            w += metrics.advance_width;
            glyphs.push(GlyphInfo { metrics, bitmap });
            prev_ch = Some(ch);
        }
        line_widths.push(w);
        line_glyphs.push(glyphs);
    }

    let signed_radius = overlay.style.curve_radius;
    let radius = signed_radius.abs();
    let direction = if signed_radius < 0.0 { -1.0 } else { 1.0 };
    let mid_line = (lines.len() as f32 - 1.0) * 0.5;
    let mid_baseline = start_y as f32 + mid_line * line_height + ascent;
    let center_x = anchor_x as f32;
    let center_y = mid_baseline + signed_radius;

    let mut placements: Vec<(usize, usize, f32, f32, f32)> = Vec::new();
    for (line_idx, glyphs) in line_glyphs.iter().enumerate() {
        if glyphs.is_empty() {
            continue;
        }
        let line_w = line_widths[line_idx];
        let rho = (radius - direction * (line_idx as f32 - mid_line) * line_height).max(1.0);
        let line_chars: Vec<char> = lines[line_idx].chars().collect();
        let mut pen_s = 0.0f32;
        let mut prev_char: Option<char> = None;
        for (glyph_idx, glyph) in glyphs.iter().enumerate() {
            let ch = line_chars[glyph_idx];
            if let Some(prev) = prev_char
                && let Some(kern) = font.horizontal_kern(prev, ch, font_size)
            {
                pen_s += kern;
            }
            let advance = glyph.metrics.advance_width;
            let angle = ((pen_s + advance * 0.5) - line_w * 0.5) / rho;
            let rotation = direction * angle;
            let mid_x = center_x + rho * angle.sin();
            let mid_y = center_y - direction * rho * angle.cos();
            let pen_x = mid_x - advance * 0.5 * rotation.cos();
            let pen_y = mid_y - advance * 0.5 * rotation.sin();
            placements.push((line_idx, glyph_idx, pen_x, pen_y, rotation));
            pen_s += advance;
            prev_char = Some(ch);
        }
    }

    let shadow_offset = if overlay.style.shadow {
        1.max((font_size / 20.0).round() as i32) as f32
    } else {
        0.0
    };
    let ring = outline_width as f32 + 1.0;

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(line_idx, glyph_idx, pen_x, pen_y, rotation) in &placements {
        let metrics = &line_glyphs[line_idx][glyph_idx].metrics;
        let (x0, y0, x1, y1) = rotated_bitmap_bounds(
            pen_x + shadow_offset,
            pen_y + shadow_offset,
            rotation,
            metrics.xmin as f32,
            -(metrics.height as f32) - metrics.ymin as f32,
            metrics.width,
            metrics.height,
            italic_shear,
        );
        min_x = min_x.min(x0 - ring);
        min_y = min_y.min(y0 - ring);
        max_x = max_x.max(x1 + ring);
        max_y = max_y.max(y1 + ring);
    }

    if placements.is_empty() {
        min_x = anchor_x as f32;
        max_x = anchor_x as f32;
        min_y = mid_baseline;
        max_y = mid_baseline;
    }

    if let Some(bg_color) = bg {
        let pad = (outline_width + 4).max(8) + shadow_offset.ceil() as i32;
        let bx = min_x.floor() as i32 - pad;
        let by = min_y.floor() as i32 - pad;
        let bw = (max_x.ceil() as i32 + pad) - bx;
        let bh = (max_y.ceil() as i32 + pad) - by;
        draw_rect(&mut canvas, width, height, bx, by, bw, bh, bg_color);
    }

    for &(line_idx, glyph_idx, pen_x, pen_y, rotation) in &placements {
        let glyph = &line_glyphs[line_idx][glyph_idx];
        let m = &glyph.metrics;
        let bitmap_dy = -(m.height as f32) - m.ymin as f32;
        let bitmap_dx = m.xmin as f32;

        if overlay.style.shadow {
            blit_glyph_rotated(
                &mut canvas,
                width,
                height,
                &glyph.bitmap,
                m.width,
                m.height,
                pen_x + shadow_offset,
                pen_y + shadow_offset,
                rotation,
                bitmap_dx,
                bitmap_dy,
                [0, 0, 0, 128],
                italic_shear,
            );
        }

        if has_outline && let Some(oc) = outline_color {
            for oy in -outline_width..=outline_width {
                for ox in -outline_width..=outline_width {
                    if ox == 0 && oy == 0 {
                        continue;
                    }
                    blit_glyph_rotated(
                        &mut canvas,
                        width,
                        height,
                        &glyph.bitmap,
                        m.width,
                        m.height,
                        pen_x,
                        pen_y,
                        rotation,
                        bitmap_dx + ox as f32,
                        bitmap_dy + oy as f32,
                        oc,
                        italic_shear,
                    );
                }
            }
        }

        blit_glyph_rotated(
            &mut canvas,
            width,
            height,
            &glyph.bitmap,
            m.width,
            m.height,
            pen_x,
            pen_y,
            rotation,
            bitmap_dx,
            bitmap_dy,
            fg,
            italic_shear,
        );

        if overlay.style.bold {
            blit_glyph_rotated(
                &mut canvas,
                width,
                height,
                &glyph.bitmap,
                m.width,
                m.height,
                pen_x,
                pen_y,
                rotation,
                bitmap_dx + 1.0,
                bitmap_dy,
                fg,
                italic_shear,
            );
        }
    }

    canvas
}

fn rotated_bitmap_bounds(
    pen_x: f32,
    pen_y: f32,
    rotation: f32,
    bitmap_dx: f32,
    bitmap_dy: f32,
    gw: usize,
    gh: usize,
    shear_x: f32,
) -> (f32, f32, f32, f32) {
    let (sin_r, cos_r) = rotation.sin_cos();
    let shear_span = shear_x * gh as f32;
    let x0 = bitmap_dx + shear_span.min(0.0);
    let x1 = bitmap_dx + gw as f32 + shear_span.max(0.0);
    let y0 = bitmap_dy;
    let y1 = bitmap_dy + gh as f32;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lx, ly) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
        let wx = pen_x + lx * cos_r - ly * sin_r;
        let wy = pen_y + lx * sin_r + ly * cos_r;
        min_x = min_x.min(wx);
        min_y = min_y.min(wy);
        max_x = max_x.max(wx);
        max_y = max_y.max(wy);
    }
    (min_x, min_y, max_x, max_y)
}

fn blit_glyph_rotated(
    canvas: &mut [u8],
    cw: usize,
    ch: usize,
    bitmap: &[u8],
    gw: usize,
    gh: usize,
    pen_x: f32,
    pen_y: f32,
    rotation: f32,
    bitmap_dx: f32,
    bitmap_dy: f32,
    color: [u8; 4],
    shear_x: f32,
) {
    if gw == 0 || gh == 0 {
        return;
    }
    let (min_x, min_y, max_x, max_y) = rotated_bitmap_bounds(
        pen_x, pen_y, rotation, bitmap_dx, bitmap_dy, gw, gh, shear_x,
    );
    let x_start = (min_x.floor() as i32).max(0);
    let x_end = (max_x.ceil() as i32).min(cw as i32);
    let y_start = (min_y.floor() as i32).max(0);
    let y_end = (max_y.ceil() as i32).min(ch as i32);
    if x_start >= x_end || y_start >= y_end {
        return;
    }

    let (sin_r, cos_r) = rotation.sin_cos();
    for py in y_start..y_end {
        for px in x_start..x_end {
            let dx = px as f32 + 0.5 - pen_x;
            let dy = py as f32 + 0.5 - pen_y;
            let lx = dx * cos_r + dy * sin_r;
            let ly = -dx * sin_r + dy * cos_r;
            let row = ly - bitmap_dy;
            let col = lx - bitmap_dx - shear_x * row;
            let coverage = sample_bitmap_coverage(bitmap, gw, gh, col, row);
            if coverage == 0 {
                continue;
            }

            let i = ((py as usize * cw) + px as usize) * 4;
            if i + 4 > canvas.len() {
                continue;
            }

            let mut src = color;
            src[3] = (color[3] as u32 * coverage as u32 / 255) as u8;
            alpha_over_pixel(&mut canvas[i..i + 4], &src);
        }
    }
}

fn sample_bitmap_coverage(bitmap: &[u8], gw: usize, gh: usize, col: f32, row: f32) -> u8 {
    if col < -1.0 || row < -1.0 || col > gw as f32 || row > gh as f32 {
        return 0;
    }
    let x0 = col.floor() as i32;
    let y0 = row.floor() as i32;
    let fx = col - x0 as f32;
    let fy = row - y0 as f32;
    let at = |x: i32, y: i32| -> f32 {
        if x < 0 || y < 0 || x >= gw as i32 || y >= gh as i32 {
            0.0
        } else {
            bitmap[(y as usize) * gw + x as usize] as f32
        }
    };
    let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
    let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
    (top * (1.0 - fy) + bottom * fy)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn blit_glyph(
    canvas: &mut [u8],
    cw: usize,
    ch: usize,
    bitmap: &[u8],
    gw: usize,
    gh: usize,
    x: i32,
    y: i32,
    color: [u8; 4],
    shear_x: f32,
) {
    for row in 0..gh {
        let x_shift = (row as f32 * shear_x).round() as i32;
        for col in 0..gw {
            let cov = bitmap[row * gw + col];
            if cov == 0 {
                continue;
            }

            let px = x + col as i32 + x_shift;
            let py = y + row as i32;
            if px < 0 || py < 0 || px >= cw as i32 || py >= ch as i32 {
                continue;
            }

            let i = (py as usize * cw + px as usize) * 4;
            if i + 4 > canvas.len() {
                continue;
            }

            let mut src = color;
            src[3] = (color[3] as u32 * cov as u32 / 255) as u8;
            alpha_over_pixel(&mut canvas[i..i + 4], &src);
        }
    }
}

fn draw_rect(
    canvas: &mut [u8],
    width: usize,
    height: usize,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: [u8; 4],
) {
    for py in y.max(0)..(y + h).min(height as i32) {
        for px in x.max(0)..(x + w).min(width as i32) {
            let i = ((py as usize * width) + px as usize) * 4;
            alpha_over_pixel(&mut canvas[i..i + 4], &color);
        }
    }
}

fn parse_argb_hex(input: &str, default: [u8; 4]) -> [u8; 4] {
    let s = input.trim().trim_start_matches('#');
    match s.len() {
        8 => {
            let a = u8::from_str_radix(&s[0..2], 16).ok();
            let r = u8::from_str_radix(&s[2..4], 16).ok();
            let g = u8::from_str_radix(&s[4..6], 16).ok();
            let b = u8::from_str_radix(&s[6..8], 16).ok();
            match (r, g, b, a) {
                (Some(r), Some(g), Some(b), Some(a)) => [r, g, b, a],
                _ => default,
            }
        }
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok();
            let g = u8::from_str_radix(&s[2..4], 16).ok();
            let b = u8::from_str_radix(&s[4..6], 16).ok();
            match (r, g, b) {
                (Some(r), Some(g), Some(b)) => [r, g, b, 255],
                _ => default,
            }
        }
        _ => default,
    }
}

pub(crate) fn encode_opus(
    mixed: &miniter_audio::mix::MixedAudio,
    bitrate_bps: u32,
) -> Result<EncodedOpus, String> {
    use oporus::{
        Application as OporusApplication, Bitrate as OporusBitrate, Channels as OporusChannels,
        Encoder as OporusEncoder, FrameDuration as OporusFrameDuration,
    };

    let channels = mixed.channels;

    let oporus_channels = match channels {
        1 => OporusChannels::Mono,
        2 => OporusChannels::Stereo,
        other => return Err(format!("Unsupported channel count: {other}")),
    };

    let sample_rate = normalize_audio_sample_rate(mixed.sample_rate);
    let pcm = if mixed.sample_rate == sample_rate {
        mixed.samples.clone()
    } else {
        if mixed.sample_rate == 0 {
            return Err("Unsupported sample rate: 0".to_string());
        }
        miniter_audio::playback::resample_interleaved(
            &mixed.samples,
            mixed.sample_rate,
            sample_rate,
            channels as usize,
        )
        .map_err(|e| e.to_string())?
    };

    let mut encoder =
        OporusEncoder::builder(sample_rate, oporus_channels, OporusApplication::Audio)
            .bitrate(OporusBitrate::Bits(bitrate_bps.min(i32::MAX as u32) as i32))
            .complexity(10)
            .vbr(false)
            .inband_fec(false)
            .packet_loss_perc(0)
            .frame_duration(OporusFrameDuration::Ms20)
            .build()
            .map_err(|e| format!("Opus encoder init failed: {e:?}"))?;

    let frame_size = (sample_rate / 50) as usize;
    let samples_per_packet = frame_size * channels as usize;

    let preskip_48k = ((312 * 48_000 + sample_rate / 2) / sample_rate.max(1)) as u64;

    let mut packets = Vec::new();
    let mut out_buf = vec![0u8; 1275];
    let mut offset = 0usize;
    let mut pts_samples = 0u64;

    while offset < pcm.len() {
        let remaining = pcm.len() - offset;
        let take = remaining.min(samples_per_packet);

        let mut frame = vec![0.0f32; samples_per_packet];
        frame[..take].copy_from_slice(&pcm[offset..offset + take]);

        let written = encoder
            .encode_float(&frame, &mut out_buf)
            .map_err(|e| format!("Opus encode failed: {e:?}"))?;

        let raw_us = (pts_samples * 1_000_000) / sample_rate as u64;
        packets.push(EncodedOpusPacket {
            pts_us: raw_us,
            bytes: out_buf[..written].to_vec(),
        });

        offset += take;
        pts_samples += frame_size as u64;
    }

    Ok(EncodedOpus {
        channels,
        packets,
        sample_rate,
        preskip_48k: preskip_48k as u16,
    })
}

#[derive(Debug, Clone)]
pub(crate) struct EncodedFlacPacket {
    pub pts_us: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct EncodedFlac {
    pub sample_rate: u32,
    pub channels: u16,
    /// Raw 34-byte STREAMINFO body for muxfin's `with_flac_streaminfo`
    /// (totals zeroed; the muxer recomputes them from queued frames).
    pub streaminfo: [u8; 34],
    pub packets: Vec<EncodedFlacPacket>,
}

/// Encode mixed f32 PCM to native FLAC frames with dissonia (same
/// encoder family yadaw uses for FLAC export), for muxfin's `FlacMuxer`.
///
/// 16-bit with triangular dither (yadaw's `encode_pcm_from_f32`
/// shaping); FLAC has no 32-bit-float mode, so 32-bit requests are
/// rejected rather than silently truncated.
pub(crate) fn encode_flac(mixed: &miniter_audio::mix::MixedAudio) -> Result<EncodedFlac, String> {
    use dissonia_codec_flac::FlacEncoder;
    use dissonia_core::audio::{AudioBufferRef, AudioSpec, ChannelLayout, SampleFormat};
    use dissonia_core::codecs::{Encoder, PacketSink};

    let channels = mixed.channels;
    let layout = match channels {
        1 => ChannelLayout::MONO,
        2 => ChannelLayout::STEREO,
        other => return Err(format!("Unsupported channel count: {other}")),
    };
    let sample_rate = mixed.sample_rate;
    if sample_rate == 0 || sample_rate > 655_350 {
        return Err(format!("Unsupported sample rate: {sample_rate}"));
    }
    if !mixed.samples.len().is_multiple_of(channels.max(1) as usize) {
        return Err("Truncated final sample frame".to_string());
    }

    let spec = AudioSpec::new(sample_rate, layout, SampleFormat::I16);
    let mut encoder =
        FlacEncoder::new(spec).map_err(|e| format!("FLAC encoder init failed: {e}"))?;
    // Copy out before `encode` takes `&mut`: `info` borrows `encoder`.
    let (min_block_size, max_block_size, bits_per_sample) = {
        let info = encoder
            .codec_parameters()
            .flac_stream_info()
            .ok_or_else(|| "FLAC encoder produced no stream info".to_string())?;
        (
            info.min_block_size,
            info.max_block_size,
            info.bits_per_sample,
        )
    };

    // Triangular-dithered f32 -> i16 (yadaw shaping, deterministic seed).
    let mut dither = 0x1234_5678_9ABC_DEF0u64;
    let mut next_tri = move || {
        dither = dither
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let r1 = ((dither >> 33) as f32) / (u32::MAX as f32) - 0.5;
        dither = dither
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let r2 = ((dither >> 33) as f32) / (u32::MAX as f32) - 0.5;
        r1 + r2
    };
    let pcm16: Vec<i16> = mixed
        .samples
        .iter()
        .map(|&s| {
            let v = s.clamp(-1.0, 1.0) * i16::MAX as f32 + next_tri();
            v.round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
        })
        .collect();

    struct VecSink {
        packets: Vec<EncodedFlacPacket>,
        next_pts_us: u64,
        sample_rate: u64,
    }
    impl PacketSink for VecSink {
        fn write_packet(
            &mut self,
            packet: dissonia_core::packet::EncodedPacket,
        ) -> dissonia_core::Result<()> {
            self.packets.push(EncodedFlacPacket {
                pts_us: self.next_pts_us,
                bytes: packet.data.into_vec(),
            });
            let duration = packet.duration.unwrap_or(0);
            self.next_pts_us += duration * 1_000_000 / self.sample_rate.max(1);
            Ok(())
        }
    }
    let mut sink = VecSink {
        packets: Vec::new(),
        next_pts_us: 0,
        sample_rate: u64::from(sample_rate),
    };
    encoder
        .encode(AudioBufferRef::I16(&pcm16), &mut sink)
        .map_err(|e| format!("FLAC encode failed: {e}"))?;
    encoder
        .flush(&mut sink)
        .map_err(|e| format!("FLAC finalize failed: {e}"))?;

    let streaminfo = muxfin::codec::flac::build_streaminfo(
        min_block_size,
        max_block_size,
        sample_rate,
        channels as u8,
        bits_per_sample,
        0,
    );

    Ok(EncodedFlac {
        sample_rate,
        channels,
        streaminfo,
        packets: sink.packets,
    })
}

pub(crate) fn downscale_rgba_for_preview(
    data: &[u8],
    width: u32,
    height: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    const MAX_DIM: u32 = 160;
    let (pw, ph) = if width > height {
        (MAX_DIM, (height * MAX_DIM / width).max(1))
    } else {
        ((width * MAX_DIM / height).max(1), MAX_DIM)
    };
    if pw >= width || ph >= height {
        return None;
    }
    let mut out = Vec::with_capacity((pw * ph * 4) as usize);
    for y in 0..ph {
        let src_y = (y * height / ph) as usize;
        for x in 0..pw {
            let src_x = (x * width / pw) as usize;
            let si = (src_y * width as usize + src_x) * 4;
            out.extend_from_slice(&data[si..si + 4]);
        }
    }
    Some((pw, ph, out))
}

/// Render settings resolved from a project's export profile.
#[derive(Debug)]
pub(crate) struct RenderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// Get the plain subtitle text at a given timestamp from an SRT or ASS/SSA file.
/// Returns None on wasm (no filesystem access) or if the file can't be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn subtitle_text_at(path: &str, timestamp_us: i64) -> Option<String> {
    let file_path = std::path::Path::new(path);
    let ext = file_path.extension()?.to_str()?.to_ascii_lowercase();
    let content = std::fs::read_to_string(file_path).ok()?;
    let text = match ext.as_str() {
        "srt" => subtitle_text_at_from_srt(&content, timestamp_us),
        "ass" | "ssa" => subtitle_text_at_from_ass(&content, timestamp_us),
        _ => None,
    };
    text.map(|t| strip_ass_override_tags(&t))
}

#[cfg(target_arch = "wasm32")]
pub fn subtitle_text_at(_path: &str, _timestamp_us: i64) -> Option<String> {
    None
}

pub fn subtitle_text_at_from_srt(content: &str, timestamp_us: i64) -> Option<String> {
    crate::subtitles::cue_text_at(&crate::subtitles::parse_srt_content(content), timestamp_us)
}

pub fn subtitle_text_at_from_ass(content: &str, timestamp_us: i64) -> Option<String> {
    let cues = crate::subtitles::parse_ass_content(content, false);
    crate::subtitles::cue_text_at(&cues, timestamp_us)
}

pub(crate) fn is_image_path(path: &str) -> bool {
    matches!(
        std::path::Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tiff" | "tif")
    )
}

/// Map a subtitle cue to a timeline sample (pure transform, no I/O).
pub(crate) fn map_subtitle_cue_to_timeline_sample(
    clip: &miniter_domain::clip::Clip,
    start_us: i64,
    end_us: i64,
    text: &str,
) -> Option<SoftSubtitleSample> {
    map_subtitle_event_to_timeline_sample(clip, start_us, end_us, text, None)
}

/// Map a subtitle cue plus its ASS Dialogue event to a timeline sample.
///
/// Carries the full [`muxfin::codec::ass::AssEvent`] (style, margins,
/// effect) through clip trims/speed so Matroska `Ssa`/`Ass` tracks emit
/// styled events with retimed start/duration.
pub(crate) fn map_subtitle_event_to_timeline_sample(
    clip: &miniter_domain::clip::Clip,
    start_us: i64,
    end_us: i64,
    text: &str,
    ass_event: Option<muxfin::codec::ass::AssEvent>,
) -> Option<SoftSubtitleSample> {
    let clip_source_start = clip.source_start.as_micros();
    let inferred_source_end =
        clip_source_start + clip.source_offset_at(clip.timeline_duration).max(1);
    let clip_source_end = if clip.source_end.as_micros() > clip_source_start {
        clip.source_end.as_micros()
    } else {
        inferred_source_end
    };

    let visible_start = start_us.max(clip_source_start);
    let visible_end = end_us.min(clip_source_end);
    if visible_end <= visible_start {
        return None;
    }

    let local_start = clip.local_offset_at_source_offset(visible_start - clip_source_start);
    let local_end = clip.local_offset_at_source_offset(visible_end - clip_source_start);

    let clip_timeline_start = clip.timeline_start.as_micros();
    let clip_timeline_end = clip.timeline_end().as_micros();

    let sample_start = (clip_timeline_start + local_start).clamp(0, clip_timeline_end);
    let sample_end = (clip_timeline_start + local_end).clamp(0, clip_timeline_end);
    if sample_end <= sample_start {
        return None;
    }

    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    Some(SoftSubtitleSample {
        start_us: sample_start,
        duration_us: (sample_end - sample_start).max(1),
        text: text.to_string(),
        ass_event,
    })
}

#[cfg(test)]
mod canvas_background_tests {
    use super::{
        canvas_background_spec, fit_rgba_into_canvas_with_background, paint_canvas_background,
    };
    use miniter_domain::filter::{CanvasBackgroundMode, VideoFilter};

    fn opaque_red(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 4];
        for px in v.as_chunks_mut::<4>().0 {
            px[0] = 255;
            px[3] = 255;
        }
        v
    }

    #[test]
    fn spec_extraction_finds_canvas_filter() {
        let list = vec![
            VideoFilter::Grayscale,
            VideoFilter::CanvasBackground {
                mode: CanvasBackgroundMode::Blur,
                color: "FF112233".into(),
                blur_radius: 12.0,
            },
        ];
        let (mode, color, radius) = canvas_background_spec(&list).expect("spec");
        assert!(matches!(mode, CanvasBackgroundMode::Blur));
        assert_eq!(color, "FF112233");
        assert_eq!(radius, 12.0);
        assert!(canvas_background_spec(&[VideoFilter::Grayscale]).is_none());
    }

    #[test]
    fn color_fill_paints_transparent_surround_only() {
        let src = opaque_red(4, 2);
        let mut fitted = fit_rgba_into_canvas_with_background(
            &src,
            4,
            2,
            4,
            4,
            Some((&CanvasBackgroundMode::Color, "FF00FF00", 0.0)),
        );
        assert_eq!(fitted.len(), 4 * 4 * 4);
        assert_eq!(&fitted[0..4], &[0, 255, 0, 255]);
        let mid = 2 * 4 * 4;
        assert_eq!(fitted[mid], 255);
        assert_eq!(fitted[mid + 3], 255);
        let plain = fit_rgba_into_canvas_with_background(&src, 4, 2, 4, 4, None);
        assert_eq!(&plain[0..4], &[0, 0, 0, 0]);
        let _ = &mut fitted;
    }

    #[test]
    fn blur_cover_produces_opaque_canvas() {
        let src = opaque_red(8, 8);
        let mut canvas = super::fit_rgba_into_canvas(&src, 8, 8, 8, 4);
        paint_canvas_background(
            &mut canvas,
            &src,
            8,
            8,
            8,
            4,
            &CanvasBackgroundMode::Blur,
            "FF000000",
            4.0,
        );
        assert!(canvas.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }
}

#[cfg(test)]
mod font_bytes_tests {
    use super::font_bytes_for_path;
    use std::collections::HashMap;

    #[test]
    fn registered_map_beats_filesystem() {
        let mut map = HashMap::new();
        map.insert("wasm://local/1/font.ttf".to_string(), vec![1u8, 2, 3]);
        assert_eq!(
            font_bytes_for_path(Some("wasm://local/1/font.ttf"), &map),
            Some(vec![1u8, 2, 3])
        );
    }

    #[test]
    fn missing_path_yields_none() {
        let map = HashMap::new();
        assert_eq!(
            font_bytes_for_path(Some("/definitely/not/here-xyz.ttf"), &map),
            None
        );
        assert_eq!(font_bytes_for_path(None, &map), None);
        assert_eq!(font_bytes_for_path(Some(""), &map), None);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_VIDEO_BITRATE_KBPS, MIN_VIDEO_BITRATE_KBPS, OPUS_MAX_BITRATE_KBPS,
        downscale_rgba_for_preview, normalize_audio_bitrate_kbps, normalize_audio_sample_rate,
        normalize_even_dimension, pts_us_to_timebase, video_bitrate_bps,
    };

    fn solid_rgba(w: u32, h: u32) -> Vec<u8> {
        vec![128u8; (w as usize) * (h as usize) * 4]
    }

    #[test]
    fn preview_downscale_preserves_aspect_and_size_invariant() {
        let (pw, ph, out) =
            downscale_rgba_for_preview(&solid_rgba(1920, 1080), 1920, 1080).expect("downscale");
        assert_eq!((pw, ph), (160, 90));
        assert_eq!(out.len(), 160 * 90 * 4);

        let (pw, ph, out) =
            downscale_rgba_for_preview(&solid_rgba(1080, 1920), 1080, 1920).expect("downscale");
        assert_eq!((pw, ph), (90, 160));
        assert_eq!(out.len(), 90 * 160 * 4);
    }

    #[test]
    fn preview_small_frames_are_not_upscaled() {
        assert!(downscale_rgba_for_preview(&solid_rgba(160, 90), 160, 90).is_none());
        assert!(downscale_rgba_for_preview(&solid_rgba(80, 60), 80, 60).is_none());
    }

    #[test]
    fn preview_output_never_empty_or_mismatched() {
        for (w, h) in [(1920, 1080), (3840, 2160), (640, 480), (161, 161)] {
            if let Some((pw, ph, out)) = downscale_rgba_for_preview(&solid_rgba(w, h), w, h) {
                assert!(pw >= 1 && ph >= 1);
                assert!(pw <= 160 && ph <= 160);
                assert_eq!(out.len(), (pw as usize) * (ph as usize) * 4);
            }
        }
    }

    #[test]
    fn video_bitrate_clamps_and_cannot_overflow() {
        assert_eq!(video_bitrate_bps(0), MIN_VIDEO_BITRATE_KBPS * 1000);
        assert_eq!(video_bitrate_bps(100), MIN_VIDEO_BITRATE_KBPS * 1000);
        assert_eq!(video_bitrate_bps(8_000), 8_000_000);
        assert_eq!(
            video_bitrate_bps(u32::MAX),
            MAX_VIDEO_BITRATE_KBPS.saturating_mul(1000)
        );
    }

    #[test]
    fn audio_bitrate_clamps_to_opus_range() {
        assert_eq!(normalize_audio_bitrate_kbps(0), 32);
        assert_eq!(normalize_audio_bitrate_kbps(192), 192);
        assert_eq!(normalize_audio_bitrate_kbps(999_999), OPUS_MAX_BITRATE_KBPS);
    }

    #[test]
    fn audio_sample_rate_snaps_to_supported() {
        assert_eq!(normalize_audio_sample_rate(0), 48_000);
        assert_eq!(normalize_audio_sample_rate(8_000), 8_000);
        assert_eq!(normalize_audio_sample_rate(44_100), 48_000);
        assert_eq!(normalize_audio_sample_rate(11_000), 12_000);
    }

    #[test]
    fn even_dimension_never_zero_or_odd() {
        assert_eq!(normalize_even_dimension(0, 1920), 1920);
        assert_eq!(normalize_even_dimension(853, 1920), 852);
        assert_eq!(normalize_even_dimension(1, 1920), 2);
    }

    #[test]
    fn curved_overlay_draws_glyphs() {
        use miniter_domain::text_overlay::{TextOverlay, TextStyle};
        let overlay = TextOverlay {
            text: "Text".into(),
            style: TextStyle {
                font_size: 75.6,
                background_color: Some("#000000".into()),
                curve_radius: 285.0,
                bold: true,
                italic: true,
                shadow: true,
                outline_color: Some("#000000".into()),
                outline_width: 2.0,
                ..Default::default()
            },
        };
        let canvas = super::render_text_overlay_with_files(
            &overlay,
            2160,
            972,
            None,
            &std::collections::HashMap::new(),
        );
        // White glyph pixels over the black plate must exist.
        let mut bright = 0usize;
        for px in canvas.chunks_exact(4) {
            if px[0] > 150 && px[1] > 150 && px[2] > 150 && px[3] > 150 {
                bright += 1;
            }
        }
        assert!(bright > 100, "curved glyphs missing, bright={bright}");
    }

    #[test]
    fn transform_out_of_bounds_stays_transparent() {
        // Solid red 8x4; translate +0.5 horizontally must leave the right
        // half transparent instead of smearing the red edge across it.
        let src = vec![255u8, 0, 0, 255].repeat(8 * 4);
        let out = super::transform_rgba(&src, 8, 4, 1.0, 1.0, 0.5, 0.0, 0.0);
        for y in 0..4 {
            for x in 0..8 {
                let px = &out[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
                if x < 4 {
                    assert_eq!(px, &[0, 0, 0, 0], "pixel {x},{y} should be transparent outside the source");
                } else {
                    assert_eq!(px, &[255, 0, 0, 255], "pixel {x},{y} should sample the source");
                }
            }
        }
    }

    #[test]
    fn timebase_conversion_matches_fps() {
        assert_eq!(pts_us_to_timebase(1_000_000, 30, 1), 30);
        assert_eq!(
            pts_us_to_timebase(1_001_000, 30000, 1001),
            (1_001_000u128 * 30000 / (1001 * 1_000_000)) as u64
        );
    }
}
