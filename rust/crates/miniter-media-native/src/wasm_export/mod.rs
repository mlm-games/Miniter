use std::collections::HashMap;
use std::io::{Cursor, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) static WASM_EXPORT_PREVIEW: OnceLock<Mutex<Option<(u32, u32, Vec<u8>)>>> =
    OnceLock::new();

fn wasm_preview_store() -> &'static Mutex<Option<(u32, u32, Vec<u8>)>> {
    WASM_EXPORT_PREVIEW.get_or_init(|| Mutex::new(None))
}

pub fn take_wasm_export_preview() -> Option<(u32, u32, Vec<u8>)> {
    wasm_preview_store().lock().ok()?.take()
}

/// Non-destructive read; see `export::peek_export_preview`.
pub fn peek_wasm_export_preview() -> Option<(u32, u32, Vec<u8>)> {
    wasm_preview_store().lock().ok()?.clone()
}

pub fn clear_wasm_export_preview() {
    if let Ok(mut preview) = wasm_preview_store().lock() {
        *preview = None;
    }
}

pub mod encoder;

use crate::decoder::{DecodeError, VideoDecodeSession};
use crate::encoder::{EncodeError, EncodedVideoOutput, VideoEncodeSession};
use crate::encoder_av1::{Av1EncodeSession, Av1Packet};
use crate::encoder_hw::HwEncodeSession;
use crate::export_shared::*;
use crate::filters;
use crate::frame::{MatrixCoeffs, RgbaFrame};
use crate::image_cache::ImageCache;
use crate::mux::{
    ContainerFormat, MkvMuxer, Mp4Muxer, SubtitleTrackCodecOut, SubtitleTrackConfigOut,
    VideoTrackCodecOut, extract_sps_pps,
};
use crate::wasm_export::encoder::{EncodedPacket, EncoderBackend, create_encoder_backend};
use miniter_audio::mix::mix_project_audio_with_source_map;
use miniter_domain::clip::{ClipId, ClipKind, VideoClip};
use miniter_domain::ease_in_out;
use miniter_domain::export::{ExportFormat, SubtitleMode};
use miniter_domain::mask::BlendMode;
use miniter_domain::project::Project;
use miniter_domain::text_overlay::{TextAlignment, TextOverlay, TextStyle};
use miniter_domain::time::Timestamp;
use miniter_domain::track::TrackKind;
use miniter_render_plan::compositor::FramePlanIterator;
use miniter_render_plan::render_graph::{RenderNode, RenderPlan, plan_frame};
use miniter_render_plan::transition_blend::{
    opacity_pair, slide_offset, slide_offset_y, transition_scales,
};
use miniter_render_plan::validate::validate_frame_plan;

use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};

fn store_wasm_preview_frame(rgba: &[u8], width: u32, height: u32) {
    let preview = if let Some(down) = downscale_rgba_for_preview(rgba, width, height) {
        down
    } else {
        (width, height, rgba.to_vec())
    };
    if let Ok(mut store) = wasm_preview_store().lock() {
        *store = Some(preview);
    }
}

fn image_format_from_path(path: &str) -> image::ImageFormat {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .and_then(image::ImageFormat::from_extension)
        .unwrap_or(image::ImageFormat::Png)
}

fn load_image_from_bytes(bytes: &[u8], fmt: image::ImageFormat) -> Result<RgbaFrame, String> {
    let img = image::load_from_memory_with_format(bytes, fmt).map_err(|e| e.to_string())?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(RgbaFrame {
        width,
        height,
        data: rgba.into_raw(),
        pts_us: 0,
        color_info: Default::default(),
    })
}

pub struct WasmExportArtifact {
    pub bytes: Vec<u8>,
    pub file_name: String,
    pub mime_type: String,
}

enum DecodeSession {
    File(VideoDecodeSession),
    Memory(VideoDecodeSession),
    Image(RgbaFrame),
}

impl DecodeSession {
    fn next_frame(&mut self) -> Result<Option<RgbaFrame>, DecodeError> {
        match self {
            Self::File(session) => session.next_frame(),
            Self::Memory(session) => session.next_frame(),
            Self::Image(frame) => Ok(Some(frame.clone())),
        }
    }

    fn is_eos(&self) -> bool {
        match self {
            Self::File(session) => session.is_eos(),
            Self::Memory(session) => session.is_eos(),
            Self::Image(_) => true,
        }
    }

    fn reset(&mut self) -> Result<(), DecodeError> {
        match self {
            Self::File(session) => session.reset(),
            Self::Memory(session) => session.reset(),
            Self::Image(_) => Ok(()),
        }
    }

    fn seek_to_time_us(&mut self, target_us: i64) -> Result<(), DecodeError> {
        match self {
            Self::File(session) => session.seek_to_time_us(target_us),
            Self::Memory(session) => session.seek_to_time_us(target_us),
            Self::Image(_) => Ok(()),
        }
    }
}

struct ExportDecodeSession {
    session: DecodeSession,
    last_pts: i64,
    last_frame: Option<RgbaFrame>,
    pending_frame: Option<RgbaFrame>,
}

fn sniff_source_matrix(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
) -> MatrixCoeffs {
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
    if is_image_path(path) {
        return MatrixCoeffs::Bt709;
    }
    let mut cache = ExportDecodeCache::new(registered_files, false);
    match cache.extract_frame(ClipId::new(), path, 0) {
        Ok(frame) => frame.color_info.matrix,
        Err(_) => MatrixCoeffs::Bt709,
    }
}

#[derive(Debug, Clone)]
struct SubtitleCue {
    start_us: i64,
    end_us: i64,
    text: String,
    ass_style: Option<crate::subtitles::AssCueStyle>,
}

struct ExportDecodeCache<'a> {
    sessions: HashMap<ClipId, ExportDecodeSession>,
    subtitle_cues: HashMap<String, Vec<SubtitleCue>>,
    first_decoded_video_pts_us: Option<i64>,
    registered_files: &'a HashMap<String, Vec<u8>>,
    image_cache: ImageCache,
    hardware_acceleration: bool,
    default_width: u32,
    default_height: u32,
}

impl<'a> ExportDecodeCache<'a> {
    fn new(registered_files: &'a HashMap<String, Vec<u8>>, hardware_acceleration: bool) -> Self {
        Self {
            sessions: HashMap::new(),
            subtitle_cues: HashMap::new(),
            first_decoded_video_pts_us: None,
            registered_files,
            image_cache: ImageCache::new(),
            hardware_acceleration,
            default_width: 1920,
            default_height: 1080,
        }
    }

    fn remember_first_decoded_video_pts(&mut self, pts_us: i64) {
        if self.first_decoded_video_pts_us.is_none() {
            self.first_decoded_video_pts_us = Some(pts_us);
        }
    }

    fn registered_files(&self) -> &HashMap<String, Vec<u8>> {
        self.registered_files
    }

    fn extract_frame(
        &mut self,
        clip_id: ClipId,
        path: &str,
        target_us: i64,
    ) -> Result<RgbaFrame, String> {
        if !self.sessions.contains_key(&clip_id) {
            let session = if is_image_path(path) {
                if let Some(bytes) = self.registered_files.get(path) {
                    let fmt = image_format_from_path(path);
                    let img = load_image_from_bytes(bytes, fmt)?;
                    DecodeSession::Image(img)
                } else {
                    let img = self
                        .image_cache
                        .get_frame(Path::new(path))
                        .map_err(|e| format!("image load failed for '{path}': {e}"))?;
                    DecodeSession::Image(img)
                }
            } else if let Some(bytes) = self.registered_files.get(path) {
                let size = bytes.len() as u64;
                let reader = Cursor::new(bytes.clone());
                DecodeSession::Memory(
                    VideoDecodeSession::from_reader(reader, size, self.hardware_acceleration)
                        .map_err(|e| format!("decode init failed for '{path}': {e}"))?,
                )
            } else {
                DecodeSession::File(
                    VideoDecodeSession::open(Path::new(path), self.hardware_acceleration)
                        .map_err(|e| format!("decode init failed for '{path}': {e}"))?,
                )
            };

            let mut session = session;
            // Capture session dimensions for placeholder fallback
            if let DecodeSession::File(ref s) | DecodeSession::Memory(ref s) = session {
                if s.width() > 0 && s.height() > 0 {
                    self.default_width = s.width();
                    self.default_height = s.height();
                }
            }
            // Prime the decoder with one batch of packets. On WASM the first frame
            // may not be immediately available (WebCodecs callbacks need a JS event
            // loop yield). The chunked export mechanism (process_chunk) yields between
            // calls, so frames are guaranteed by the next chunk iteration.
            let first_frame: Option<RgbaFrame> = match session.next_frame() {
                Ok(Some(frame)) => Some(frame),
                Ok(None) => None,
                Err(e) => {
                    return Err(format!("decode failed for '{path}': {e}"));
                }
            };

            self.sessions.insert(
                clip_id,
                ExportDecodeSession {
                    session,
                    last_pts: first_frame.as_ref().map_or(0, |f| f.pts_us),
                    last_frame: first_frame,
                    pending_frame: None,
                },
            );
        }

        {
            let entry = self
                .sessions
                .get_mut(&clip_id)
                .ok_or_else(|| "decode cache internal error".to_string())?;
            const SEEK_FORWARD_THRESHOLD_US: i64 = 1_500_000;
            if target_us < entry.last_pts
                || target_us - entry.last_pts > SEEK_FORWARD_THRESHOLD_US
            {
                if entry.session.seek_to_time_us(target_us).is_err() {
                    entry
                        .session
                        .reset()
                        .map_err(|e| format!("decode reset failed: {e}"))?;
                }
                entry.last_pts = target_us;
                entry.last_frame = None;
                entry.pending_frame = None;
            }
            if let Some(ref pending) = entry.pending_frame {
                if target_us < pending.pts_us {
                    return entry
                        .last_frame
                        .clone()
                        .ok_or_else(|| "pending without last_frame".to_string());
                }
                entry.last_pts = pending.pts_us;
                entry.last_frame = Some(pending.clone());
                entry.pending_frame = None;
            }

            if let Some(ref current) = entry.last_frame
                && current.pts_us == target_us
            {
                return Ok(current.clone());
            }
        }

        loop {
            let frame = {
                let entry = self
                    .sessions
                    .get_mut(&clip_id)
                    .ok_or_else(|| "decode cache internal error".to_string())?;
                entry.session.next_frame()
            };
            if self.hardware_acceleration {
                if let Err(ref e) = frame {
                    if matches!(e, crate::decoders::DecodeError::Other(msg) if msg.starts_with("baaba try_frame_raw"))
                    {
                        log::warn!("HW decode failed at runtime, falling back to SW: {e:?}");
                        crate::HARDWARE_FALLBACK_OCCURRED
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        self.hardware_acceleration = false;
                        self.sessions.remove(&clip_id);
                        return self.extract_frame(clip_id, path, target_us);
                    }
                }
            }
            let frame = frame.map_err(|e| format!("decode frame failed: {e}"))?;
            let entry = self
                .sessions
                .get_mut(&clip_id)
                .ok_or_else(|| "decode cache internal error".to_string())?;
            match frame {
                Some(frame) => {
                    if frame.pts_us == target_us {
                        entry.last_pts = frame.pts_us;
                        entry.last_frame = Some(frame.clone());
                        entry.pending_frame = None;
                        return Ok(frame);
                    }

                    if frame.pts_us > target_us {
                        if let Some(ref last) = entry.last_frame {
                            entry.pending_frame = Some(frame);
                            return Ok(last.clone());
                        }
                        entry.last_pts = target_us;
                        entry.last_frame = Some(frame.clone());
                        return Ok(frame);
                    }

                    entry.last_pts = frame.pts_us;
                    entry.last_frame = Some(frame);
                }
                None => {
                    if let Some(ref pending) = entry.pending_frame {
                        let p = pending.clone();
                        entry.last_pts = pending.pts_us;
                        entry.last_frame = Some(p.clone());
                        entry.pending_frame = None;
                        return Ok(p);
                    }

                    if entry.session.is_eos() {
                        return entry
                            .last_frame
                            .clone()
                            .ok_or_else(|| "No decodable video frame".to_string());
                    }

                    // Decoder not ready yet (WASM: WebCodecs callbacks need a JS event
                    // loop yield). Return last frame if available, or a blank placeholder.
                    // The next chunk iteration will have frames after the yield.
                    if let Some(last) = entry.last_frame.clone() {
                        return Ok(last);
                    }
                    // Create a placeholder frame using default dimensions
                    let w = self.default_width.max(1) as usize;
                    let h = self.default_height.max(1) as usize;
                    let placeholder = RgbaFrame {
                        width: self.default_width,
                        height: self.default_height,
                        data: crate::export_shared::transparent_rgba(w, h),
                        pts_us: target_us,
                        color_info: Default::default(),
                    };
                    entry.last_frame = Some(placeholder.clone());
                    return Ok(placeholder);
                }
            }
        }
    }

    fn active_subtitle_cues(
        &mut self,
        path: &str,
        source_pts_us: i64,
    ) -> Result<Vec<SubtitleCue>, String> {
        if !self.subtitle_cues.contains_key(path) {
            let cues = load_subtitle_cues(path, self.registered_files);
            self.subtitle_cues.insert(path.to_string(), cues);
        }

        let cues = self
            .subtitle_cues
            .get(path)
            .ok_or_else(|| "subtitle cache internal error".to_string())?;

        Ok(cues
            .iter()
            .filter(|cue| source_pts_us >= cue.start_us && source_pts_us < cue.end_us)
            .cloned()
            .collect())
    }
}

pub fn export_project_to_bytes(
    project: &Project,
    output_path: &str,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: impl Fn() -> bool,
    on_progress: impl Fn(u32),
) -> Result<WasmExportArtifact, String> {
    clear_wasm_export_preview();
    for (path, bytes) in registered_files {
        if path.to_ascii_lowercase().ends_with(".cube") {
            filters::register_cube_lut_bytes(path, bytes);
        }
    }
    let format = project.export_profile.format;
    let (extension, mime_type) = export_target_info(format)?;
    let file_name = resolve_output_file_name(project, output_path, extension);

    let bytes = match format {
        ExportFormat::Mp4 => {
            export_h264_mp4_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::H264Mkv => {
            export_h264_mkv_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Av1Mp4 => {
            export_av1_mp4_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Av1Mkv | ExportFormat::Av1WebM => {
            export_av1_mkv_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Av1Ivf => {
            export_av1_ivf_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Opus => {
            export_opus_ogg_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Flac => {
            export_flac_bytes(project, registered_files, &is_cancelled, &on_progress)?
        }
        ExportFormat::Mov => {
            return Err("MOV export is not supported on web yet".to_string());
        }
        ExportFormat::Gif => {
            export_gif_bytes(project, output_path, registered_files, &is_cancelled, &on_progress)?
        }
        _ => return Err("Unsupported export format on web".to_string()),
    };

    Ok(WasmExportArtifact {
        bytes,
        file_name,
        mime_type: mime_type.to_string(),
    })
}

fn export_gif_bytes(
    project: &Project,
    output_path: &str,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &impl Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    let mut chunker =
        WasmExportChunker::new(project, output_path, registered_files.clone())?;
    loop {
        if is_cancelled() {
            chunker.cancel();
            return Err("Export cancelled".to_string());
        }
        match chunker.process_chunk(15)? {
            Some(progress) => on_progress(progress),
            None => break,
        }
    }
    if is_cancelled() {
        chunker.cancel();
        return Err("Export cancelled".to_string());
    }
    Ok(chunker.finish()?.bytes)
}

fn export_target_info(format: ExportFormat) -> Result<(&'static str, &'static str), String> {
    match format {
        ExportFormat::Mp4 => Ok(("mp4", "video/mp4")),
        ExportFormat::H264Mkv => Ok(("mkv", "video/x-matroska")),
        ExportFormat::Av1Mp4 => Ok(("mp4", "video/mp4")),
        ExportFormat::Av1Mkv => Ok(("mkv", "video/x-matroska")),
        ExportFormat::Av1WebM => Ok(("webm", "video/webm")),
        ExportFormat::Av1Ivf => Ok(("ivf", "video/ivf")),
        ExportFormat::Opus => Ok(("ogg", "audio/ogg")),
        ExportFormat::Flac => Ok(("flac", "audio/flac")),
        ExportFormat::Mov => Err("MOV export is not supported on web yet".to_string()),
        ExportFormat::Gif => Ok(("gif", "image/gif")),
        _ => Err("Unsupported export format on web".to_string()),
    }
}

fn resolve_output_file_name(project: &Project, output_path: &str, extension: &str) -> String {
    let raw = output_path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit('\\').next())
        .unwrap_or("")
        .trim();

    let mut name = sanitize_file_name(raw);
    if name.is_empty() {
        name = sanitize_file_name(&project.meta.name);
    }
    if name.is_empty() {
        name = "export".to_string();
    }

    let expected_suffix = format!(".{extension}");
    if !name.to_ascii_lowercase().ends_with(&expected_suffix) {
        name.push_str(&expected_suffix);
    }

    name
}

fn sanitize_file_name(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => ch,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

enum AnyH264Encoder {
    Sw(VideoEncodeSession),
    Hw(HwEncodeSession),
}

impl AnyH264Encoder {
    fn encode_frame(&mut self, frame: &RgbaFrame) -> Result<EncodedVideoOutput, EncodeError> {
        match self {
            Self::Sw(e) => e.encode_frame(frame),
            Self::Hw(e) => e.encode_frame(frame),
        }
    }
}

fn export_h264_mp4_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    export_h264_bytes(project, registered_files, is_cancelled, on_progress, false)
}

/// H.264 video + Opus audio muxed into Matroska (`.mkv`), WASM twin of the
/// native `export_h264_mkv`. ASS/SSA soft subtitles keep styling.
fn export_h264_mkv_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    export_h264_bytes(project, registered_files, is_cancelled, on_progress, true)
}

fn export_h264_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
    matroska: bool,
) -> Result<Vec<u8>, String> {
    let settings = resolve_render_settings(project);
    let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);
    let sample_rate = normalize_audio_sample_rate(project.export_profile.audio_sample_rate);
    let audio_encoded = prepare_audio_track(project, registered_files)?;
    let audio_track = audio_encoded
        .as_ref()
        .map(|encoded| audio_track_config(encoded, sample_rate));
    let (subtitle_samples, subtitle_track) =
        if project.export_profile.subtitle_mode == SubtitleMode::Soft {
            if matroska {
                collect_soft_subtitle_samples_mkv(project, registered_files)
            } else {
                let samples = collect_soft_subtitle_samples(project, registered_files);
                let track = if samples.is_empty() {
                    None
                } else {
                    Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
                };
                (samples, track)
            }
        } else {
            (Vec::new(), None)
        };

    let hw_requested = project.export_profile.hardware_acceleration;
    let mut decode_cache = ExportDecodeCache::new(registered_files, hw_requested);
    decode_cache.default_width = settings.width;
    decode_cache.default_height = settings.height;
    on_progress(1);
    on_progress(5);
    let effort = project.export_profile.encode_effort;
    let matrix = sniff_source_matrix(project, registered_files);
    let mut encoder: AnyH264Encoder = if hw_requested {
        match HwEncodeSession::new(
            settings.width,
            settings.height,
            video_bitrate_bps(bitrate_kbps),
            settings.fps as f32,
            "video/avc",
            matrix,
        ) {
            Ok(hw) => AnyH264Encoder::Hw(hw),
            Err(e) => {
                log::warn!("HW H.264 encoder init failed, falling back to SW: {e}");
                crate::HARDWARE_FALLBACK_OCCURRED.store(true, std::sync::atomic::Ordering::SeqCst);
                AnyH264Encoder::Sw(
                    VideoEncodeSession::new(
                        settings.width,
                        settings.height,
                        bitrate_kbps,
                        settings.fps as f32,
                        effort,
                    )
                    .map_err(|e| format!("H.264 SW encoder init failed: {e}"))?,
                )
            }
        }
    } else {
        AnyH264Encoder::Sw(
            VideoEncodeSession::new(
                settings.width,
                settings.height,
                bitrate_kbps,
                settings.fps as f32,
                effort,
            )
            .map_err(|e| format!("H.264 encoder init failed: {e}"))?,
        )
    };

    let mut iter = FramePlanIterator::with_render_settings(
        &project.timeline,
        settings.width,
        settings.height,
        settings.fps,
        project.export_profile.subtitle_mode,
    );

    let total_frames = iter.total_frames().max(1) as u32;

    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            settings.width,
            settings.height,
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
        return Err("Export cancelled".to_string());
    }

    let first_rgba = render_plan_to_rgba(&first_plan, &mut decode_cache)?;
    store_wasm_preview_frame(&first_rgba, settings.width, settings.height);
    let first_frame = RgbaFrame {
        width: settings.width,
        height: settings.height,
        data: first_rgba,
        pts_us: first_plan.timestamp.as_micros(),
        color_info: Default::default(),
    };

    let mut out_bytes = Vec::new();
    let mut frame_index: u32 = 0;
    // MP4 and Matroska muxers are distinct types; exactly one is live.
    enum ActiveMuxer<'a> {
        Mp4(Mp4Muxer<&'a mut Vec<u8>>),
        Mkv(MkvMuxer<&'a mut Vec<u8>>),
    }
    {
        let mut muxer: Option<ActiveMuxer> = None;
        let emit = |encoded: EncodedVideoOutput,
                    frame_index: u32,
                    muxer: &mut Option<ActiveMuxer>|
         -> Result<(), String> {
            let (bytes, is_keyframe, pts_us) = match encoded {
                EncodedVideoOutput::Sample {
                    bytes,
                    is_keyframe,
                    pts_us,
                } => (bytes, is_keyframe, pts_us),
                EncodedVideoOutput::Skipped => return Ok(()),
            };
            if bytes.is_empty() || !has_annexb_start_code(&bytes) {
                return Err(format!(
                    "H.264 encoder produced empty frame at index {frame_index}"
                ));
            }
            let pts = pts_us.max(0) as u64;
            match muxer {
                Some(ActiveMuxer::Mp4(m)) => m
                    .write_sample_at(pts, &bytes, is_keyframe)
                    .map_err(|e| format!("MP4 write failed: {e}"))?,
                Some(ActiveMuxer::Mkv(m)) => m
                    .write_sample_at(pts, &bytes, is_keyframe)
                    .map_err(|e| format!("MKV write failed: {e}"))?,
                None => return Err("muxer not initialized".to_string()),
            }
            Ok(())
        };
        // Validate one AU and stage it for muxer creation. Returns
        // `Some(sample)` when an AU is ready, `None` on `Skipped`.
        let stage = |encoded: EncodedVideoOutput,
                     frame_index: u32|
         -> Result<Option<(u64, Vec<u8>, bool)>, String> {
            match encoded {
                EncodedVideoOutput::Sample {
                    bytes,
                    is_keyframe,
                    pts_us,
                } => {
                    if bytes.is_empty() || !has_annexb_start_code(&bytes) {
                        return Err(format!(
                            "H.264 encoder produced empty frame at index {frame_index}"
                        ));
                    }
                    Ok(Some((pts_us.max(0) as u64, bytes, is_keyframe)))
                }
                EncodedVideoOutput::Skipped => Ok(None),
            }
        };
        // Head-start: feed frames until the first AU, validating each.
        // The muxer is created inline here (not in a closure) because it
        // borrows `out_bytes` for the rest of the block.
        let mut first_sample: Option<(u64, Vec<u8>, bool)>;
        {
            let first_output = encoder
                .encode_frame(&first_frame)
                .map_err(|e| format!("H.264 encode failed: {e}"))?;
            first_sample = stage(first_output, frame_index)?;
            frame_index += 1;
        }
        let mut frame_count: u32 = 1;
        let mut iter = iter.peekable();
        while first_sample.is_none() {
            let Some(plan) = iter.next() else {
                break;
            };
            if is_cancelled() {
                return Err("Export cancelled".to_string());
            }
            let rgba = render_plan_to_rgba(&plan, &mut decode_cache)?;
            store_wasm_preview_frame(&rgba, settings.width, settings.height);
            let frame = RgbaFrame {
                width: settings.width,
                height: settings.height,
                data: rgba,
                pts_us: plan.timestamp.as_micros(),
                color_info: Default::default(),
            };
            match encoder.encode_frame(&frame) {
                Err(crate::encoder::EncodeError::BufferedFrame { .. }) => {}
                other => {
                    first_sample = stage(
                        other.map_err(|e| format!("H.264 encode failed: {e}"))?,
                        frame_index,
                    )?;
                }
            }
            frame_index += 1;
            frame_count = frame_count.saturating_add(1);
        }

        let Some((first_pts, first_bytes, first_key)) = first_sample else {
            return Err("H.264 encoder produced no output".to_string());
        };
        extract_sps_pps(&first_bytes)
            .ok_or_else(|| "Could not extract SPS/PPS from H.264 stream".to_string())?;
        let mut inner = if matroska {
            ActiveMuxer::Mkv(
                MkvMuxer::new(
                    &mut out_bytes,
                    settings.width,
                    settings.height,
                    settings.fps,
                    true,
                    audio_track,
                    subtitle_track,
                    VideoTrackCodecOut::H264,
                    matrix,
                )
                .map_err(|e| format!("MKV muxer init failed: {e}"))?,
            )
        } else {
            ActiveMuxer::Mp4(
                Mp4Muxer::new(
                    &mut out_bytes,
                    settings.width,
                    settings.height,
                    settings.fps,
                    &[],
                    &[],
                    ContainerFormat::Mp4,
                    audio_track,
                    subtitle_track,
                    VideoTrackCodecOut::H264,
                    matrix,
                )
                .map_err(|e| format!("MP4 muxer init failed: {e}"))?,
            )
        };
        match &mut inner {
            ActiveMuxer::Mp4(m) => m
                .write_sample_at(first_pts, &first_bytes, first_key)
                .map_err(|e| format!("MP4 write failed: {e}"))?,
            ActiveMuxer::Mkv(m) => m
                .write_sample_at(first_pts, &first_bytes, first_key)
                .map_err(|e| format!("MKV write failed: {e}"))?,
        }
        muxer = Some(inner);

        let mut frame_count = frame_count;

        for plan in iter {
            if is_cancelled() {
                return Err("Export cancelled".to_string());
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

            let rgba = render_plan_to_rgba(&plan, &mut decode_cache)?;
            store_wasm_preview_frame(&rgba, settings.width, settings.height);
            let frame = RgbaFrame {
                width: settings.width,
                height: settings.height,
                data: rgba,
                pts_us: plan.timestamp.as_micros(),
                color_info: Default::default(),
            };

            // A HW `BufferedFrame` here means the platform encoder hasn't
            // returned output yet (async WebCodecs), NOT a fatal skip: keep
            // feeding frames, the AU arrives on a later drain.
            match encoder.encode_frame(&frame) {
                Err(crate::encoder::EncodeError::BufferedFrame { .. }) => {}
                other => emit(
                    other.map_err(|e| format!("H.264 encode failed: {e}"))?,
                    frame_index,
                    &mut muxer,
                )?,
            }
            frame_index += 1;

            frame_count = frame_count.saturating_add(1);
            let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
            on_progress(pct.min(100_000));
        }

        if let AnyH264Encoder::Sw(sw) = &mut encoder {
            for output in sw.finish() {
                emit(output, frame_index, &mut muxer)?;
            }
        }
        if let AnyH264Encoder::Hw(hw) = &mut encoder {
            #[cfg(all(target_arch = "wasm32", feature = "hw-decoder"))]
            {
                for f in hw
                    .drain_completed()
                    .map_err(|e| format!("H.264 HW final drain failed: {e}"))?
                {
                    if f.bytes.is_empty() {
                        continue;
                    }
                    emit(
                        EncodedVideoOutput::Sample {
                            bytes: f.bytes,
                            is_keyframe: f.is_keyframe,
                            pts_us: f.pts_us as i64,
                        },
                        frame_index,
                        &mut muxer,
                    )?;
                }
            }
            // Without the hardware decoder feature the session is a stub whose
            // drain yields nothing; loop it the same way so the code compiles
            // on every feature set.
            #[cfg(all(target_arch = "wasm32", not(feature = "hw-decoder")))]
            {
                while let Some(output) = hw
                    .drain_one()
                    .map_err(|e| format!("H.264 HW final drain failed: {e}"))?
                {
                    emit(output, frame_index, &mut muxer)?;
                }
            }
        }

        if let Some(encoded_audio) = &audio_encoded {
            match muxer.as_mut().expect("muxer created above") {
                ActiveMuxer::Mp4(m) => write_audio_packets(m, encoded_audio, 0)
                    .map_err(|e| format!("MP4 audio write failed: {e}"))?,
                ActiveMuxer::Mkv(m) => write_audio_packets_mkv(m, encoded_audio)
                    .map_err(|e| format!("MKV audio write failed: {e}"))?,
            }
        }

        match muxer.as_mut().expect("muxer created above") {
            ActiveMuxer::Mp4(m) => {
                write_soft_subtitle_samples(m, &subtitle_samples)
                    .map_err(|e| format!("MP4 subtitle write failed: {e}"))?;
                m.finish()
                    .map_err(|e| format!("MP4 finalize failed: {e}"))?;
            }
            ActiveMuxer::Mkv(m) => {
                write_soft_subtitle_samples_mkv(m, &subtitle_samples)
                    .map_err(|e| format!("MKV subtitle write failed: {e}"))?;
                m.finish()
                    .map_err(|e| format!("MKV finalize failed: {e}"))?;
            }
        }
    }

    on_progress(100_000);
    Ok(out_bytes)
}

fn export_av1_mp4_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    let settings = resolve_render_settings(project);
    let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);
    let sample_rate = normalize_audio_sample_rate(project.export_profile.audio_sample_rate);
    let audio_encoded = prepare_audio_track(project, registered_files)?;
    let audio_track = audio_encoded
        .as_ref()
        .map(|encoded| audio_track_config(encoded, sample_rate));
    let subtitle_samples = if project.export_profile.subtitle_mode == SubtitleMode::Soft {
        collect_soft_subtitle_samples(project, registered_files)
    } else {
        Vec::new()
    };
    let subtitle_track = if subtitle_samples.is_empty() {
        None
    } else {
        Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
    };

    let hw_requested = project.export_profile.hardware_acceleration;
    let mut decode_cache = ExportDecodeCache::new(registered_files, hw_requested);
    decode_cache.default_width = settings.width;
    decode_cache.default_height = settings.height;
    on_progress(1);
    on_progress(5);

    let matrix = sniff_source_matrix(project, registered_files);
    let mut encoder = Av1EncodeSession::new(
        settings.width,
        settings.height,
        settings.fps,
        bitrate_kbps,
        matrix,
        project.export_profile.encode_effort,
    )
    .map_err(|e| format!("AV1 encoder init failed: {e}"))?;

    let mut output = Vec::new();
    let mut muxer = Mp4Muxer::new(
        &mut output,
        settings.width,
        settings.height,
        settings.fps,
        &[],
        &[],
        ContainerFormat::Mp4,
        audio_track,
        subtitle_track,
        VideoTrackCodecOut::Av1,
        matrix,
    )
    .map_err(|e| format!("MP4 muxer init failed: {e}"))?;

    let mut iter = FramePlanIterator::with_render_settings(
        &project.timeline,
        settings.width,
        settings.height,
        settings.fps,
        project.export_profile.subtitle_mode,
    );
    let total_frames = iter.total_frames().max(1) as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            settings.width,
            settings.height,
            project.export_profile.subtitle_mode,
        )
    });

    let mut frame_count: u32 = 0;
    let mut seen_first_keyframe = false;

    for plan in std::iter::once(first_plan).chain(iter) {
        if is_cancelled() {
            return Err("Export cancelled".to_string());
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

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache)?;
        store_wasm_preview_frame(&rgba, settings.width, settings.height);
        let frame = RgbaFrame {
            width: settings.width,
            height: settings.height,
            data: rgba,
            pts_us: plan.timestamp.as_micros(),
            color_info: Default::default(),
        };

        let packets = encoder
            .encode_frame(&frame)
            .map_err(|e| format!("AV1 encode failed: {e}"))?;

        write_av1_packets_to_mux(&mut muxer, &packets, &mut seen_first_keyframe)?;

        frame_count = frame_count.saturating_add(1);
        let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
        on_progress(pct.min(100_000));
    }

    let finish_packets = encoder
        .finish()
        .map_err(|e| format!("AV1 finalize failed: {e}"))?;
    write_av1_packets_to_mux(&mut muxer, &finish_packets, &mut seen_first_keyframe)?;

    if let Some(encoded_audio) = &audio_encoded {
        write_audio_packets(&mut muxer, encoded_audio, 0)
            .map_err(|e| format!("MP4 audio write failed: {e}"))?;
    }

    write_soft_subtitle_samples(&mut muxer, &subtitle_samples)
        .map_err(|e| format!("MP4 subtitle write failed: {e}"))?;

    muxer
        .finish()
        .map_err(|e| format!("MP4 finalize failed: {e}"))?;

    on_progress(100_000);
    drop(muxer);
    Ok(output)
}

/// AV1 video muxed into Matroska (`.mkv`) or WebM (`.webm`), WASM twin of
/// the native AV1 MKV/WebM arms. WebM carries no subtitles or audio-gating
/// differences: Opus audio for both, subtitles for MKV only.
fn export_av1_mkv_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    let matroska = project.export_profile.format != ExportFormat::Av1WebM;
    let settings = resolve_render_settings(project);
    let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);
    let sample_rate = normalize_audio_sample_rate(project.export_profile.audio_sample_rate);
    let audio_encoded = prepare_audio_track(project, registered_files)?;
    let audio_track = audio_encoded
        .as_ref()
        .map(|encoded| audio_track_config(encoded, sample_rate));
    let (subtitle_samples, subtitle_track) =
        if matroska && project.export_profile.subtitle_mode == SubtitleMode::Soft {
            collect_soft_subtitle_samples_mkv(project, registered_files)
        } else {
            (Vec::new(), None)
        };

    let hw_requested = project.export_profile.hardware_acceleration;
    let mut decode_cache = ExportDecodeCache::new(registered_files, hw_requested);
    decode_cache.default_width = settings.width;
    decode_cache.default_height = settings.height;
    on_progress(1);
    on_progress(5);

    let matrix = sniff_source_matrix(project, registered_files);
    let mut encoder = Av1EncodeSession::new(
        settings.width,
        settings.height,
        settings.fps,
        bitrate_kbps,
        matrix,
        project.export_profile.encode_effort,
    )
    .map_err(|e| format!("AV1 encoder init failed: {e}"))?;

    let mut output = Vec::new();
    let mut muxer = MkvMuxer::new(
        &mut output,
        settings.width,
        settings.height,
        settings.fps,
        matroska,
        audio_track,
        subtitle_track,
        VideoTrackCodecOut::Av1,
        matrix,
    )
    .map_err(|e| format!("MKV muxer init failed: {e}"))?;

    let mut iter = FramePlanIterator::with_render_settings(
        &project.timeline,
        settings.width,
        settings.height,
        settings.fps,
        project.export_profile.subtitle_mode,
    );
    let total_frames = iter.total_frames().max(1) as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            settings.width,
            settings.height,
            project.export_profile.subtitle_mode,
        )
    });

    let mut frame_count: u32 = 0;
    let mut seen_first_keyframe = false;

    for plan in std::iter::once(first_plan).chain(iter) {
        if is_cancelled() {
            return Err("Export cancelled".to_string());
        }

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache)?;
        store_wasm_preview_frame(&rgba, settings.width, settings.height);
        let frame = RgbaFrame {
            width: settings.width,
            height: settings.height,
            data: rgba,
            pts_us: plan.timestamp.as_micros(),
            color_info: Default::default(),
        };

        let packets = encoder
            .encode_frame(&frame)
            .map_err(|e| format!("AV1 encode failed: {e}"))?;

        write_av1_packets_to_mux_mkv(&mut muxer, &packets, &mut seen_first_keyframe)?;

        frame_count = frame_count.saturating_add(1);
        let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
        on_progress(pct.min(100_000));
    }

    let finish_packets = encoder
        .finish()
        .map_err(|e| format!("AV1 finalize failed: {e}"))?;
    write_av1_packets_to_mux_mkv(&mut muxer, &finish_packets, &mut seen_first_keyframe)?;

    if let Some(encoded_audio) = &audio_encoded {
        write_audio_packets_mkv(&mut muxer, encoded_audio)
            .map_err(|e| format!("MKV audio write failed: {e}"))?;
    }

    write_soft_subtitle_samples_mkv(&mut muxer, &subtitle_samples)
        .map_err(|e| format!("MKV subtitle write failed: {e}"))?;

    muxer
        .finish()
        .map_err(|e| format!("MKV finalize failed: {e}"))?;

    on_progress(100_000);
    drop(muxer);
    Ok(output)
}

fn export_av1_ivf_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    let settings = resolve_render_settings(project);
    let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);
    let (fps_num, fps_den) = fps_to_rational(settings.fps);

    let hw_requested = project.export_profile.hardware_acceleration;
    let mut decode_cache = ExportDecodeCache::new(registered_files, hw_requested);
    decode_cache.default_width = settings.width;
    decode_cache.default_height = settings.height;
    on_progress(1);

    let matrix = sniff_source_matrix(project, registered_files);
    let mut encoder = Av1EncodeSession::new(
        settings.width,
        settings.height,
        settings.fps,
        bitrate_kbps,
        matrix,
        project.export_profile.encode_effort,
    )
    .map_err(|e| format!("AV1 encoder init failed: {e}"))?;

    let mut cursor = Cursor::new(Vec::<u8>::new());
    ivf::write_ivf_header(
        &mut cursor,
        settings.width as usize,
        settings.height as usize,
        fps_num as usize,
        fps_den as usize,
    );

    let mut iter = FramePlanIterator::with_render_settings(
        &project.timeline,
        settings.width,
        settings.height,
        settings.fps,
        project.export_profile.subtitle_mode,
    );
    let total_frames = iter.total_frames().max(1) as u32;
    let first_plan = iter.next().unwrap_or_else(|| {
        plan_frame(
            &project.timeline,
            Timestamp::ZERO,
            settings.width,
            settings.height,
            project.export_profile.subtitle_mode,
        )
    });

    let mut frame_count: u32 = 0;
    let mut packet_count: u32 = 0;

    for plan in std::iter::once(first_plan).chain(iter) {
        if is_cancelled() {
            return Err("Export cancelled".to_string());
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

        let rgba = render_plan_to_rgba(&plan, &mut decode_cache)?;
        store_wasm_preview_frame(&rgba, settings.width, settings.height);
        let frame = RgbaFrame {
            width: settings.width,
            height: settings.height,
            data: rgba,
            pts_us: plan.timestamp.as_micros(),
            color_info: Default::default(),
        };

        let packets = encoder
            .encode_frame(&frame)
            .map_err(|e| format!("AV1 encode failed: {e}"))?;

        for packet in packets {
            let pts_tbn = pts_us_to_timebase(packet.pts, fps_num, fps_den);
            ivf::write_ivf_frame(&mut cursor, pts_tbn, &packet.data);
            packet_count = packet_count.saturating_add(1);
        }

        frame_count = frame_count.saturating_add(1);
        let pct = ((frame_count as f64 / total_frames as f64) * 100_000.0) as u32;
        on_progress(pct.min(100_000));
    }

    let finish_packets = encoder
        .finish()
        .map_err(|e| format!("AV1 finalize failed: {e}"))?;
    for packet in finish_packets {
        let pts_tbn = pts_us_to_timebase(packet.pts, fps_num, fps_den);
        ivf::write_ivf_frame(&mut cursor, pts_tbn, &packet.data);
        packet_count = packet_count.saturating_add(1);
    }

    cursor
        .seek(SeekFrom::Start(24))
        .map_err(|e| format!("IVF seek failed: {e}"))?;
    cursor
        .write_all(&packet_count.to_le_bytes())
        .map_err(|e| format!("IVF packet-count write failed: {e}"))?;
    cursor
        .seek(SeekFrom::End(0))
        .map_err(|e| format!("IVF seek failed: {e}"))?;

    on_progress(100_000);
    Ok(cursor.into_inner())
}

fn export_opus_ogg_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

    on_progress(1);
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_project_audio_with_source_map(project, config, registered_files)
        .map_err(|e| format!("Audio mix failed: {e}"))?;
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Err("No audio to export".to_string());
    }
    on_progress(10);

    if is_cancelled() {
        return Err("Export cancelled".to_string());
    }

    let bitrate_bps = normalize_audio_bitrate_kbps(project.export_profile.audio_bitrate_kbps)
        .saturating_mul(1000);
    let encoded = encode_opus(&mixed, bitrate_bps)?;
    on_progress(50);

    if is_cancelled() {
        return Err("Export cancelled".to_string());
    }

    let mut output = Vec::new();
    {
        let mut muxer = MuxerBuilder::new(&mut output)
            .audio(MuxAudioCodec::Opus, 48_000, encoded.channels)
            .with_opus_preskip(encoded.preskip_48k)
            .build_ogg()
            .map_err(|e| format!("Ogg muxer init failed: {e}"))?;
        for packet in &encoded.packets {
            if is_cancelled() {
                return Err("Export cancelled".to_string());
            }
            muxer
                .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
                .map_err(|e| format!("Ogg write failed: {e}"))?;
        }
        muxer
            .finish()
            .map_err(|e| format!("Ogg finalize failed: {e}"))?;
    }

    on_progress(100_000);
    Ok(output)
}

fn export_flac_bytes(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(u32),
) -> Result<Vec<u8>, String> {
    use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

    on_progress(1);
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_project_audio_with_source_map(project, config, registered_files)
        .map_err(|e| format!("Audio mix failed: {e}"))?;
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Err("No audio to export".to_string());
    }
    on_progress(10);

    if is_cancelled() {
        return Err("Export cancelled".to_string());
    }

    let encoded = encode_flac(&mixed)?;
    on_progress(50);

    if is_cancelled() {
        return Err("Export cancelled".to_string());
    }

    let mut output = Vec::new();
    {
        let mut muxer = MuxerBuilder::new(&mut output)
            .audio(MuxAudioCodec::Flac, encoded.sample_rate, encoded.channels)
            .with_flac_streaminfo(encoded.streaminfo.to_vec())
            .build_flac()
            .map_err(|e| format!("FLAC muxer init failed: {e}"))?;
        for packet in &encoded.packets {
            if is_cancelled() {
                return Err("Export cancelled".to_string());
            }
            muxer
                .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
                .map_err(|e| format!("FLAC write failed: {e}"))?;
        }
        muxer
            .finish()
            .map_err(|e| format!("FLAC finalize failed: {e}"))?;
    }

    on_progress(100_000);
    Ok(output)
}

fn write_av1_packets_to_mux<W: Write>(
    muxer: &mut Mp4Muxer<W>,
    packets: &[Av1Packet],
    seen_first_keyframe: &mut bool,
) -> Result<(), String> {
    for packet in packets {
        let sample = strip_leading_temporal_delimiters(&packet.data);
        if sample.is_empty() {
            continue;
        }
        // DTS accounting even for dropped leading packets: the counter on
        // the packet is emission-ordered, so skipping a non-keyframe leaves
        // a DTS gap.
        if !*seen_first_keyframe {
            if !packet.is_keyframe {
                log::warn!(
                    "EXPORT_DROP_LEADING: pts_us={} dts_us={} len={}",
                    packet.pts,
                    packet.dts_us,
                    sample.len(),
                );
                continue;
            }
            *seen_first_keyframe = true;
        }

        // Same B-frame contract as native `export.rs`: decode-order feed
        // with explicit DTS (see `Av1Packet::dts_us`). PTS is not monotonic
        // under rav1e's pyramid, so `write_sample_at` would fail here too.
        muxer
            .write_sample_with_dts_at(packet.pts, packet.dts_us, sample, packet.is_keyframe)
            .map_err(|e| format!("MP4 write failed: {e}"))?;
    }

    Ok(())
}

/// Matroska twin of [`write_av1_packets_to_mux`]: same first-keyframe gate
/// and decode-order DTS feed into an [`MkvMuxer`].
fn write_av1_packets_to_mux_mkv<W: Write>(
    muxer: &mut MkvMuxer<W>,
    packets: &[Av1Packet],
    seen_first_keyframe: &mut bool,
) -> Result<(), String> {
    for packet in packets {
        let sample = strip_leading_temporal_delimiters(&packet.data);
        if sample.is_empty() {
            continue;
        }
        if !*seen_first_keyframe {
            if !packet.is_keyframe {
                log::warn!(
                    "EXPORT_DROP_LEADING: pts_us={} dts_us={} len={}",
                    packet.pts,
                    packet.dts_us,
                    sample.len(),
                );
                continue;
            }
            *seen_first_keyframe = true;
        }

        muxer
            .write_sample_with_dts_at(packet.pts, packet.dts_us, sample, packet.is_keyframe)
            .map_err(|e| format!("MKV write failed: {e}"))?;
    }

    Ok(())
}

fn prepare_audio_track(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
) -> Result<Option<EncodedOpus>, String> {
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_project_audio_with_source_map(project, config, registered_files)
        .map_err(|e| format!("Audio mix failed: {e}"))?;
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Ok(None);
    }

    let bitrate_bps = normalize_audio_bitrate_kbps(project.export_profile.audio_bitrate_kbps)
        .saturating_mul(1000);
    let encoded = encode_opus(&mixed, bitrate_bps)?;
    if encoded.packets.is_empty() {
        return Ok(None);
    }

    Ok(Some(encoded))
}

fn prepare_flac_track(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
) -> Result<Option<EncodedFlac>, String> {
    let config = mix_config_for_profile(project.export_profile.audio_sample_rate);
    let mut mixed = mix_project_audio_with_source_map(project, config, registered_files)
        .map_err(|e| format!("Audio mix failed: {e}"))?;
    apply_export_mastering_from_profile(project, &mut mixed);
    if mixed.samples.is_empty() {
        return Ok(None);
    }

    let encoded = encode_flac(&mixed)?;
    if encoded.packets.is_empty() {
        return Ok(None);
    }

    Ok(Some(encoded))
}

fn load_subtitle_cues(path: &str, registered_files: &HashMap<String, Vec<u8>>) -> Vec<SubtitleCue> {
    let content = load_subtitle_content(path, registered_files);

    if content.trim().is_empty() {
        return Vec::new();
    }

    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "srt" => parse_srt_cues(&content),
        "ass" | "ssa" => parse_ass_cues(&content),
        _ => parse_srt_cues(&content),
    }
}

fn load_subtitle_content(path: &str, registered_files: &HashMap<String, Vec<u8>>) -> String {
    if let Some(bytes) = registered_files.get(path) {
        match std::str::from_utf8(bytes) {
            Ok(text) => text.to_string(),
            Err(_) => String::new(),
        }
    } else {
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

/// Collected soft-subtitle payload for a Matroska export: timeline-mapped
/// samples plus the track declaration (codec + ASS CodecPrivate when
/// styled). WASM twin of the native `collect_soft_subtitle_samples_mkv`.
fn collect_soft_subtitle_samples_mkv(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
) -> (Vec<SoftSubtitleSample>, Option<SubtitleTrackConfigOut>) {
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
            let content = load_subtitle_content(&sub.source_path, registered_files);
            if content.trim().is_empty() {
                continue;
            }
            let ext = Path::new(&sub.source_path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match ext.as_str() {
                "srt" => {
                    samples.extend(parse_srt_cues(&content).into_iter().filter_map(|cue| {
                        map_subtitle_cue_to_timeline_sample(
                            clip,
                            cue.start_us,
                            cue.end_us,
                            &cue.text,
                        )
                    }));
                }
                "ass" | "ssa" => {
                    if ass_private.is_none() {
                        ass_private = codec_private_from_script(&content);
                        if ass_private.is_some() {
                            ass_codec = Some(if ext.as_str() == "ssa" {
                                SubtitleTrackCodecOut::Ssa
                            } else {
                                SubtitleTrackCodecOut::Ass
                            });
                        } else {
                            log::warn!(
                                "ASS/SSA '{}' has no styles section; cues muxed as plain text",
                                sub.source_path
                            );
                        }
                    }
                    let timed = crate::subtitles::parse_ass_content(&content, true);
                    let fields = parse_dialogue_events(&content);
                    if timed.len() == fields.len() {
                        samples.extend(timed.into_iter().zip(fields).filter_map(|(cue, event)| {
                            map_subtitle_event_to_timeline_sample(
                                clip,
                                cue.start_us,
                                cue.end_us,
                                &cue.text,
                                Some(event),
                            )
                        }));
                    } else {
                        log::warn!(
                            "ASS '{}' Dialogue count mismatch; muxing as plain text",
                            sub.source_path
                        );
                        samples.extend(timed.into_iter().filter_map(|cue| {
                            map_subtitle_cue_to_timeline_sample(
                                clip,
                                cue.start_us,
                                cue.end_us,
                                &cue.text,
                            )
                        }));
                    }
                }
                _ => {
                    samples.extend(parse_srt_cues(&content).into_iter().filter_map(|cue| {
                        map_subtitle_cue_to_timeline_sample(
                            clip,
                            cue.start_us,
                            cue.end_us,
                            &cue.text,
                        )
                    }));
                }
            }
        }
    }

    samples.sort_by_key(|s| s.start_us);

    let track = if samples.is_empty() {
        None
    } else if let (Some(codec), Some(private)) = (ass_codec, ass_private) {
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
        for sample in &mut samples {
            sample.ass_event = None;
        }
        Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
    };

    (samples, track)
}

fn collect_soft_subtitle_samples(
    project: &Project,
    registered_files: &HashMap<String, Vec<u8>>,
) -> Vec<SoftSubtitleSample> {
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

            samples.extend(
                load_subtitle_cues(&sub.source_path, registered_files)
                    .into_iter()
                    .filter_map(|cue| {
                        map_subtitle_cue_to_timeline_sample(
                            clip,
                            cue.start_us,
                            cue.end_us,
                            &cue.text,
                        )
                    }),
            );
        }
    }

    samples.sort_by_key(|s| s.start_us);
    samples
}

fn parse_srt_cues(content: &str) -> Vec<SubtitleCue> {
    crate::subtitles::parse_srt_content(content)
        .into_iter()
        .map(|cue| SubtitleCue {
            start_us: cue.start_us,
            end_us: cue.end_us,
            text: cue.text,
            ass_style: None,
        })
        .collect()
}

fn parse_ass_cues(content: &str) -> Vec<SubtitleCue> {
    let styles = crate::subtitles::ass_cue_styles(content);
    crate::subtitles::parse_ass_content(content, false)
        .into_iter()
        .map(|cue| {
            let ass_style = styles.get(&(cue.start_us, cue.end_us)).cloned();
            SubtitleCue {
                start_us: cue.start_us,
                end_us: cue.end_us,
                text: cue.text,
                ass_style,
            }
        })
        .collect()
}

fn resolve_render_settings(project: &Project) -> RenderSettings {
    let (profile_w, profile_h) = project.export_profile.resolution.dimensions();
    let (source_w, source_h) = first_video_dimensions(project);

    let width = normalize_even_dimension(if profile_w > 0 { profile_w } else { source_w }, 1920);
    let height = normalize_even_dimension(if profile_h > 0 { profile_h } else { source_h }, 1080);
    let fps = if project.export_profile.fps.is_finite() && project.export_profile.fps > 0.0 {
        project.export_profile.fps
    } else {
        30.0
    };

    RenderSettings { width, height, fps }
}

fn first_video_dimensions(project: &Project) -> (u32, u32) {
    for track in &project.timeline.tracks {
        for clip in &track.clips {
            if let ClipKind::Video(VideoClip { width, height, .. }) = &clip.kind
                && *width > 0
                && *height > 0
            {
                return (*width, *height);
            }
        }
    }

    (1920, 1080)
}

/// `Write` sink shared with the GIF encoder, which has no `into_inner` to
/// recover its writer (`image` 0.25).
struct GifSink(Arc<Mutex<Vec<u8>>>);

impl Write for GifSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut bytes = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct NoopBackend;

impl EncoderBackend for NoopBackend {
    fn name(&self) -> &'static str {
        "noop"
    }
    fn encode_frame(&mut self, _frame: &RgbaFrame) -> Result<Vec<EncodedPacket>, String> {
        Ok(Vec::new())
    }
    fn finish(&mut self) -> Result<Vec<EncodedPacket>, String> {
        Ok(Vec::new())
    }
    fn check_error(&self) -> Option<String> {
        None
    }
}

/// An encoded video frame buffered in memory.
struct BufferedFrame {
    pts_us: u64,
    /// `None` = in-order stream (H.264/HW): mux with `write_sample_at`.
    /// `Some` = decode-order AV1 packet: mux with `write_sample_with_dts_at`.
    dts_us: Option<u64>,
    data: Vec<u8>,
    is_keyframe: bool,
}

/// A chunked export state machine that processes video frames one at a time.
/// Usage: `new()` -> loop `process_chunk(1)` until `is_done()` -> `finish()`
pub struct WasmExportChunker {
    // Drop order: decode_cache before _registered_files
    decode_cache: ExportDecodeCache<'static>,
    _registered_files: Box<HashMap<String, Vec<u8>>>,

    timeline: miniter_domain::timeline::Timeline,
    format: ExportFormat,
    settings: RenderSettings,
    output_path: String,
    subtitle_mode: SubtitleMode,
    fps: f64,
    current_frame: u64,
    total_frames: u64,
    cancelled: bool,
    done: bool,
    progress: u32,
    encoder: Box<dyn EncoderBackend>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    buffered_frames: Vec<BufferedFrame>,
    seen_first_keyframe: bool,
    source_matrix: MatrixCoeffs,
    audio_encoded: Option<EncodedOpus>,
    flac_encoded: Option<EncodedFlac>,
    subtitle_samples: Vec<SoftSubtitleSample>,
    subtitle_track: Option<SubtitleTrackConfigOut>,
    gif_encoder: Option<GifEncoder<GifSink>>,
    gif_sink: Arc<Mutex<Vec<u8>>>,
    gif_emitted_cs: u64,
}

impl WasmExportChunker {
    const MAX_FRAMES_PER_CHUNK: u32 = 15;

    pub fn new(
        project: &Project,
        output_path: &str,
        registered_files: HashMap<String, Vec<u8>>,
    ) -> Result<Self, String> {
        clear_wasm_export_preview();
        let format = project.export_profile.format;
        let mut settings = resolve_render_settings(project);
        if format == ExportFormat::Gif {
            let (width, height) =
                gif_dimensions(settings.width, settings.height);
            settings.width = width;
            settings.height = height;
            settings.fps = gif_frame_rate(settings.fps);
        }

        let files_box = Box::new(registered_files);
        let files_ref: &'static HashMap<String, Vec<u8>> =
            unsafe { &*(&*files_box as *const HashMap<String, Vec<u8>>) };
        let hw_requested = project.export_profile.hardware_acceleration;
        let mut decode_cache = ExportDecodeCache::new(files_ref, hw_requested);
        decode_cache.default_width = settings.width;
        decode_cache.default_height = settings.height;

        let audio_encoded = if matches!(format, ExportFormat::Flac | ExportFormat::Gif) {
            None
        } else {
            prepare_audio_track(project, &files_box)
                .map_err(|e| format!("Audio prep failed: {e}"))?
        };
        let flac_encoded = if format == ExportFormat::Flac {
            prepare_flac_track(project, &files_box)
                .map_err(|e| format!("Audio prep failed: {e}"))?
        } else {
            None
        };
        let (subtitle_samples, subtitle_track) = if project.export_profile.subtitle_mode
            == SubtitleMode::Soft
            && format != ExportFormat::Gif
        {
                if matches!(
                    format,
                    ExportFormat::Av1Mkv | ExportFormat::Av1WebM | ExportFormat::H264Mkv
                ) {
                    // WebM collects nothing (no subtitle track); MKV paths
                    // collect styled samples + track declaration.
                    let (samples, track) = collect_soft_subtitle_samples_mkv(project, &files_box);
                    if format == ExportFormat::Av1WebM {
                        (Vec::new(), None)
                    } else {
                        (samples, track)
                    }
                } else {
                    let samples = collect_soft_subtitle_samples(project, &files_box);
                    let track = if samples.is_empty() {
                        None
                    } else {
                        Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
                    };
                    (samples, track)
                }
            } else {
                (Vec::new(), None)
            };

        let subtitle_mode = project.export_profile.subtitle_mode;

        let safe_fps = if settings.fps.is_finite() && settings.fps > 0.0 {
            settings.fps
        } else {
            30.0
        };
        let end_us = project.timeline.duration_end().as_micros().max(0);
        let total_frames = if end_us == 0 {
            1
        } else {
            (end_us as f64 * safe_fps / 1_000_000.0).ceil().max(1.0) as u64
        };

        log::warn!(
            "EXPORT_INIT: fps={} end_us={} total_frames={} tracks={} clips={}",
            safe_fps,
            end_us,
            total_frames,
            project.timeline.tracks.len(),
            project
                .timeline
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .sum::<usize>(),
        );
        for (ti, track) in project.timeline.tracks.iter().enumerate() {
            for (ci, clip) in track.clips.iter().enumerate() {
                log::warn!(
                    "  track[{}] clip[{}]: timeline_start={}us timeline_duration={}us source_start={}us source_end={}us speed={}",
                    ti,
                    ci,
                    clip.timeline_start.as_micros(),
                    clip.timeline_duration.as_micros(),
                    clip.source_start.as_micros(),
                    clip.source_end.as_micros(),
                    clip.speed,
                );
            }
        }

        let timeline = project.timeline.clone();

        let hw_requested = project.export_profile.hardware_acceleration;
        let bitrate_kbps = project.export_profile.video_bitrate_kbps.max(500);

        let (gif_encoder, gif_sink) = if format == ExportFormat::Gif {
            let sink = Arc::new(Mutex::new(Vec::new()));
            let mut encoder = GifEncoder::new_with_speed(
                GifSink(Arc::clone(&sink)),
                GIF_QUANTIZE_SPEED,
            );
            encoder
                .set_repeat(Repeat::Infinite)
                .map_err(|e| e.to_string())?;
            (Some(encoder), sink)
        } else {
            (None, Arc::new(Mutex::new(Vec::new())))
        };

        if matches!(
            format,
            ExportFormat::Opus | ExportFormat::Flac | ExportFormat::Gif
        ) {
            let audio_only = format != ExportFormat::Gif;
            return Ok(WasmExportChunker {
                decode_cache,
                _registered_files: files_box,
                timeline,
                format,
                settings,
                output_path: output_path.to_string(),
                subtitle_mode,
                fps: safe_fps,
                current_frame: 0,
                total_frames: if audio_only { 0 } else { total_frames },
                cancelled: false,
                done: audio_only,
                progress: 0,
                encoder: Box::new(NoopBackend),
                sps: Vec::new(),
                pps: Vec::new(),
                buffered_frames: Vec::new(),
                seen_first_keyframe: false,
                source_matrix: MatrixCoeffs::Bt709,
                audio_encoded,
                flac_encoded,
                subtitle_samples,
                subtitle_track,
                gif_encoder,
                gif_sink,
                gif_emitted_cs: 0,
            });
        }

        let source_matrix = sniff_source_matrix(project, &files_box);
        log::warn!("EXPORT_INIT: source_matrix={source_matrix:?}");

        let (encoder, sps, pps) = {
            let enc = create_encoder_backend(
                format,
                settings.width,
                settings.height,
                bitrate_kbps,
                settings.fps,
                hw_requested,
                source_matrix,
                project.export_profile.encode_effort,
            )?;
            let sps = Vec::new();
            let pps = Vec::new();
            (enc, sps, pps)
        };
        log::warn!("EXPORT_INIT: backend={}", encoder.name());

        Ok(WasmExportChunker {
            decode_cache,
            _registered_files: files_box,
            timeline,
            format,
            settings,
            output_path: output_path.to_string(),
            subtitle_mode,
            fps: safe_fps,
            current_frame: 0,
            total_frames,
            cancelled: false,
            done: false,
            progress: 0,
            encoder,
            sps,
            pps,
            buffered_frames: Vec::new(),
            seen_first_keyframe: false,
            source_matrix,
            audio_encoded,
            flac_encoded,
            subtitle_samples,
            subtitle_track,
            gif_encoder: None,
            gif_sink: Arc::new(Mutex::new(Vec::new())),
            gif_emitted_cs: 0,
        })
    }

    /// Process up to `max_frames` frames (one at a time, computed on-demand).
    /// Returns `Ok(Some(progress_0_100000))` if more frames remain,
    /// `Ok(None)` if all frames are done, or `Err` on failure/cancellation.
    pub fn process_chunk(&mut self, max_frames: u32) -> Result<Option<u32>, String> {
        if self.done {
            return Ok(None);
        }
        if self.cancelled {
            return Err("Export cancelled".to_string());
        }

        let end = self
            .current_frame
            .saturating_add(max_frames.max(1) as u64)
            .min(self.total_frames);
        while self.current_frame < end {
            if self.cancelled {
                return Err("Export cancelled".to_string());
            }

            let t = Timestamp::from_micros(
                (self.current_frame as f64 * 1_000_000.0 / self.fps).round() as i64,
            );
            let plan = plan_frame(
                &self.timeline,
                t,
                self.settings.width,
                self.settings.height,
                self.subtitle_mode,
            );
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

            let rgba = render_plan_to_rgba(&plan, &mut self.decode_cache)?;
            store_wasm_preview_frame(&rgba, self.settings.width, self.settings.height);
            let pts_us = plan.timestamp.as_micros();

            if self.format == ExportFormat::Gif {
                let index = self.current_frame;
                self.encode_gif_frame(rgba, index)?;
            } else {
                let frame = RgbaFrame {
                    width: self.settings.width,
                    height: self.settings.height,
                    data: rgba,
                    pts_us,
                    color_info: crate::frame::ColorInfo {
                        matrix: self.source_matrix,
                        ..Default::default()
                    },
                };
                self.encode_one_frame(&frame)?;
            }
            self.current_frame += 1;
            self.progress =
                ((self.current_frame as f64 / self.total_frames as f64) * 100_000.0) as u32;
            log::warn!(
                "EXPORT_FRAME: current_frame={}/{} pts_us={} buffered={}",
                self.current_frame,
                self.total_frames,
                pts_us,
                self.buffered_frames.len(),
            );
        }

        if self.current_frame >= self.total_frames {
            self.done = true;
            self.encoder.start_flush();
        }

        Ok(Some(self.progress.min(100_000)))
    }

    fn encode_gif_frame(&mut self, rgba: Vec<u8>, index: u64) -> Result<(), String> {
        let frame_ms = 1_000.0 / self.fps;
        let target_cs = (((index + 1) as f64 * frame_ms / 10.0).round() as u64).max(2);
        let delay_cs = target_cs.saturating_sub(self.gif_emitted_cs).max(2);
        self.gif_emitted_cs += delay_cs;
        let delay_ms = delay_cs.saturating_mul(10).min(u64::from(u32::MAX)) as u32;

        let buffer = RgbaImage::from_raw(self.settings.width, self.settings.height, rgba)
            .ok_or_else(|| "GIF frame buffer size mismatch".to_string())?;
        let frame = Frame::from_parts(buffer, 0, 0, Delay::from_numer_denom_ms(delay_ms, 1));
        let encoder = self
            .gif_encoder
            .as_mut()
            .ok_or_else(|| "GIF encoder not initialized".to_string())?;
        encoder
            .encode_frame(frame)
            .map_err(|e| format!("GIF encode failed: {e}"))
    }

    fn encode_one_frame(&mut self, frame: &RgbaFrame) -> Result<(), String> {
        let _pts = frame.pts_us.max(0) as u64;
        let packets = self.encoder.encode_frame(frame)?;

        for packet in packets {
            if packet.data.is_empty() {
                continue;
            }

            // Extract SPS/PPS from the first H.264 frame
            if matches!(self.format, ExportFormat::Mp4 | ExportFormat::H264Mkv)
                && self.sps.is_empty()
            {
                let (sps, pps) = extract_sps_pps(&packet.data)
                    .ok_or_else(|| "Could not extract SPS/PPS from H.264 stream".to_string())?;
                self.sps = sps;
                self.pps = pps;
            }

            // Strip AV1 temporal delimiters
            let sample = if matches!(
                self.format,
                ExportFormat::Av1Mp4
                    | ExportFormat::Av1Ivf
                    | ExportFormat::Av1Mkv
                    | ExportFormat::Av1WebM
            ) {
                strip_leading_temporal_delimiters(&packet.data).to_vec()
            } else {
                packet.data
            };
            if sample.is_empty() {
                continue;
            }

            if !self.seen_first_keyframe {
                if !packet.is_keyframe {
                    // Durations/ctts stay
                    // valid; do NOT renumber survivors to 0.
                    log::warn!(
                        "EXPORT_DROP_LEADING: pts_us={} dts_us={:?} len={}",
                        packet.pts_us,
                        packet.dts_us,
                        sample.len(),
                    );
                    continue;
                }
                self.seen_first_keyframe = true;
            }

            self.buffered_frames.push(BufferedFrame {
                pts_us: packet.pts_us,
                dts_us: packet.dts_us,
                data: sample,
                is_keyframe: packet.is_keyframe,
            });
        }

        Ok(())
    }

    /// Check if the encoder's async error callback fired (e.g., WebCodec not supported).
    /// Take the flush completion promise from the underlying encoder,
    /// so the FFI can await it before calling `finish()`.
    #[cfg(target_arch = "wasm32")]
    pub fn take_flush_promise(&mut self) -> Option<js_sys::Promise> {
        self.encoder.take_flush_promise()
    }

    pub fn check_hw_encoder_error(&self) -> Result<(), String> {
        if let Some(err) = self.encoder.check_error() {
            Err(err)
        } else {
            Ok(())
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn progress(&self) -> u32 {
        self.progress
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Complete the export and return the final artifact.
    pub fn finish(mut self) -> Result<WasmExportArtifact, String> {
        if self.cancelled {
            return Err("Export cancelled".to_string());
        }

        // Process any remaining frames
        while !self.done {
            self.process_chunk(Self::MAX_FRAMES_PER_CHUNK)?;
            if self.cancelled {
                return Err("Export cancelled".to_string());
            }
        }

        // Flush encoder trailing packets
        let trailing = self.encoder.finish()?;
        log::warn!(
            "EXPORT_FINISH: buffered_frames={} trailing={} total_frames={} current_frame={}",
            self.buffered_frames.len(),
            trailing.len(),
            self.total_frames,
            self.current_frame,
        );
        if !self.buffered_frames.is_empty() {
            let first = &self.buffered_frames[0];
            let last = &self.buffered_frames[self.buffered_frames.len() - 1];
            log::warn!(
                "  first: pts_us={} is_key={} data_len={}",
                first.pts_us,
                first.is_keyframe,
                first.data.len(),
            );
            log::warn!(
                "  last:  pts_us={} is_key={} data_len={}",
                last.pts_us,
                last.is_keyframe,
                last.data.len(),
            );
        }
        for p in trailing {
            if p.data.is_empty() {
                continue;
            }
            let sample = if matches!(
                self.format,
                ExportFormat::Av1Mp4
                    | ExportFormat::Av1Ivf
                    | ExportFormat::Av1Mkv
                    | ExportFormat::Av1WebM
            ) {
                strip_leading_temporal_delimiters(&p.data).to_vec()
            } else {
                p.data
            };
            if sample.is_empty() {
                continue;
            }
            self.buffered_frames.push(BufferedFrame {
                pts_us: p.pts_us,
                dts_us: p.dts_us,
                data: sample,
                is_keyframe: p.is_keyframe,
            });
        }

        let (extension, mime_type) = export_target_info(self.format)?;
        let file_name = chunker_file_name(&self.output_path, extension);

        match self.format {
            ExportFormat::Gif => {
                if self.gif_emitted_cs == 0 {
                    return Err(
                        "[LC-101] Export produced an empty file (encoder emitted no data)"
                            .to_string(),
                    );
                }
                drop(self.gif_encoder.take());
                let bytes = std::mem::take(
                    &mut *self
                        .gif_sink
                        .lock()
                        .map_err(|_| "GIF sink lock poisoned".to_string())?,
                );
                if bytes.is_empty() {
                    return Err(
                        "[LC-101] Export produced an empty file (encoder emitted no data)"
                            .to_string(),
                    );
                }
                Ok(WasmExportArtifact {
                    bytes,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            ExportFormat::Mp4 | ExportFormat::Av1Mp4 => {
                let (sps, pps) = (std::mem::take(&mut self.sps), std::mem::take(&mut self.pps));
                let video_codec = match self.format {
                    ExportFormat::Mp4 => VideoTrackCodecOut::H264,
                    _ => VideoTrackCodecOut::Av1,
                };
                let audio_track = self
                    .audio_encoded
                    .as_ref()
                    .map(|e| audio_track_config(e, e.sample_rate));
                let subtitle_track = if self.subtitle_samples.is_empty() {
                    None
                } else {
                    Some(SubtitleTrackConfigOut::mov_text(Some("und".to_string())))
                };

                let mut output = Vec::new();
                let mut muxer = Mp4Muxer::new(
                    &mut output,
                    self.settings.width,
                    self.settings.height,
                    self.settings.fps,
                    &sps,
                    &pps,
                    ContainerFormat::Mp4,
                    audio_track,
                    subtitle_track,
                    video_codec,
                    self.source_matrix,
                )
                .map_err(|e| format!("MP4 muxer init failed: {e}"))?;

                for f in &self.buffered_frames {
                    match f.dts_us {
                        // B-frame stream (AV1 SW): decode-order feed, ctts
                        // recovers display order. See `Av1Packet::dts_us`.
                        Some(dts_us) => muxer
                            .write_sample_with_dts_at(f.pts_us, dts_us, &f.data, f.is_keyframe)
                            .map_err(|e| format!("MP4 write failed: {e}"))?,
                        None => muxer
                            .write_sample_at(f.pts_us, &f.data, f.is_keyframe)
                            .map_err(|e| format!("MP4 write failed: {e}"))?,
                    }
                }

                if let Some(audio) = &self.audio_encoded {
                    let audio_packets = &audio.packets;
                    for packet in audio_packets {
                        let pts = packet.pts_us;
                        muxer
                            .write_audio_sample_at(pts, &packet.bytes)
                            .map_err(|e| format!("MP4 audio write failed: {e}"))?;
                    }
                }

                write_soft_subtitle_samples(&mut muxer, &self.subtitle_samples)
                    .map_err(|e| format!("MP4 subtitle write failed: {e}"))?;

                muxer
                    .finish()
                    .map_err(|e| format!("MP4 finalize failed: {e}"))?;
                drop(muxer);

                if output.is_empty() {
                    return Err(
                        "[LC-101] Export produced an empty file (encoder emitted no data)"
                            .to_string(),
                    );
                }
                Ok(WasmExportArtifact {
                    bytes: output,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            ExportFormat::H264Mkv | ExportFormat::Av1Mkv | ExportFormat::Av1WebM => {
                let matroska = self.format != ExportFormat::Av1WebM;
                let video_codec = match self.format {
                    ExportFormat::H264Mkv => VideoTrackCodecOut::H264,
                    _ => VideoTrackCodecOut::Av1,
                };
                let audio_track = self
                    .audio_encoded
                    .as_ref()
                    .map(|e| audio_track_config(e, e.sample_rate));
                // Track was selected at construction (ASS CodecPrivate when
                // styled); empty samples mean no track.
                let subtitle_track = if self.subtitle_samples.is_empty() {
                    None
                } else {
                    self.subtitle_track.clone()
                };

                let mut output = Vec::new();
                let mut muxer = MkvMuxer::new(
                    &mut output,
                    self.settings.width,
                    self.settings.height,
                    self.settings.fps,
                    matroska,
                    audio_track,
                    subtitle_track,
                    video_codec,
                    self.source_matrix,
                )
                .map_err(|e| format!("MKV muxer init failed: {e}"))?;

                for f in &self.buffered_frames {
                    match f.dts_us {
                        Some(dts_us) => muxer
                            .write_sample_with_dts_at(f.pts_us, dts_us, &f.data, f.is_keyframe)
                            .map_err(|e| format!("MKV write failed: {e}"))?,
                        None => muxer
                            .write_sample_at(f.pts_us, &f.data, f.is_keyframe)
                            .map_err(|e| format!("MKV write failed: {e}"))?,
                    }
                }

                if let Some(audio) = &self.audio_encoded {
                    for packet in &audio.packets {
                        muxer
                            .write_audio_sample_at(packet.pts_us, &packet.bytes)
                            .map_err(|e| format!("MKV audio write failed: {e}"))?;
                    }
                }

                write_soft_subtitle_samples_mkv(&mut muxer, &self.subtitle_samples)
                    .map_err(|e| format!("MKV subtitle write failed: {e}"))?;

                muxer
                    .finish()
                    .map_err(|e| format!("MKV finalize failed: {e}"))?;
                drop(muxer);

                if output.is_empty() {
                    return Err(
                        "[LC-101] Export produced an empty file (encoder emitted no data)"
                            .to_string(),
                    );
                }
                Ok(WasmExportArtifact {
                    bytes: output,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            ExportFormat::Av1Ivf => {
                let (fps_num, fps_den) = fps_to_rational(self.fps);

                let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
                ivf::write_ivf_header(
                    &mut cursor,
                    self.settings.width as usize,
                    self.settings.height as usize,
                    fps_num as usize,
                    fps_den as usize,
                );

                let mut packet_count: u32 = 0;
                for f in &self.buffered_frames {
                    let pts_tbn = pts_us_to_timebase(f.pts_us, fps_num, fps_den);
                    ivf::write_ivf_frame(&mut cursor, pts_tbn, &f.data);
                    packet_count = packet_count.saturating_add(1);
                }

                use std::io::{Seek, Write};
                cursor
                    .seek(std::io::SeekFrom::Start(24))
                    .map_err(|e| format!("IVF seek failed: {e}"))?;
                cursor
                    .write_all(&packet_count.to_le_bytes())
                    .map_err(|e| format!("IVF packet-count write failed: {e}"))?;

                let bytes = cursor.into_inner();
                if bytes.len() <= 32 {
                    return Err(
                        "[LC-101] Export produced an empty file (encoder emitted no data)"
                            .to_string(),
                    );
                }
                Ok(WasmExportArtifact {
                    bytes,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            ExportFormat::Opus => {
                use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

                let Some(audio) = &self.audio_encoded else {
                    return Err("No audio data to export".to_string());
                };
                let mut output = Vec::new();
                {
                    let mut muxer = MuxerBuilder::new(&mut output)
                        .audio(MuxAudioCodec::Opus, 48_000, audio.channels)
                        .with_opus_preskip(audio.preskip_48k)
                        .build_ogg()
                        .map_err(|e| format!("Ogg muxer init failed: {e}"))?;
                    for packet in &audio.packets {
                        muxer
                            .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
                            .map_err(|e| format!("Ogg write failed: {e}"))?;
                    }
                    muxer
                        .finish()
                        .map_err(|e| format!("Ogg finalize failed: {e}"))?;
                }
                Ok(WasmExportArtifact {
                    bytes: output,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            ExportFormat::Flac => {
                use muxfin::api::{AudioCodec as MuxAudioCodec, MuxerBuilder};

                let Some(flac) = &self.flac_encoded else {
                    return Err("No audio data to export".to_string());
                };
                let mut output = Vec::new();
                {
                    let mut muxer = MuxerBuilder::new(&mut output)
                        .audio(MuxAudioCodec::Flac, flac.sample_rate, flac.channels)
                        .with_flac_streaminfo(flac.streaminfo.to_vec())
                        .build_flac()
                        .map_err(|e| format!("FLAC muxer init failed: {e}"))?;
                    for packet in &flac.packets {
                        muxer
                            .write_audio(packet.pts_us as f64 / 1_000_000.0, &packet.bytes)
                            .map_err(|e| format!("FLAC write failed: {e}"))?;
                    }
                    muxer
                        .finish()
                        .map_err(|e| format!("FLAC finalize failed: {e}"))?;
                }
                Ok(WasmExportArtifact {
                    bytes: output,
                    file_name,
                    mime_type: mime_type.to_string(),
                })
            }
            _ => Err("Unsupported export format for finalization".to_string()),
        }
    }
}

fn chunker_file_name(output_path: &str, extension: &str) -> String {
    let raw = output_path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit('\\').next())
        .unwrap_or("")
        .trim();
    let mut name = sanitize_file_name(raw);
    if name.is_empty() {
        name = "export".to_string();
    }
    let expected_suffix = format!(".{extension}");
    if !name.to_ascii_lowercase().ends_with(&expected_suffix) {
        name.push_str(&expected_suffix);
    }
    name
}

fn argb_hex(rgba: [u8; 4]) -> String {
    format!("{:02X}{:02X}{:02X}{:02X}", rgba[3], rgba[0], rgba[1], rgba[2])
}

fn render_plan_to_rgba(
    plan: &RenderPlan,
    decode_cache: &mut ExportDecodeCache,
) -> Result<Vec<u8>, String> {
    let mut rgba = render_node(
        &plan.root,
        plan.width as usize,
        plan.height as usize,
        decode_cache,
    )?;
    flatten_on_black(&mut rgba);
    Ok(rgba)
}

fn node_source_pts_us(node: &RenderNode) -> i64 {
    match node {
        RenderNode::VideoFrame { source_pts, .. } => source_pts.as_micros().max(0),
        RenderNode::Masked { source, .. } => node_source_pts_us(source),
        RenderNode::Adjustment { source, .. } => node_source_pts_us(source),
        _ => 0,
    }
}

fn render_node(
    node: &RenderNode,
    width: usize,
    height: usize,
    decode_cache: &mut ExportDecodeCache,
) -> Result<Vec<u8>, String> {
    match node {
        RenderNode::VideoFrame {
            clip_id,
            source_path,
            source_pts,
            filters,
            opacity,
            blend_mode: _,
        } => {
            let frame =
                decode_cache.extract_frame(*clip_id, source_path, source_pts.as_micros().max(0))?;
            decode_cache.remember_first_decoded_video_pts(frame.pts_us);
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
                && std::path::Path::new(&overlay.style.font_family).exists()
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
            let cues = decode_cache.active_subtitle_cues(source_path, source_pts.as_micros())?;
            if cues.is_empty() {
                return Ok(transparent_rgba(width, height));
            }

            let fp = font_path.as_deref();
            let mut img = transparent_rgba(width, height);
            for cue in &cues {
                let mut subtitle_style = TextStyle {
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
                    font_family: "sans-serif".to_string(),
                    ..TextStyle::default()
                };
                if let Some(s) = &cue.ass_style {
                    let scale = height as f32 / s.playres_y.max(1.0);
                    if let Some(c) = s.color {
                        subtitle_style.color = argb_hex(c);
                    }
                    if let Some(c) = s.outline_color {
                        subtitle_style.outline_color = Some(argb_hex(c));
                    }
                    if s.outline_width > 0.0 {
                        subtitle_style.outline_width = s.outline_width * scale;
                    }
                    subtitle_style.shadow = s.shadow;
                    subtitle_style.bold = s.bold;
                    subtitle_style.italic = s.italic;
                    if let Some(fs) = s.font_size {
                        subtitle_style.font_size = (fs * scale).max(1.0);
                    }
                    if let Some((x, y)) = s.position {
                        subtitle_style.position_x = x;
                        subtitle_style.position_y = y;
                    }
                    subtitle_style.alignment = match s.alignment {
                        1 | 4 | 7 => TextAlignment::Left,
                        3 | 6 | 9 => TextAlignment::Right,
                        _ => TextAlignment::Center,
                    };
                }
                let overlay = TextOverlay {
                    text: cue.text.clone(),
                    style: subtitle_style,
                };
                let layer = render_text_overlay_with_files(
                    &overlay,
                    width,
                    height,
                    fp,
                    decode_cache.registered_files(),
                );
                alpha_over(&mut img, &layer);
            }
            filters::scale_alpha(&mut img, *opacity);
            Ok(img)
        }
        RenderNode::Stack(children) => {
            let mut canvas = transparent_rgba(width, height);
            for child in children {
                let layer = render_node(child, width, height, decode_cache)?;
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
            let bottom_img = render_node(bottom, width, height, decode_cache)?;
            let top_img = render_node(top, width, height, decode_cache)?;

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
            let mut pixels = render_node(source, width, height, decode_cache)?;
            apply_masks_to_frame(&mut pixels, width as u32, height as u32, masks);
            Ok(pixels)
        }

        RenderNode::Adjustment {
            source,
            filters,
            masks,
        } => {
            let mut base = render_node(source, width, height, decode_cache)?;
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

pub fn render_preview_frame<F>(
    project: &Project,
    timestamp_us: i64,
    width: u32,
    height: u32,
    hardware_acceleration: bool,
    ignore_crop_clip_id: Option<&str>,
    load_source: &mut F,
) -> Result<Vec<u8>, String>
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    if width == 0 || height == 0 {
        return Err("preview frame size cannot be zero".to_string());
    }

    let mut plan = plan_frame(
        &project.timeline,
        Timestamp::from_micros(timestamp_us.max(0)),
        width,
        height,
        SubtitleMode::Hard,
    );
    if let Some(clip_id) = ignore_crop_clip_id {
        miniter_render_plan::preview::strip_crop(&mut plan.root, clip_id);
    }
    let export_height = resolve_render_settings(project).height;
    if export_height > 0 {
        let text_scale = height as f32 / export_height as f32;
        miniter_render_plan::preview::scale_text_styles(&mut plan.root, text_scale);
    }

    // The decode cache persists across preview frames (keyed by the project's
    // source set): rebuilding it per frame re-opened every clip and decoded
    // from the file start on every scrub tick. Sessions own their bytes, so
    // on a cache hit the registered files are not even re-read; the files map
    // is leaked on rebuild to satisfy the cache's lifetime (bounded by
    // project switches, and the registry already holds the same bytes).
    fn preview_cache_key(project: &Project) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |hash: &mut u64, bytes: &[u8]| {
            for byte in bytes {
                *hash ^= *byte as u64;
                *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for track in &project.timeline.tracks {
            for clip in &track.clips {
                let path = match &clip.kind {
                    ClipKind::Video(video) => Some(video.source_path.as_str()),
                    ClipKind::Subtitle(sub) => Some(sub.source_path.as_str()),
                    _ => None,
                };
                if let Some(path) = path {
                    mix(&mut hash, path.as_bytes());
                    mix(&mut hash, &[0]);
                }
            }
        }
        hash
    }

    thread_local! {
        static PREVIEW_DECODE_CACHE: std::cell::RefCell<
            Option<(u64, bool, ExportDecodeCache<'static>)>,
        > = const { std::cell::RefCell::new(None) };
    }

    let mut paths: Vec<String> = Vec::new();
    miniter_render_plan::preview::collect_source_paths(&plan.root, &mut paths);
    // Include every timeline source, not just those visible at this
    // timestamp, so a later frame naming another clip still finds it.
    for track in &project.timeline.tracks {
        for clip in &track.clips {
            let path = match &clip.kind {
                ClipKind::Video(video) => Some(video.source_path.as_str()),
                ClipKind::Subtitle(sub) => Some(sub.source_path.as_str()),
                _ => None,
            };
            if let Some(path) = path {
                if !paths.iter().any(|p| p == path) {
                    paths.push(path.to_string());
                }
            }
        }
    }
    let key = preview_cache_key(project);
    PREVIEW_DECODE_CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let stale = match slot.as_ref() {
            Some((cached_key, cached_hw, cache)) => {
                *cached_key != key
                    || *cached_hw != hardware_acceleration
                    || paths.iter().any(|p| !cache.registered_files().contains_key(p))
            }
            None => true,
        };
        if stale {
            let mut files: HashMap<String, Vec<u8>> = HashMap::new();
            for path in paths {
                if let Some(bytes) = (*load_source)(&path) {
                    files.insert(path, bytes);
                }
            }
            let files: &'static HashMap<String, Vec<u8>> = Box::leak(Box::new(files));
            *slot = Some((key, hardware_acceleration, ExportDecodeCache::new(files, hardware_acceleration)));
        }
        let (_, _, decode_cache) = slot.as_mut().expect("preview cache installed above");
        decode_cache.default_width = width;
        decode_cache.default_height = height;
        render_node(&plan.root, width as usize, height as usize, decode_cache)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_chunker_produces_a_gif_artifact() {
        let mut project = Project::new("gif-test");
        project.export_profile.format = ExportFormat::Gif;

        let mut chunker =
            WasmExportChunker::new(&project, "clip.gif", HashMap::new()).expect("gif chunker");
        loop {
            match chunker.process_chunk(15).expect("gif chunk") {
                Some(_) => {}
                None => break,
            }
        }
        let artifact = chunker.finish().expect("gif artifact");

        assert_eq!(artifact.mime_type, "image/gif");
        assert!(artifact.file_name.ends_with(".gif"));
        assert!(
            artifact.bytes.starts_with(b"GIF8"),
            "artifact is not a GIF: {:?}",
            &artifact.bytes[..artifact.bytes.len().min(8)]
        );
        assert_eq!(artifact.bytes.last(), Some(&0x3B), "GIF trailer byte");
    }
}
