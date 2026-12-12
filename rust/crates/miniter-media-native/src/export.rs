use crate::HARDWARE_FALLBACK_OCCURRED;

use crate::clear_session_cache;

use crate::decoder::{DecodeError, VideoDecodeSession};

use crate::encoder::{EncodeError, EncodedVideoOutput, VideoEncodeSession};
use crate::encoder_av1::{Av1EncodeError, Av1EncodeSession, Av1Packet};
use crate::encoder_hw::HwEncodeSession;
use crate::filters;
use crate::frame::{MatrixCoeffs, RgbaFrame};
use crate::image_cache::ImageCache;
use crate::mux::{
    ContainerFormat, MkvMuxer, Mp4Muxer, MuxError, SubtitleTrackCodecOut, SubtitleTrackConfigOut,
    VideoTrackCodecOut, extract_sps_pps,
};
use crate::subtitle::SubtitleRenderer;

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};

use crate::export_shared::*;
use miniter_audio::mix::{AudioMixError, MixedAudio, mix_project_audio};
use miniter_domain::Project;
use miniter_domain::clip::ClipId;
use miniter_domain::clip::ClipKind;
use miniter_domain::ease_in_out;
use miniter_domain::export::{ExportFormat, SubtitleMode};
use miniter_domain::mask::BlendMode;
use miniter_domain::text_overlay::{TextAlignment, TextOverlay, TextStyle};
use miniter_domain::time::{TimeRange, Timestamp};
use miniter_domain::track::TrackKind;
use miniter_render_plan::compositor::{FramePlanIterator, first_video_dimensions};
use miniter_render_plan::render_graph::{RenderNode, RenderPlan, plan_frame};
use miniter_render_plan::transition_blend::{
    opacity_pair, slide_offset, slide_offset_y, transition_scales,
};
use miniter_render_plan::validate::validate_frame_plan;
use std::collections::HashMap;
use std::fs::{File, create_dir_all};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

pub(crate) static EXPORT_PREVIEW: OnceLock<Mutex<Option<(u32, u32, Vec<u8>)>>> = OnceLock::new();

fn preview_store() -> &'static Mutex<Option<(u32, u32, Vec<u8>)>> {
    EXPORT_PREVIEW.get_or_init(|| Mutex::new(None))
}

pub fn take_export_preview() -> Option<(u32, u32, Vec<u8>)> {
    preview_store().lock().ok()?.take()
}

/// Non-destructive read of the latest export preview frame.
///
/// Prefer this from polling loops: `take_*` consumes the frame, so a poll
/// that arrives before the next rendered frame sees `None` and the UI
/// flickers. `peek_*` keeps the last frame visible until a newer one arrives.
pub fn peek_export_preview() -> Option<(u32, u32, Vec<u8>)> {
    preview_store().lock().ok()?.clone()
}

pub fn clear_export_preview() {
    if let Ok(mut preview) = preview_store().lock() {
        *preview = None;
    }
}

fn store_preview_frame(rgba: &[u8], width: u32, height: u32) {
    let preview = if let Some(down) = downscale_rgba_for_preview(rgba, width, height) {
        down
    } else {
        (width, height, rgba.to_vec())
    };
    if let Ok(mut store) = preview_store().lock() {
        *store = Some(preview);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
    #[error("Decode: {0}")]
    Decode(#[from] DecodeError),
    #[error("H.264 encode: {0}")]
    H264Encode(#[from] EncodeError),
    #[error("AV1 encode: {0}")]
    Av1Encode(#[from] Av1EncodeError),
    #[error("MP4 mux: {0}")]
    Mp4Mux(#[from] MuxError),
    #[error("Audio mix: {0}")]
    AudioMix(#[from] AudioMixError),
    #[error("Opus encode: {0}")]
    OpusEncode(#[from] OpusEncodeError),
    #[error("MP3 encode: {0}")]
    Mp3Encode(String),
    #[error("Could not extract SPS/PPS from H.264 stream")]
    MissingAvcConfig,
    #[error("Export cancelled")]
    Cancelled,
    #[error("Internal export state: {0}")]
    Internal(String),
    #[error("Export range is empty")]
    EmptyRange,
    #[error("Export range contains no audio")]
    NoAudioInRange,
    #[error("Unsupported export format")]
    UnsupportedFormat,
    #[error("GIF encode: {0}")]
    GifEncode(#[from] image::ImageError),
}

pub fn was_hardware_fallback() -> bool {
    HARDWARE_FALLBACK_OCCURRED.load(Ordering::SeqCst)
}

pub fn export_project<F>(
    project: &Project,
    output_path: &Path,
    is_cancelled: F,
    on_progress: impl Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    clear_session_cache();
    clear_export_preview();
    HARDWARE_FALLBACK_OCCURRED.store(false, Ordering::SeqCst);
    let settings = resolve_render_settings(project);
    let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);
    let range = export_range(project)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_dir_all(parent)?;
    }

    let result = match project.export_profile.format {
        ExportFormat::Mp4 => export_h264(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            ContainerFormat::Mp4,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Mov => export_h264(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            ContainerFormat::Mov,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Av1Ivf => export_av1(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            Av1Container::Ivf,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Av1Mp4 => export_av1(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            Av1Container::Mp4,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Av1Mkv => export_av1(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            Av1Container::Mkv,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Av1WebM => export_av1(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            Av1Container::WebM,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Opus => {
            export_opus_ogg(project, output_path, range, &is_cancelled, &on_progress)
        }
        ExportFormat::Flac => export_flac(project, output_path, range, &is_cancelled, &on_progress),
        ExportFormat::H264Mkv => export_h264_mkv(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            bitrate_kbps,
            range,
            &is_cancelled,
            &on_progress,
        ),
        ExportFormat::Gif => export_gif(
            project,
            output_path,
            settings.width,
            settings.height,
            settings.fps,
            range,
            &is_cancelled,
            &on_progress,
        ),
        _ => return Err(ExportError::UnsupportedFormat),
    };
    clear_session_cache();
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Av1Container {
    Ivf,
    Mp4,
    Mkv,
    WebM,
}

fn export_range(project: &Project) -> Result<Option<TimeRange>, ExportError> {
    let Some(range) = project.export_range else {
        return Ok(None);
    };
    let resolved = range.resolve(project.timeline.duration_end());
    if resolved.duration().is_zero() {
        return Err(ExportError::EmptyRange);
    }
    Ok(Some(resolved))
}

fn frame_plan_iterator<'a>(
    project: &'a Project,
    width: u32,
    height: u32,
    fps: f64,
    range: Option<TimeRange>,
) -> FramePlanIterator<'a> {
    let subtitle_mode = project.export_profile.subtitle_mode;
    match range {
        Some(range) => FramePlanIterator::with_range(
            &project.timeline,
            width,
            height,
            fps,
            subtitle_mode,
            range,
        ),
        None => FramePlanIterator::with_render_settings(
            &project.timeline,
            width,
            height,
            fps,
            subtitle_mode,
        ),
    }
}

fn pts_origin_us(range: Option<TimeRange>) -> i64 {
    range.map_or(0, |range| range.start.as_micros())
}

fn resolve_render_settings(project: &Project) -> RenderSettings {
    let (profile_w, profile_h) = project.export_profile.resolution.dimensions();
    let (source_w, source_h) = first_video_dimensions(&project.timeline).unwrap_or((1920, 1080));

    if profile_w > 0 && profile_h > 0 {
        log::info!(
            "Export resolution requested: {}x{} (source {}x{})",
            profile_w,
            profile_h,
            source_w,
            source_h
        );
    } else {
        log::info!(
            "Export resolution requested: source ({}x{})",
            source_w,
            source_h
        );
    }

    let width = normalize_even_dimension(if profile_w > 0 { profile_w } else { source_w }, 1920);
    let height = normalize_even_dimension(if profile_h > 0 { profile_h } else { source_h }, 1080);
    let fps = if project.export_profile.fps.is_finite() && project.export_profile.fps > 0.0 {
        project.export_profile.fps
    } else {
        30.0
    };

    log::info!(
        "Export render settings resolved: {}x{} @ {:.3}fps",
        width,
        height,
        fps
    );

    RenderSettings { width, height, fps }
}

/// The height text overlay font sizes are authored against: the project's
/// resolved export height. Preview renders scale font sizes by
/// target_height / this value.
pub fn resolved_export_height(project: &Project) -> u32 {
    resolve_render_settings(project).height
}

/// Determine the color matrix for export encoding from the first video clip's
/// decoded frame. Falls back to BT.709 (previous behavior) when unavailable.
fn sniff_source_matrix(project: &Project) -> MatrixCoeffs {
    let path = project
        .timeline
        .tracks
        .iter()
        .flat_map(|t| &t.clips)
        .filter_map(|c| match &c.kind {
            ClipKind::Video(v) => Some(v.source_path.as_str()),
            _ => None,
        })
        .next();
    let Some(path) = path else {
        return MatrixCoeffs::Bt709;
    };
    if miniter_audio::util::is_image_file(Path::new(path)) {
        return MatrixCoeffs::Bt709;
    }
    let Ok(mut session) = VideoDecodeSession::open(Path::new(path), false) else {
        return MatrixCoeffs::Bt709;
    };
    match session.next_frame() {
        Ok(Some(frame)) => frame.color_info.matrix,
        _ => MatrixCoeffs::Bt709,
    }
}

#[derive(Debug, Clone)]
struct SourceSubtitleCue {
    start_us: i64,
    end_us: i64,
    text: String,
    ass_event: Option<muxfin::codec::ass::AssEvent>,
}

/// Collected soft-subtitle payload for one export: timeline-mapped samples
/// plus the track declaration (codec + ASS CodecPrivate when styled).
struct SoftSubtitlePayload {
    samples: Vec<SoftSubtitleSample>,
    track: Option<SubtitleTrackConfigOut>,
}

fn collect_soft_subtitle_samples_mkv(project: &Project) -> SoftSubtitlePayload {
    use muxfin::codec::ass::{codec_private_from_script, parse_dialogue_events};

    let mut samples = Vec::new();
    let mut ass_private: Option<Vec<u8>> = None;
    let mut ass_codec: Option<SubtitleTrackCodecOut> = None;

    for track in &project.timeline.tracks {
        if track.kind != TrackKind::Subtitle || track.muted {
            continue;
        }
        for clip in &track.clips {
            if clip.muted {
                continue;
            }
            let ClipKind::Subtitle(sub) = &clip.kind else {
                continue;
            };
            let path = Path::new(&sub.source_path);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            match ext.as_deref() {
                Some("srt") => match parse_srt_cues(path) {
                    Ok(cues) => samples.extend(
                        cues.into_iter()
                            .filter_map(|cue| map_cue_to_timeline_sample(clip, cue)),
                    ),
                    Err(err) => {
                        log::warn!("Failed to parse subtitle '{}': {}", path.display(), err)
                    }
                },
                Some("ass") | Some("ssa") => {
                    let is_ssa = ext.as_deref() == Some("ssa");
                    let content = match std::fs::read_to_string(path) {
                        Ok(c) => c,
                        Err(err) => {
                            log::warn!("Failed to read subtitle '{}': {}", path.display(), err);
                            continue;
                        }
                    };
                    if ass_private.is_none() {
                        ass_private = codec_private_from_script(&content);
                        if ass_private.is_none() {
                            log::warn!(
                                "ASS/SSA '{}' has no styles section; CodecPrivate unavailable, cues muxed as plain text",
                                path.display()
                            );
                        } else {
                            ass_codec = Some(if is_ssa {
                                SubtitleTrackCodecOut::Ssa
                            } else {
                                SubtitleTrackCodecOut::Ass
                            });
                        }
                    }
                    let timed = crate::subtitles::parse_ass_content(&content, true);
                    let fields = parse_dialogue_events(&content);
                    let paired: Vec<SourceSubtitleCue> = if timed.len() == fields.len() {
                        timed
                            .into_iter()
                            .zip(fields)
                            .map(|(cue, event)| SourceSubtitleCue {
                                start_us: cue.start_us,
                                end_us: cue.end_us,
                                text: cue.text,
                                ass_event: Some(event),
                            })
                            .collect()
                    } else {
                        log::warn!(
                            "ASS '{}' Dialogue count mismatch (timed {} vs raw {}); muxing as plain text",
                            path.display(),
                            timed.len(),
                            fields.len()
                        );
                        timed
                            .into_iter()
                            .map(|cue| SourceSubtitleCue {
                                start_us: cue.start_us,
                                end_us: cue.end_us,
                                text: cue.text,
                                ass_event: None,
                            })
                            .collect()
                    };
                    samples.extend(
                        paired
                            .into_iter()
                            .filter_map(|cue| map_event_to_timeline_sample(clip, cue)),
                    );
                }
                _ => {
                    log::warn!(
                        "Unsupported subtitle extension for soft export: {}",
                        path.display()
                    );
                    continue;
                }
            }
        }
    }

    samples.sort_by_key(|s| s.start_us);

    let track = if samples.is_empty() {
        None
    } else if let (Some(codec), Some(private)) = (ass_codec, ass_private) {
        // Styled track: SRT cues mixed in are converted to minimal ASS
        // events (Default style) so every sample can use write_ass_event.
        for sample in &mut samples {
            if sample.ass_event.is_none() {
                sample.ass_event = Some(muxfin::codec::ass::AssEvent {
                    layer: "0".to_string(),
                    style: "Default".to_string(),
                    name: String::new(),
                    margin_l: "0".to_string(),
                    margin_r: "0".to_string(),
                    margin_v: "0".to_string(),
                    effect: String::new(),
                    text: sample.text.replace('\n', "\\N"),
                });
            }
        }
        Some(SubtitleTrackConfigOut {
            codec,
            language: Some("und".to_string()),
            ass_codec_private: Some(private),
        })
    } else {
        // Strip ASS events when no CodecPrivate is available (all-plain).
        for sample in &mut samples {
            sample.ass_event = None;
        }
        Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
    };

    SoftSubtitlePayload { samples, track }
}

fn map_event_to_timeline_sample(
    clip: &miniter_domain::clip::Clip,
    cue: SourceSubtitleCue,
) -> Option<SoftSubtitleSample> {
    map_subtitle_event_to_timeline_sample(clip, cue.start_us, cue.end_us, &cue.text, cue.ass_event)
}

fn collect_soft_subtitle_samples(project: &Project, output_path: &Path) -> Vec<SoftSubtitleSample> {
    let preserve_styles = output_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("mkv"))
        .unwrap_or(false);

    let mut samples = Vec::new();

    for track in &project.timeline.tracks {
        if track.kind != TrackKind::Subtitle || track.muted {
            continue;
        }

        for clip in &track.clips {
            if clip.muted {
                continue;
            }

            let ClipKind::Subtitle(sub) = &clip.kind else {
                continue;
            };

            let path = Path::new(&sub.source_path);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());

            let cues = match ext.as_deref() {
                Some("srt") => parse_srt_cues(path),
                Some("ass") | Some("ssa") => {
                    if !preserve_styles {
                        log::warn!(
                            "Soft subtitle export to MP4 converts ASS styling to plain text: {}",
                            path.display()
                        );
                    }
                    parse_ass_cues(path, preserve_styles)
                }
                _ => {
                    log::warn!(
                        "Unsupported subtitle extension for soft export: {}",
                        path.display()
                    );
                    continue;
                }
            };

            let cues = match cues {
                Ok(c) => c,
                Err(err) => {
                    log::warn!("Failed to parse subtitle '{}': {}", path.display(), err);
                    continue;
                }
            };

            samples.extend(
                cues.into_iter()
                    .filter_map(|cue| map_cue_to_timeline_sample(clip, cue)),
            );
        }
    }

    samples.sort_by_key(|s| s.start_us);
    samples
}

fn map_cue_to_timeline_sample(
    clip: &miniter_domain::clip::Clip,
    cue: SourceSubtitleCue,
) -> Option<SoftSubtitleSample> {
    map_subtitle_event_to_timeline_sample(clip, cue.start_us, cue.end_us, &cue.text, cue.ass_event)
}

fn parse_srt_cues(path: &Path) -> Result<Vec<SourceSubtitleCue>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read SRT '{}': {}", path.display(), e))?;

    Ok(crate::subtitles::parse_srt_content(&content)
        .into_iter()
        .map(|cue| SourceSubtitleCue {
            start_us: cue.start_us,
            end_us: cue.end_us,
            text: cue.text,
            ass_event: None,
        })
        .collect())
}

fn parse_ass_cues(path: &Path, preserve_styles: bool) -> Result<Vec<SourceSubtitleCue>, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read ASS/SSA '{}': {}", path.display(), e))?;
    Ok(
        crate::subtitles::parse_ass_content(&content, preserve_styles)
            .into_iter()
            .map(|cue| SourceSubtitleCue {
                start_us: cue.start_us,
                end_us: cue.end_us,
                text: cue.text,
                ass_event: None,
            })
            .collect(),
    )
}

struct ExportDecodeSession {
    path: PathBuf,
    session: VideoDecodeSession,
    last_pts: i64,
    last_frame: Option<RgbaFrame>,
    pending_frame: Option<RgbaFrame>,
}

struct ImageSession {
    path: PathBuf,
    frame: RgbaFrame,
}

enum ExportSession {
    Video(ExportDecodeSession),
    Image(ImageSession),
}

impl ExportSession {
    fn path(&self) -> &Path {
        match self {
            ExportSession::Video(entry) => &entry.path,
            ExportSession::Image(entry) => &entry.path,
        }
    }
}

pub struct ExportDecodeCache {
    sessions: HashMap<ClipId, ExportSession>,
    subtitle_renderers: HashMap<String, SubtitleRenderer>,
    image_cache: ImageCache,
    hardware_acceleration: bool,
}

impl ExportDecodeCache {
    pub fn new(hardware_acceleration: bool) -> Self {
        Self {
            sessions: HashMap::new(),
            subtitle_renderers: HashMap::new(),
            image_cache: ImageCache::new(),
            hardware_acceleration,
        }
    }

    fn prune_to_plan(&mut self, root: &RenderNode) {
        fn walk(node: &RenderNode, keep: &mut HashMap<ClipId, PathBuf>) {
            match node {
                RenderNode::VideoFrame {
                    clip_id,
                    source_path,
                    ..
                } => {
                    keep.insert(*clip_id, PathBuf::from(source_path));
                }
                RenderNode::Stack(children) => {
                    for child in children {
                        walk(child, keep);
                    }
                }
                RenderNode::TransitionBlend { bottom, top, .. } => {
                    walk(bottom, keep);
                    walk(top, keep);
                }
                RenderNode::Masked { source, .. } | RenderNode::Adjustment { source, .. } => {
                    walk(source, keep)
                }
                _ => {}
            }
        }

        let mut keep = HashMap::new();
        walk(root, &mut keep);
        self.sessions.retain(|clip_id, session| {
            keep.get(clip_id)
                .is_some_and(|path| session.path() == path.as_path())
        });
    }

    fn extract_frame(
        &mut self,
        clip_id: ClipId,
        path: &Path,
        target_us: i64,
    ) -> Result<RgbaFrame, DecodeError> {
        if !self.sessions.contains_key(&clip_id) {
            if miniter_audio::util::is_image_file(path) {
                let frame = self
                    .image_cache
                    .get_frame(path)
                    .map_err(|_e| DecodeError::NoVideoStream)?;
                let entry = ImageSession {
                    path: path.to_path_buf(),
                    frame,
                };
                self.sessions.insert(clip_id, ExportSession::Image(entry));
            } else {
                let mut session = VideoDecodeSession::open(path, self.hardware_acceleration)?;
                let first_frame = session.next_frame()?;
                let first_pts = first_frame.as_ref().map_or(0, |f| f.pts_us);
                let entry = ExportDecodeSession {
                    path: path.to_path_buf(),
                    session,
                    last_pts: first_pts,
                    last_frame: first_frame,
                    pending_frame: None,
                };
                self.sessions.insert(clip_id, ExportSession::Video(entry));
            }
        }

        match self.sessions.get_mut(&clip_id).ok_or(DecodeError::Other(
            "clip_id missing from decode cache".into(),
        ))? {
            ExportSession::Image(entry) => Ok(entry.frame.clone()),
            ExportSession::Video(entry) => {
                // Backward jumps and large forward jumps seek to the keyframe
                // at or before the target instead of decoding from the file
                // start; the loop below then decodes forward at most one GOP.
                // last_pts is set to the target (not the landed frame's pts)
                // so an overshooting seek does not read as a backward jump
                // on the next call.
                const SEEK_FORWARD_THRESHOLD_US: i64 = 1_500_000;
                if target_us < entry.last_pts
                    || target_us - entry.last_pts > SEEK_FORWARD_THRESHOLD_US
                {
                    if entry.session.seek_to_time_us(target_us).is_err() {
                        entry.session.reset()?;
                    }
                    entry.last_pts = target_us;
                    entry.last_frame = None;
                    entry.pending_frame = None;
                }
                if let Some(ref pending) = entry.pending_frame {
                    if target_us < pending.pts_us {
                        return entry.last_frame.clone().ok_or(DecodeError::NoVideoStream);
                    } else {
                        entry.last_frame = Some(pending.clone());
                        entry.last_pts = pending.pts_us;
                        entry.pending_frame = None;
                    }
                }
                if let Some(ref last) = entry.last_frame
                    && last.pts_us == target_us
                {
                    return Ok(last.clone());
                }

                entry.session.set_skip_before_pts_us(target_us);
                let mut recovered = false;
                loop {
                    match entry.session.next_frame() {
                        Ok(Some(frame)) => {
                            if frame.pts_us == target_us {
                                entry.last_pts = frame.pts_us;
                                entry.last_frame = Some(frame.clone());
                                entry.pending_frame = None;
                                return Ok(frame);
                            }
                            if frame.pts_us > target_us {
                                let _has_last = entry.last_frame.is_some();
                                if let Some(ref last) = entry.last_frame {
                                    entry.pending_frame = Some(frame.clone());
                                    return Ok(last.clone());
                                }
                                // use target_us rather than frame.pts_us so the
                                // next call doesn't see a backward jump and reset.
                                entry.last_pts = target_us;
                                entry.last_frame = Some(frame.clone());
                                return Ok(frame);
                            }
                            entry.last_pts = frame.pts_us;
                            entry.last_frame = Some(frame);
                        }
                        Ok(None) => {
                            if let Some(ref pending) = entry.pending_frame {
                                let p = pending.clone();
                                entry.last_frame = Some(p.clone());
                                entry.last_pts = pending.pts_us;
                                entry.pending_frame = None;
                                return Ok(p);
                            }
                            let last = entry.last_frame.clone();
                            return last.ok_or(DecodeError::NoVideoStream);
                        }
                        Err(e) => {
                            if recovered {
                                return Err(e);
                            }
                            recovered = true;
                            entry.session.seek_to_time_us(target_us)?;
                            entry.last_pts = target_us;
                            entry.last_frame = None;
                            entry.pending_frame = None;
                            entry.session.set_skip_before_pts_us(target_us);
                        }
                    }
                }
            }
        }
    }

    fn get_subtitle_renderer(
        &mut self,
        path: &str,
        width: u32,
        height: u32,
        font_path: Option<&str>,
    ) -> Result<&mut crate::subtitle::SubtitleRenderer, crate::subtitle::SubtitleError> {
        let cache_key = match font_path.filter(|p| !p.is_empty()) {
            Some(fp) => format!("{path}\0font:{fp}"),
            None => path.to_string(),
        };
        if !self.subtitle_renderers.contains_key(&cache_key) {
            let mut renderer =
                crate::subtitle::SubtitleRenderer::with_font_override(width, height, font_path)?;
            renderer.load_script(Path::new(path))?;
            self.subtitle_renderers.insert(cache_key.clone(), renderer);
        }

        self.subtitle_renderers.get_mut(&cache_key).ok_or_else(|| {
            crate::subtitle::SubtitleError::Parse("subtitle renderer missing after insert".into())
        })
    }
}

enum AnyEncoder {
    Sw(VideoEncodeSession),
    Hw(HwEncodeSession),
}

impl AnyEncoder {
    fn encode_frame(&mut self, frame: &RgbaFrame) -> Result<EncodedVideoOutput, EncodeError> {
        match self {
            AnyEncoder::Sw(e) => e.encode_frame(frame),
            AnyEncoder::Hw(e) => e.encode_frame(frame),
        }
    }

    /// Drain the HW tail. Native platform encoders emit exactly one packet per
    /// submitted frame, so `pending_frames()` frames are still owed when the
    /// frame loop ends. Reading beyond that count blocks forever: the worker
    /// thread stays alive until the session drops and will never emit another
    /// packet, so the extra read used to freeze the export at 100%.
    /// Best-effort: a drain error must not fail an export that already
    /// encoded every frame - log and return what we have.
    fn finish_hw(&mut self) -> Vec<EncodedVideoOutput> {
        match self {
            AnyEncoder::Sw(_) => Vec::new(),
            AnyEncoder::Hw(e) => {
                let pending = e.pending_frames();
                let mut out = Vec::new();
                for _ in 0..pending {
                    match e.drain_one() {
                        Ok(Some(sample)) => out.push(sample),
                        Ok(None) => break,
                        Err(err) => {
                            log::warn!("HW drain failed after last frame: {err}");
                            break;
                        }
                    }
                }
                if out.len() as u32 != pending {
                    log::warn!(
                        "HW tail drain collected {} of {pending} buffered frames",
                        out.len()
                    );
                }
                out
            }
        }
    }

    fn width(&self) -> u32 {
        match self {
            AnyEncoder::Sw(e) => e.width(),
            AnyEncoder::Hw(e) => e.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            AnyEncoder::Sw(e) => e.height(),
            AnyEncoder::Hw(e) => e.height(),
        }
    }
}

/// Mix the project's audio, encode it to Opus, and build the muxer track
/// config. Both halves are `None` when the project carries no audio samples.
fn mix_and_encode_opus(
    project: &Project,
    range: Option<TimeRange>,
) -> Result<(Option<crate::mux::OpusTrackConfigOut>, Option<EncodedOpus>), ExportError> {
    let sample_rate = normalize_audio_sample_rate(project.export_profile.audio_sample_rate);
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_audio_in_range(mix_project_audio(project, config)?, range);
    apply_export_mastering_from_profile(project, &mut mixed);
    let audio_encoded = if !mixed.samples.is_empty() {
        let bitrate_bps = normalize_audio_bitrate_kbps(project.export_profile.audio_bitrate_kbps)
            .saturating_mul(1000);
        Some(encode_opus(&mixed, bitrate_bps)?)
    } else {
        None
    };
    let audio_track = audio_encoded
        .as_ref()
        .map(|oe| audio_track_config(oe, sample_rate));

    Ok((audio_track, audio_encoded))
}

fn export_h264<F>(
    project: &Project,
    output_path: &Path,
    width: u32,
    height: u32,
    fps: f64,
    bitrate_kbps: u32,
    container: ContainerFormat,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    let subtitle_samples = if project.export_profile.subtitle_mode == SubtitleMode::Soft {
        clip_subtitle_samples_to_range(collect_soft_subtitle_samples(project, output_path), range)
    } else {
        Vec::new()
    };
    let subtitle_track = if subtitle_samples.is_empty() {
        None
    } else {
        Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
    };

    let mut decode_cache = ExportDecodeCache::new(project.export_profile.hardware_acceleration);
    let first_decoded_video_pts_us = AtomicI64::new(-1);
    on_progress(1);
    let (audio_track, audio_encoded) = mix_and_encode_opus(project, range)?;
    on_progress(5);

    let effort = project.export_profile.encode_effort;
    let matrix = sniff_source_matrix(project);
    let mut encoder = if project.export_profile.hardware_acceleration {
        match HwEncodeSession::new(
            width,
            height,
            video_bitrate_bps(bitrate_kbps),
            fps as f32,
            "video/avc",
            matrix,
        ) {
            Ok(hw) => AnyEncoder::Hw(hw),
            Err(e) => {
                log::warn!("HW encoder failed, falling back to software: {e}");
                HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
                AnyEncoder::Sw(VideoEncodeSession::new(
                    width,
                    height,
                    bitrate_kbps,
                    fps as f32,
                    effort,
                )?)
            }
        }
    } else {
        AnyEncoder::Sw(VideoEncodeSession::new(
            width,
            height,
            bitrate_kbps,
            fps as f32,
            effort,
        )?)
    };

    let mut iter = frame_plan_iterator(project, width, height, fps, range);
    let total_frames = iter.total_frames() as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            width,
            height,
            project.export_profile.subtitle_mode,
        )
    });
    {
        let v = validate_frame_plan(&first_plan);
        if !v.is_empty() {
            log::warn!(
                "validate_frame_plan violations at {}: {:?}",
                first_plan.timestamp.as_micros(),
                v
            );
        }
    }

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let origin_us = pts_origin_us(range);
    let first_rgba =
        render_plan_to_rgba(&first_plan, &mut decode_cache, &first_decoded_video_pts_us)?;
    store_preview_frame(&first_rgba, width, height);
    let first_frame = RgbaFrame {
        width,
        height,
        data: first_rgba,
        pts_us: first_plan.timestamp.as_micros() - origin_us,
        color_info: Default::default(),
    };
    let mut staged: Vec<(u64, Vec<u8>, bool)> = Vec::new();
    let mut muxer: Option<Mp4Muxer<BufWriter<File>>> = None;
    let mut frame_index: u32 = 0;
    let emit = |encoded: EncodedVideoOutput,
                frame_index: u32,
                staged: &mut Vec<(u64, Vec<u8>, bool)>,
                muxer: &mut Option<Mp4Muxer<BufWriter<File>>>|
     -> Result<(), ExportError> {
        let (bytes, is_keyframe, pts_us) = match encoded {
            EncodedVideoOutput::Sample {
                bytes,
                is_keyframe,
                pts_us,
            } => (bytes, is_keyframe, pts_us),
            EncodedVideoOutput::Skipped => return Ok(()),
        };
        if bytes.is_empty() || !has_annexb_start_code(&bytes) {
            return Err(EncodeError::EmptyFrame { frame_index }.into());
        }
        let sample = (pts_us.max(0) as u64, bytes, is_keyframe);
        if muxer.is_none() {
            staged.push(sample);
            extract_sps_pps(&staged[0].1).ok_or(ExportError::MissingAvcConfig)?;
            let file = File::create(output_path)?;
            let writer = BufWriter::new(file);
            *muxer = Some(Mp4Muxer::new(
                writer,
                width,
                height,
                fps,
                &[],
                &[],
                container,
                audio_track,
                subtitle_track.clone(),
                VideoTrackCodecOut::H264,
                matrix,
            )?);
        } else {
            staged.push(sample);
        }
        for (pts, bytes, key) in staged.drain(..) {
            muxer
                .as_mut()
                .expect("muxer created above")
                .write_sample_at(pts, &bytes, key)?;
        }
        Ok(())
    };
    match encoder.encode_frame(&first_frame) {
        Err(EncodeError::BufferedFrame { .. }) => {}
        other => {
            emit(other?, frame_index, &mut staged, &mut muxer)?;
        }
    }
    frame_index += 1;

    let mut frame_count: u32 = 1;
    for plan in iter {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        {
            let v = validate_frame_plan(&plan);
            if !v.is_empty() {
                log::warn!(
                    "validate_frame_plan violations at {}: {:?}",
                    plan.timestamp.as_micros(),
                    v
                );
            }
        }

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache, &first_decoded_video_pts_us)?;
        store_preview_frame(&rgba, width, height);
        let frame = RgbaFrame {
            width,
            height,
            data: rgba,
            pts_us: plan.timestamp.as_micros() - origin_us,
            color_info: Default::default(),
        };
        match encoder.encode_frame(&frame) {
            Err(EncodeError::BufferedFrame { .. }) => {}
            other => {
                emit(other?, frame_index, &mut staged, &mut muxer)?;
            }
        }
        frame_index += 1;

        frame_count += 1;
        if total_frames > 0 {
            let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
            on_progress(pct);
        }
    }

    if let AnyEncoder::Sw(sw) = &mut encoder {
        for output in sw.finish() {
            emit(output, frame_index, &mut staged, &mut muxer)?;
        }
    }
    for output in encoder.finish_hw() {
        emit(output, frame_index, &mut staged, &mut muxer)?;
    }

    let Some(mut muxer) = muxer else {
        return Err(EncodeError::EmptyFrame { frame_index: 0 }.into());
    };
    debug_assert!(staged.is_empty(), "emit drains staged every call");

    on_progress(100_000);

    if let Some(oe) = audio_encoded {
        write_audio_packets(&mut muxer, &oe, 0)?;
    }

    write_soft_subtitle_samples(&mut muxer, &subtitle_samples)?;

    muxer.finish()?;

    Ok(())
}

/// H.264 video + Opus audio muxed into Matroska (`.mkv`).
///
/// Mirrors [`export_h264`] but targets [`MkvMuxer`]: ASS/SSA soft subtitles
/// keep styling (CodecPrivate + per-event Blocks), SRT maps to `S_TEXT/UTF8`.
fn export_h264_mkv<F>(
    project: &Project,
    output_path: &Path,
    width: u32,
    height: u32,
    fps: f64,
    bitrate_kbps: u32,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    let payload = if project.export_profile.subtitle_mode == SubtitleMode::Soft {
        let payload = collect_soft_subtitle_samples_mkv(project);
        SoftSubtitlePayload {
            samples: clip_subtitle_samples_to_range(payload.samples, range),
            track: payload.track,
        }
    } else {
        SoftSubtitlePayload {
            samples: Vec::new(),
            track: None,
        }
    };
    let subtitle_track = payload.track.clone();

    let mut decode_cache = ExportDecodeCache::new(project.export_profile.hardware_acceleration);
    let first_decoded_video_pts_us = AtomicI64::new(-1);
    on_progress(1);
    let (audio_track, audio_encoded) = mix_and_encode_opus(project, range)?;
    on_progress(5);

    let effort = project.export_profile.encode_effort;
    let matrix = sniff_source_matrix(project);
    let mut encoder = if project.export_profile.hardware_acceleration {
        match HwEncodeSession::new(
            width,
            height,
            video_bitrate_bps(bitrate_kbps),
            fps as f32,
            "video/avc",
            matrix,
        ) {
            Ok(hw) => AnyEncoder::Hw(hw),
            Err(e) => {
                log::warn!("HW encoder failed, falling back to software: {e}");
                HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
                AnyEncoder::Sw(VideoEncodeSession::new(
                    width,
                    height,
                    bitrate_kbps,
                    fps as f32,
                    effort,
                )?)
            }
        }
    } else {
        AnyEncoder::Sw(VideoEncodeSession::new(
            width,
            height,
            bitrate_kbps,
            fps as f32,
            effort,
        )?)
    };

    let mut iter = frame_plan_iterator(project, width, height, fps, range);
    let total_frames = iter.total_frames() as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            width,
            height,
            project.export_profile.subtitle_mode,
        )
    });

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let origin_us = pts_origin_us(range);
    let first_rgba =
        render_plan_to_rgba(&first_plan, &mut decode_cache, &first_decoded_video_pts_us)?;
    store_preview_frame(&first_rgba, width, height);
    let first_frame = RgbaFrame {
        width,
        height,
        data: first_rgba,
        pts_us: first_plan.timestamp.as_micros() - origin_us,
        color_info: Default::default(),
    };
    let mut staged: Vec<(u64, Vec<u8>, bool)> = Vec::new();
    let mut muxer: Option<MkvMuxer<BufWriter<File>>> = None;
    let mut frame_index: u32 = 0;
    let emit = |encoded: EncodedVideoOutput,
                frame_index: u32,
                staged: &mut Vec<(u64, Vec<u8>, bool)>,
                muxer: &mut Option<MkvMuxer<BufWriter<File>>>|
     -> Result<(), ExportError> {
        let (bytes, is_keyframe, pts_us) = match encoded {
            EncodedVideoOutput::Sample {
                bytes,
                is_keyframe,
                pts_us,
            } => (bytes, is_keyframe, pts_us),
            EncodedVideoOutput::Skipped => return Ok(()),
        };
        if bytes.is_empty() || !has_annexb_start_code(&bytes) {
            return Err(EncodeError::EmptyFrame { frame_index }.into());
        }
        let sample = (pts_us.max(0) as u64, bytes, is_keyframe);
        if muxer.is_none() {
            staged.push(sample);
            extract_sps_pps(&staged[0].1).ok_or(ExportError::MissingAvcConfig)?;
            let file = File::create(output_path)?;
            let writer = BufWriter::new(file);
            *muxer = Some(MkvMuxer::new(
                writer,
                width,
                height,
                fps,
                true,
                audio_track,
                subtitle_track.clone(),
                VideoTrackCodecOut::H264,
                matrix,
            )?);
        } else {
            staged.push(sample);
        }
        for (pts, bytes, key) in staged.drain(..) {
            muxer
                .as_mut()
                .expect("muxer created above")
                .write_sample_at(pts, &bytes, key)?;
        }
        Ok(())
    };
    match encoder.encode_frame(&first_frame) {
        Err(EncodeError::BufferedFrame { .. }) => {}
        other => {
            emit(other?, frame_index, &mut staged, &mut muxer)?;
        }
    }
    frame_index += 1;

    let mut frame_count: u32 = 1;
    for plan in iter {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let rgba = render_plan_to_rgba(&plan, &mut decode_cache, &first_decoded_video_pts_us)?;
        store_preview_frame(&rgba, width, height);
        let frame = RgbaFrame {
            width,
            height,
            data: rgba,
            pts_us: plan.timestamp.as_micros() - origin_us,
            color_info: Default::default(),
        };
        match encoder.encode_frame(&frame) {
            Err(EncodeError::BufferedFrame { .. }) => {}
            other => {
                emit(other?, frame_index, &mut staged, &mut muxer)?;
            }
        }
        frame_index += 1;

        frame_count += 1;
        if total_frames > 0 {
            let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
            on_progress(pct);
        }
    }

    if let AnyEncoder::Sw(sw) = &mut encoder {
        for output in sw.finish() {
            emit(output, frame_index, &mut staged, &mut muxer)?;
        }
    }
    for output in encoder.finish_hw() {
        emit(output, frame_index, &mut staged, &mut muxer)?;
    }

    let Some(muxer) = muxer else {
        return Err(EncodeError::EmptyFrame { frame_index: 0 }.into());
    };
    debug_assert!(staged.is_empty(), "emit drains staged every call");

    on_progress(100_000);

    let mut muxer = muxer;
    if let Some(oe) = audio_encoded {
        write_audio_packets_mkv(&mut muxer, &oe)?;
    }

    write_soft_subtitle_samples_mkv(&mut muxer, &payload.samples)?;

    muxer.finish()?;

    Ok(())
}

fn export_gif<F>(
    project: &Project,
    output_path: &Path,
    width: u32,
    height: u32,
    fps: f64,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    let (width, height) = gif_dimensions(width, height);
    let fps = gif_frame_rate(fps);

    let iter = frame_plan_iterator(project, width, height, fps, range);
    let total_frames = iter.total_frames();
    if total_frames == 0 {
        return Err(ExportError::EmptyRange);
    }

    let mut decode_cache = ExportDecodeCache::new(project.export_profile.hardware_acceleration);
    let first_decoded_video_pts_us = AtomicI64::new(-1);

    let file = File::create(output_path)?;
    let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), GIF_QUANTIZE_SPEED);
    encoder.set_repeat(Repeat::Infinite)?;

    on_progress(1);

    let frame_ms = 1_000.0 / fps;
    let mut emitted_cs: u64 = 0;
    let mut frame_count: u64 = 0;

    for (index, plan) in iter.enumerate() {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        let violations = validate_frame_plan(&plan);
        if !violations.is_empty() {
            log::warn!(
                "validate_frame_plan violations at {}: {:?}",
                plan.timestamp.as_micros(),
                violations
            );
        }

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache, &first_decoded_video_pts_us)?;
        store_preview_frame(&rgba, width, height);

        let target_cs = (((index + 1) as f64 * frame_ms / 10.0).round() as u64).max(2);
        let delay_cs = target_cs.saturating_sub(emitted_cs).max(2);
        emitted_cs += delay_cs;
        let delay_ms = delay_cs.saturating_mul(10).min(u64::from(u32::MAX)) as u32;

        let buffer = RgbaImage::from_raw(width, height, rgba)
            .ok_or_else(|| ExportError::Internal("GIF frame buffer size mismatch".to_string()))?;
        let frame = Frame::from_parts(buffer, 0, 0, Delay::from_numer_denom_ms(delay_ms, 1));
        encoder.encode_frame(frame)?;

        frame_count += 1;
        on_progress((frame_count * 100_000 / total_frames) as u32);
    }

    drop(encoder);
    on_progress(100_000);
    Ok(())
}

fn render_plan_to_rgba(
    plan: &RenderPlan,
    decode_cache: &mut ExportDecodeCache,
    first_decoded_video_pts_us: &AtomicI64,
) -> Result<Vec<u8>, ExportError> {
    let mut rgba = render_node(
        &plan.root,
        plan.width as usize,
        plan.height as usize,
        decode_cache,
        first_decoded_video_pts_us,
    )?;
    flatten_on_black(&mut rgba);
    Ok(rgba)
}

fn render_node(
    node: &RenderNode,
    width: usize,
    height: usize,
    decode_cache: &mut ExportDecodeCache,
    first_decoded_video_pts_us: &AtomicI64,
) -> Result<Vec<u8>, ExportError> {
    match node {
        RenderNode::VideoFrame {
            clip_id,
            source_path,
            source_pts,
            filters,
            opacity,
            blend_mode: _,
        } => {
            let frame = decode_cache.extract_frame(
                *clip_id,
                Path::new(source_path),
                source_pts.as_micros().max(0),
            )?;
            if first_decoded_video_pts_us.load(Ordering::Relaxed) < 0 {
                let _ = first_decoded_video_pts_us.compare_exchange(
                    -1,
                    frame.pts_us,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
            let mut fitted = fit_rgba_into_canvas_with_background(
                &frame.data,
                frame.width as usize,
                frame.height as usize,
                width,
                height,
                canvas_background_spec(filters),
            );
            apply_video_filters(
                &mut fitted,
                width,
                height,
                filters,
                source_pts.as_micros().max(0),
            );
            filters::scale_alpha(&mut fitted, *opacity);
            Ok(fitted)
        }

        RenderNode::Text { overlay, opacity } => {
            let font_path = if !overlay.style.font_family.is_empty()
                && overlay.style.font_family != "sans-serif"
                && Path::new(&overlay.style.font_family).exists()
            {
                Some(overlay.style.font_family.as_str())
            } else {
                None
            };
            let mut img = render_text_overlay(overlay, width, height, font_path);
            filters::scale_alpha(&mut img, *opacity);
            Ok(img)
        }

        RenderNode::Shape { style, opacity } => {
            let mut img = render_shape_overlay(style, width, height);
            filters::scale_alpha(&mut img, *opacity);
            Ok(img)
        }

        RenderNode::Subtitle {
            source_path,
            source_pts,
            opacity,
            font_path,
        } => {
            if !Path::new(source_path).exists() {
                return Ok(transparent_rgba(width, height));
            }

            let ext = Path::new(source_path)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());

            match ext.as_deref() {
                Some("ass" | "ssa") => {
                    let time_cs = source_pts.as_micros() / 10_000;
                    match decode_cache.get_subtitle_renderer(
                        source_path,
                        width as u32,
                        height as u32,
                        font_path.as_deref(),
                    ) {
                        Ok(renderer) => match renderer.render_frame(time_cs) {
                            Ok(frame) => {
                                let mut img = frame.into_buffer();
                                if img.len() == width * height * 4 {
                                    filters::scale_alpha(&mut img, *opacity);
                                    return Ok(img);
                                }
                            }
                            Err(e) => {
                                log::warn!("Subtitle render error: {}", e);
                            }
                        },
                        Err(e) => {
                            log::warn!("Subtitle renderer init error: {}", e);
                        }
                    }
                }
                _ => {
                    if let Some(text) =
                        crate::export_shared::subtitle_text_at(source_path, source_pts.as_micros())
                    {
                        let subtitle_style = TextStyle {
                            font_family: "sans-serif".to_string(),
                            font_size: ((height as f32) * 0.045).clamp(22.0, 56.0),
                            position_x: 0.5,
                            position_y: 0.90,
                            alignment: TextAlignment::Center,
                            color: "FFFFFFFF".to_string(),
                            outline_color: Some("FF000000".to_string()),
                            outline_width: 2.0,
                            shadow: true,
                            bold: false,
                            italic: false,
                            background_color: None,
                            ..TextStyle::default()
                        };
                        let overlay = TextOverlay {
                            text,
                            style: subtitle_style,
                        };
                        let fp = font_path.as_deref();
                        let mut img =
                            crate::export_shared::render_text_overlay(&overlay, width, height, fp);
                        filters::scale_alpha(&mut img, *opacity);
                        return Ok(img);
                    }
                }
            }

            Ok(transparent_rgba(width, height))
        }

        RenderNode::Stack(children) => {
            let mut canvas = transparent_rgba(width, height);
            for child in children {
                let layer = render_node(
                    child,
                    width,
                    height,
                    decode_cache,
                    first_decoded_video_pts_us,
                )?;
                let bm = miniter_render_plan::render_graph::node_blend_mode(child);
                if bm == BlendMode::Normal {
                    alpha_over(&mut canvas, &layer);
                } else {
                    blend_over(&mut canvas, &layer, bm);
                }
            }
            Ok(canvas)
        }

        RenderNode::TransitionBlend {
            bottom,
            top,
            kind,
            progress,
        } => {
            let eased = ease_in_out(*progress);
            let bottom_img = render_node(
                bottom,
                width,
                height,
                decode_cache,
                first_decoded_video_pts_us,
            )?;
            let top_img =
                render_node(top, width, height, decode_cache, first_decoded_video_pts_us)?;

            match kind {
                miniter_domain::transition::TransitionKind::CrossFade
                | miniter_domain::transition::TransitionKind::Dissolve => {
                    let (bottom_a, top_a) = opacity_pair(*kind, eased);
                    let mut canvas = bottom_img;
                    filters::scale_alpha(&mut canvas, bottom_a);
                    let mut top_layer = top_img;
                    filters::scale_alpha(&mut top_layer, top_a);
                    alpha_over(&mut canvas, &top_layer);
                    Ok(canvas)
                }
                miniter_domain::transition::TransitionKind::FadeThroughBlack => {
                    if eased < 0.5 {
                        let mut canvas = bottom_img;
                        let mut shade = opaque_black(width, height);
                        filters::scale_alpha(&mut shade, 2.0 * eased);
                        alpha_over(&mut canvas, &shade);
                        Ok(canvas)
                    } else {
                        let mut canvas = opaque_black(width, height);
                        let mut top_layer = top_img;
                        filters::scale_alpha(&mut top_layer, 2.0 * eased - 1.0);
                        alpha_over(&mut canvas, &top_layer);
                        Ok(canvas)
                    }
                }
                miniter_domain::transition::TransitionKind::SlideLeft
                | miniter_domain::transition::TransitionKind::SlideRight => {
                    let mut canvas = bottom_img;
                    let dx = (slide_offset(*kind, eased) * width as f32).round() as i32;
                    alpha_over_with_offset(
                        &mut canvas,
                        &top_img,
                        width,
                        height,
                        width,
                        height,
                        dx,
                        0,
                    );
                    Ok(canvas)
                }
                miniter_domain::transition::TransitionKind::SlideUp
                | miniter_domain::transition::TransitionKind::SlideDown => {
                    let mut canvas = bottom_img;
                    let dy = (slide_offset_y(*kind, eased) * height as f32).round() as i32;
                    alpha_over_with_offset(
                        &mut canvas,
                        &top_img,
                        width,
                        height,
                        width,
                        height,
                        0,
                        dy,
                    );
                    Ok(canvas)
                }
                miniter_domain::transition::TransitionKind::ZoomIn
                | miniter_domain::transition::TransitionKind::ZoomOut => {
                    let (bottom_scale, top_scale) = transition_scales(*kind, eased);
                    let (bottom_a, top_a) = opacity_pair(*kind, eased);
                    let mut canvas = if bottom_scale != 1.0 {
                        transform_rgba(&bottom_img, width, height, bottom_scale, bottom_scale, 0.0, 0.0, 0.0)
                    } else {
                        bottom_img
                    };
                    filters::scale_alpha(&mut canvas, bottom_a);
                    let mut top_layer = if top_scale != 1.0 {
                        transform_rgba(&top_img, width, height, top_scale, top_scale, 0.0, 0.0, 0.0)
                    } else {
                        top_img
                    };
                    filters::scale_alpha(&mut top_layer, top_a);
                    alpha_over(&mut canvas, &top_layer);
                    Ok(canvas)
                }
                miniter_domain::transition::TransitionKind::WipeFromLeft
                | miniter_domain::transition::TransitionKind::WipeFromRight
                | miniter_domain::transition::TransitionKind::WipeFromTop
                | miniter_domain::transition::TransitionKind::WipeFromBottom
                | miniter_domain::transition::TransitionKind::IrisOpen => {
                    let mut canvas = bottom_img;
                    alpha_over_wipe(&mut canvas, &top_img, width, height, *kind, eased);
                    Ok(canvas)
                }
                _ => Ok(bottom_img),
            }
        }

        RenderNode::Masked { source, masks } => {
            let mut pixels = render_node(
                source,
                width,
                height,
                decode_cache,
                first_decoded_video_pts_us,
            )?;
            apply_masks_to_frame(&mut pixels, width as u32, height as u32, masks);
            Ok(pixels)
        }

        RenderNode::Adjustment {
            source,
            filters,
            masks,
        } => {
            let mut base =
                render_node(source, width, height, decode_cache, first_decoded_video_pts_us)?;
            let mut effect = base.clone();
            apply_video_filters(
                &mut effect,
                width,
                height,
                filters,
                node_source_pts_us(source),
            );
            if !masks.is_empty() {
                apply_masks_to_frame(&mut effect, width as u32, height as u32, masks);
            }
            alpha_over(&mut base, &effect);
            Ok(base)
        }
    }
}

fn node_source_pts_us(node: &RenderNode) -> i64 {
    match node {
        RenderNode::VideoFrame { source_pts, .. } => source_pts.as_micros().max(0),
        RenderNode::Masked { source, .. } => node_source_pts_us(source),
        RenderNode::Adjustment { source, .. } => node_source_pts_us(source),
        _ => 0,
    }
}

fn export_av1<F>(
    project: &Project,
    output_path: &Path,
    width: u32,
    height: u32,
    fps: f64,
    bitrate_kbps: u32,
    container: Av1Container,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    let (subtitle_samples, subtitle_track) = match container {
        Av1Container::Mkv | Av1Container::WebM => {
            // WebM rejects subtitles at finalize; skip collection so the
            // track stays unconfigured instead of erroring late.
            if container == Av1Container::Mkv
                && project.export_profile.subtitle_mode == SubtitleMode::Soft
            {
                let payload = collect_soft_subtitle_samples_mkv(project);
                (
                    clip_subtitle_samples_to_range(payload.samples, range),
                    payload.track,
                )
            } else {
                (Vec::new(), None)
            }
        }
        _ => {
            if project.export_profile.subtitle_mode == SubtitleMode::Soft {
                let samples =
                    clip_subtitle_samples_to_range(collect_soft_subtitle_samples(project, output_path), range);
                let track = if samples.is_empty() {
                    None
                } else {
                    Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
                };
                (samples, track)
            } else {
                (Vec::new(), None)
            }
        }
    };

    let mut decode_cache = ExportDecodeCache::new(project.export_profile.hardware_acceleration);
    let first_decoded_video_pts_us = AtomicI64::new(-1);
    on_progress(1);

    // WebM was excluded from the audio path, so an AV1/WebM export came out
    // silent even when the project had audio. Opus in WebM is standard, so it
    // goes through the same mixer as MP4 and MKV.
    let (audio_track, audio_encoded) = match container {
        Av1Container::Ivf => (None, None),
        Av1Container::Mp4 | Av1Container::Mkv | Av1Container::WebM => {
            let (audio_track, audio_encoded) = mix_and_encode_opus(project, range)?;
            (audio_track, audio_encoded)
        }
    };

    let matrix = sniff_source_matrix(project);

    if project.export_profile.hardware_acceleration {
        // AV1 export always uses the software encoder in this build, so a
        // hardware request is always a fallback.
        log::warn!(
            "AV1 export uses the software encoder; hardware AV1 encoding is not implemented"
        );
        HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
    }

    on_progress(5);

    let (fps_num, fps_den) = fps_to_rational(fps);
    let speed_preset = project.export_profile.encode_effort;
    let mut encoder =
        Av1EncodeSession::new(width, height, fps, bitrate_kbps, matrix, speed_preset)?;

    let mut ivf_file: Option<File> = None;
    let mut mp4_muxer: Option<Mp4Muxer<BufWriter<File>>> = None;
    let mut mkv_muxer: Option<MkvMuxer<BufWriter<File>>> = None;

    match container {
        Av1Container::Ivf => {
            let mut file = File::create(output_path)?;
            ivf::write_ivf_header(
                &mut file,
                width as usize,
                height as usize,
                fps_num as usize,
                fps_den as usize,
            );
            ivf_file = Some(file);
        }
        Av1Container::Mp4 => {
            let file = File::create(output_path)?;
            let writer = BufWriter::new(file);
            mp4_muxer = Some(Mp4Muxer::new(
                writer,
                width,
                height,
                fps,
                &[],
                &[],
                ContainerFormat::Mp4,
                audio_track,
                subtitle_track.clone(),
                VideoTrackCodecOut::Av1,
                matrix,
            )?);
        }
        Av1Container::Mkv | Av1Container::WebM => {
            let file = File::create(output_path)?;
            let writer = BufWriter::new(file);
            mkv_muxer = Some(MkvMuxer::new(
                writer,
                width,
                height,
                fps,
                container == Av1Container::Mkv,
                audio_track,
                subtitle_track.clone(),
                VideoTrackCodecOut::Av1,
                matrix,
            )?);
        }
    }

    let mut iter = frame_plan_iterator(project, width, height, fps, range);
    let total_frames = iter.total_frames() as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            width,
            height,
            project.export_profile.subtitle_mode,
        )
    });

    let origin_us = pts_origin_us(range);
    let mut frame_count: u32 = 0;
    let mut ivf_packet_count: u32 = 0;
    let mut seen_first_keyframe = false;
    for plan in std::iter::once(first_plan).chain(iter) {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache, &first_decoded_video_pts_us)?;
        store_preview_frame(&rgba, width, height);
        let frame = RgbaFrame {
            width,
            height,
            data: rgba,
            pts_us: plan.timestamp.as_micros() - origin_us,
            color_info: Default::default(),
        };

        let packets = encoder.encode_frame(&frame)?;

        match container {
            Av1Container::Ivf => {
                let file = ivf_file.as_mut().ok_or_else(|| {
                    ExportError::Internal("IVF writer missing for AV1 IVF export".into())
                })?;
                for packet in packets {
                    let pts_tbn = pts_us_to_timebase(packet.pts, fps_num, fps_den);
                    ivf::write_ivf_frame(file, pts_tbn, &packet.data);
                    ivf_packet_count = ivf_packet_count.saturating_add(1);
                }
            }
            Av1Container::Mp4 => {
                let muxer = mp4_muxer.as_mut().ok_or_else(|| {
                    ExportError::Internal("MP4 muxer missing for AV1 MP4 export".into())
                })?;
                write_av1_packets_to_mux_gated(muxer, &packets, &mut seen_first_keyframe)?;
            }
            Av1Container::Mkv | Av1Container::WebM => {
                let muxer = mkv_muxer.as_mut().ok_or_else(|| {
                    ExportError::Internal("MKV muxer missing for AV1 MKV/WebM export".into())
                })?;
                write_av1_packets_to_mux_mkv_gated(muxer, &packets, &mut seen_first_keyframe)?;
            }
        }

        frame_count = frame_count.saturating_add(1);
        if total_frames > 0 {
            let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
            on_progress(pct);
        }
    }

    let finish_packets = encoder.finish()?;

    match container {
        Av1Container::Ivf => {
            let file = ivf_file.as_mut().ok_or_else(|| {
                ExportError::Internal("IVF writer missing for AV1 IVF export".into())
            })?;

            for packet in finish_packets {
                let pts_tbn = pts_us_to_timebase(packet.pts, fps_num, fps_den);
                ivf::write_ivf_frame(file, pts_tbn, &packet.data);
                ivf_packet_count = ivf_packet_count.saturating_add(1);
            }

            use std::io::{Seek, SeekFrom, Write};
            file.seek(SeekFrom::Start(24))?;
            file.write_all(&ivf_packet_count.to_le_bytes())?;
            file.seek(SeekFrom::End(0))?;
        }
        Av1Container::Mp4 => {
            let muxer = mp4_muxer.as_mut().ok_or_else(|| {
                ExportError::Internal("MP4 muxer missing for AV1 MP4 export".into())
            })?;
            write_av1_packets_to_mux_gated(muxer, &finish_packets, &mut seen_first_keyframe)?;

            if let Some(oe) = audio_encoded {
                write_audio_packets(muxer, &oe, 0)?;
            }

            write_soft_subtitle_samples(muxer, &subtitle_samples)?;

            muxer.finish()?;
        }
        Av1Container::Mkv | Av1Container::WebM => {
            let mut muxer = mkv_muxer.ok_or_else(|| {
                ExportError::Internal("MKV muxer missing for AV1 MKV/WebM export".into())
            })?;
            write_av1_packets_to_mux_mkv_gated(
                &mut muxer,
                &finish_packets,
                &mut seen_first_keyframe,
            )?;

            if let Some(oe) = audio_encoded {
                write_audio_packets_mkv(&mut muxer, &oe)?;
            }

            write_soft_subtitle_samples_mkv(&mut muxer, &subtitle_samples)?;

            muxer.finish()?;
        }
    }

    on_progress(100_000);
    Ok(())
}

fn write_av1_packets_to_mux<W: std::io::Write>(
    muxer: &mut Mp4Muxer<W>,
    packets: &[Av1Packet],
) -> Result<usize, ExportError> {
    write_av1_packets_to_mux_gated(muxer, packets, &mut true)
}

fn write_av1_packets_to_mux_gated<W: std::io::Write>(
    muxer: &mut Mp4Muxer<W>,
    packets: &[Av1Packet],
    seen_first_keyframe: &mut bool,
) -> Result<usize, ExportError> {
    let mut written = 0usize;
    for packet in packets {
        let sample_data = strip_leading_temporal_delimiters(&packet.data);
        if sample_data.is_empty() {
            continue;
        }
        if !*seen_first_keyframe {
            if !packet.is_keyframe {
                continue;
            }
            *seen_first_keyframe = true;
        }
        muxer.write_sample_with_dts_at(
            packet.pts,
            packet.dts_us,
            sample_data,
            packet.is_keyframe,
        )?;
        written += 1;
    }
    Ok(written)
}

/// Matroska twin of [`write_av1_packets_to_mux_gated`]: same first-keyframe
/// gate and decode-order DTS feed, writing into an [`MkvMuxer`].
fn write_av1_packets_to_mux_mkv_gated<W: std::io::Write>(
    muxer: &mut MkvMuxer<W>,
    packets: &[Av1Packet],
    seen_first_keyframe: &mut bool,
) -> Result<usize, ExportError> {
    let mut written = 0usize;
    for packet in packets {
        let sample_data = strip_leading_temporal_delimiters(&packet.data);
        if sample_data.is_empty() {
            continue;
        }
        if !*seen_first_keyframe {
            if !packet.is_keyframe {
                continue;
            }
            *seen_first_keyframe = true;
        }
        muxer.write_sample_with_dts_at(
            packet.pts,
            packet.dts_us,
            sample_data,
            packet.is_keyframe,
        )?;
        written += 1;
    }
    Ok(written)
}
fn export_opus_ogg<F>(
    project: &Project,
    output_path: &Path,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

    on_progress(1);
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_audio_in_range(mix_project_audio(project, config)?, range);
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Err(if range.is_some() {
            ExportError::NoAudioInRange
        } else {
            ExportError::UnsupportedFormat
        });
    }
    on_progress(10);

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let bitrate_bps = normalize_audio_bitrate_kbps(project.export_profile.audio_bitrate_kbps)
        .saturating_mul(1000);
    let encoded = encode_opus(&mixed, bitrate_bps)?;
    on_progress(50);

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let file = File::create(output_path)?;
    let writer = BufWriter::new(file);
    let mut muxer = MuxerBuilder::new(writer)
        .audio(MuxAudioCodec::Opus, 48_000, encoded.channels)
        .with_opus_preskip(encoded.preskip_48k)
        .build_ogg()
        .map_err(MuxError::from)?;
    for packet in &encoded.packets {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        muxer
            .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
            .map_err(MuxError::from)?;
    }
    muxer.finish().map_err(MuxError::from)?;

    on_progress(100_000);
    Ok(())
}

fn encode_opus(
    mixed: &MixedAudio,
    bitrate_bps: u32,
) -> Result<crate::export_shared::EncodedOpus, OpusEncodeError> {
    crate::export_shared::encode_opus(mixed, bitrate_bps).map_err(OpusEncodeError::Encoder)
}

fn export_flac<F>(
    project: &Project,
    output_path: &Path,
    range: Option<TimeRange>,
    is_cancelled: &F,
    on_progress: &dyn Fn(u32),
) -> Result<(), ExportError>
where
    F: Fn() -> bool,
{
    use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

    on_progress(1);
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_audio_in_range(mix_project_audio(project, config)?, range);
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Err(if range.is_some() {
            ExportError::NoAudioInRange
        } else {
            ExportError::UnsupportedFormat
        });
    }
    on_progress(10);

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let encoded = encode_flac(&mixed).map_err(OpusEncodeError::Encoder)?;
    on_progress(50);

    if is_cancelled() {
        return Err(ExportError::Cancelled);
    }

    let file = File::create(output_path)?;
    let writer = BufWriter::new(file);
    let mut muxer = MuxerBuilder::new(writer)
        .audio(MuxAudioCodec::Flac, encoded.sample_rate, encoded.channels)
        .with_flac_streaminfo(encoded.streaminfo.to_vec())
        .build_flac()
        .map_err(MuxError::from)?;
    for packet in &encoded.packets {
        if is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        muxer
            .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
            .map_err(MuxError::from)?;
    }
    muxer.finish().map_err(MuxError::from)?;

    on_progress(100_000);
    Ok(())
}

/// Render a single frame from a timeline at the given timestamp.
///
/// Uses the native Rust decoder pipeline (videoson/symphonia) for frame extraction,
/// then applies transitions, filters, and compositing via the render graph.
/// Returns RGBA pixel data at the requested resolution.
///
/// This is the same rendering path used during export, exposed for preview purposes.
/// Each call creates a fresh [`ExportDecodeCache`], so sequential calls to nearby
/// timestamps on the same timeline will re-open and re-seek source files. For better
/// performance across many frames, use the export pipeline directly.
pub fn render_single_frame(
    timeline: &miniter_domain::Timeline,
    timestamp: Timestamp,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, ExportError> {
    let mut decode_cache = ExportDecodeCache::new(false);
    let plan = plan_frame(timeline, timestamp, width, height, SubtitleMode::Soft);
    render_node(
        &plan.root,
        width as usize,
        height as usize,
        &mut decode_cache,
        &AtomicI64::new(-1),
    )
}

/// Like `render_single_frame` but accepts a pre-existing decode cache so
/// sequential frames reuse open decoder sessions instead of re-opening the
/// source file and decoding from the beginning each time.
pub fn render_single_frame_cached(
    timeline: &miniter_domain::Timeline,
    timestamp: Timestamp,
    width: u32,
    height: u32,
    decode_cache: &mut ExportDecodeCache,
) -> Result<Vec<u8>, ExportError> {
    render_single_frame_cached_scaled(timeline, timestamp, width, height, decode_cache, 1.0)
}

/// As `render_single_frame_cached`, scaling text overlay font sizes by
/// `text_scale` (target_height / export_height) so text keeps its export
/// relative size in a preview bitmap that differs from the export size.
pub fn render_single_frame_cached_scaled(
    timeline: &miniter_domain::Timeline,
    timestamp: Timestamp,
    width: u32,
    height: u32,
    decode_cache: &mut ExportDecodeCache,
    text_scale: f32,
) -> Result<Vec<u8>, ExportError> {
    let mut plan = plan_frame(timeline, timestamp, width, height, SubtitleMode::Soft);
    if text_scale != 1.0 {
        miniter_render_plan::preview::scale_text_styles(&mut plan.root, text_scale);
    }
    render_node(
        &plan.root,
        width as usize,
        height as usize,
        decode_cache,
        &AtomicI64::new(-1),
    )
}

struct PreviewDecodeCache {
    sources_key: u64,
    hardware_acceleration: bool,
    decode_cache: ExportDecodeCache,
}

std::thread_local! {
    static PREVIEW_DECODE_CACHE: std::cell::RefCell<Option<PreviewDecodeCache>> =
        const { std::cell::RefCell::new(None) };
}

fn preview_sources_key(root: &RenderNode) -> u64 {
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }

    fn walk(node: &RenderNode, hash: &mut u64) {
        match node {
            RenderNode::VideoFrame {
                clip_id,
                source_path,
                ..
            } => {
                mix(hash, clip_id.0.as_bytes());
                mix(hash, source_path.as_bytes());
            }
            RenderNode::Shape { style, .. } => mix(hash, format!("{style:?}").as_bytes()),
            RenderNode::Subtitle { source_path, .. } => mix(hash, source_path.as_bytes()),
            RenderNode::Stack(children) => {
                for child in children {
                    walk(child, hash);
                }
            }
            RenderNode::TransitionBlend { bottom, top, .. } => {
                walk(bottom, hash);
                walk(top, hash);
            }
            RenderNode::Masked { source, .. } | RenderNode::Adjustment { source, .. } => {
                walk(source, hash)
            }
            _ => {}
        }
    }

    let mut hash = 0xCBF2_9CE4_8422_2325;
    walk(root, &mut hash);
    hash
}

pub fn render_preview_frame(
    project: &miniter_domain::Project,
    timestamp: Timestamp,
    width: u32,
    height: u32,
    subtitle_mode: SubtitleMode,
    hardware_acceleration: bool,
    ignore_crop_clip_id: Option<&str>,
) -> Result<Vec<u8>, ExportError> {
    if width == 0 || height == 0 {
        return Err(ExportError::Internal(
            "preview frame size cannot be zero".to_string(),
        ));
    }

    let mut plan = plan_frame(&project.timeline, timestamp, width, height, subtitle_mode);
    let export_height = resolved_export_height(project);
    if export_height > 0 {
        let text_scale = height as f32 / export_height as f32;
        miniter_render_plan::preview::scale_text_styles(&mut plan.root, text_scale);
    }
    if let Some(clip_id) = ignore_crop_clip_id {
        miniter_render_plan::preview::strip_crop(&mut plan.root, clip_id);
    }
    miniter_render_plan::preview::rewrite_video_sources(&mut plan.root, &mut |path: &str| {
        let proxy = crate::proxy::playback_source_for(Path::new(path));
        (proxy.as_path() != Path::new(path)).then(|| proxy.to_string_lossy().into_owned())
    });

    let sources_key = preview_sources_key(&plan.root);
    PREVIEW_DECODE_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let replace = match slot.as_ref() {
            Some(state) => state.hardware_acceleration != hardware_acceleration,
            None => true,
        };
        if replace {
            *slot = Some(PreviewDecodeCache {
                sources_key,
                hardware_acceleration,
                decode_cache: ExportDecodeCache::new(hardware_acceleration),
            });
        }
        let state = slot.as_mut().ok_or_else(|| {
            ExportError::Internal("preview decode cache missing after install".to_string())
        })?;
        if !replace {
            // Keep decoders for clips still in the plan at the same path:
            // replacing the whole cache on every source-set change made
            // each clip boundary re-decode from cold (seconds at 2400p),
            // freezing the preview frame across the boundary.
            state.sources_key = sources_key;
            state.decode_cache.prune_to_plan(&plan.root);
        }
        render_node(
            &plan.root,
            width as usize,
            height as usize,
            &mut state.decode_cache,
            &AtomicI64::new(-1),
        )
    })
}

#[derive(Debug, thiserror::Error)]
pub enum OpusEncodeError {
    #[error("Unsupported sample rate: {0}")]
    UnsupportedSampleRate(u32),
    #[error("Unsupported channel count: {0}")]
    UnsupportedChannels(u16),
    #[error("Opus encoder error: {0}")]
    Encoder(String),
}
