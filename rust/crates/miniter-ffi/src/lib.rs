use miniter_domain::clip::ClipId;
use miniter_domain::keyframe::Keyframe;
use miniter_domain::project::Project;
use miniter_usecases::commands::EditCommand;
use miniter_usecases::history;
use miniter_usecases::reducer::{self, EditorState};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

uniffi::setup_scaffolding!();

// Process-wide export state. These are global (not per-handle) by design:
// only one export runs at a time and Kotlin polls progress/cancel via these
// statics. Not suitable for concurrent exports from multiple handles.
static EXPORT_CANCELLED: AtomicBool = AtomicBool::new(false);
static EXPORT_PROGRESS: AtomicU32 = AtomicU32::new(0);

struct EditorStateHandle(Mutex<EditorState>);

impl EditorStateHandle {
    fn new(name: String) -> Self {
        Self(Mutex::new(EditorState::new(Project::new(name))))
    }

    fn from_json(json: &str) -> Result<Self, String> {
        let project = Project::from_json(json).map_err(|e| e.to_string())?;
        Ok(Self(Mutex::new(EditorState::new(project))))
    }

    fn to_json(&self) -> Result<String, String> {
        self.0
            .lock()
            .map_err(|_| "Lock poisoned".to_string())
            .and_then(|state| state.project.to_json().map_err(|e| e.to_string()))
    }

    fn dispatch(&self, command_json: &str) -> Result<bool, String> {
        let cmd: EditCommand = serde_json::from_str(command_json).map_err(|e| e.to_string())?;
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::dispatch(&mut state, cmd).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn dispatch_with_label(&self, command_json: &str, label: &str) -> Result<bool, String> {
        let cmd: EditCommand = serde_json::from_str(command_json).map_err(|e| e.to_string())?;
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::dispatch_labeled(&mut state, label.to_string(), cmd).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn begin_edit(&self, label: &str) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::begin_edit(&mut state, label.to_string());
        Ok(())
    }

    fn dispatch_open(&self, command_json: &str) -> Result<bool, String> {
        let cmd: EditCommand = serde_json::from_str(command_json).map_err(|e| e.to_string())?;
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::dispatch_open(&mut state, cmd).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn commit_edit(&self) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::commit_edit(&mut state);
        Ok(())
    }

    fn cancel_edit(&self) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::cancel_edit(&mut state).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn undo(&self) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::undo(&mut state).map_err(|e| e.to_string())
    }

    fn redo(&self) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::redo(&mut state).map_err(|e| e.to_string())
    }

    fn can_undo(&self) -> bool {
        self.0.lock().map(|s| s.history.can_undo()).unwrap_or(false)
    }

    fn can_redo(&self) -> bool {
        self.0.lock().map(|s| s.history.can_redo()).unwrap_or(false)
    }

    fn undo_label(&self) -> Option<String> {
        self.0
            .lock()
            .ok()
            .and_then(|s| s.history.undo_label().map(|v| v.to_string()))
    }

    fn redo_label(&self) -> Option<String> {
        self.0
            .lock()
            .ok()
            .and_then(|s| s.history.redo_label().map(|v| v.to_string()))
    }

    fn undo_depth(&self) -> u32 {
        self.0
            .lock()
            .map(|s| s.history.undo_depth() as u32)
            .unwrap_or(0)
    }

    fn redo_depth(&self) -> u32 {
        self.0
            .lock()
            .map(|s| s.history.redo_depth() as u32)
            .unwrap_or(0)
    }

    fn history_entries(&self) -> Vec<history::HistoryEntry> {
        self.0
            .lock()
            .map(|s| s.history.entries())
            .unwrap_or_default()
    }

    fn jump_to_history(&self, index: u32) -> Result<bool, String> {
        let mut state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        reducer::jump_to_history(&mut state, index as usize).map_err(|e| e.to_string())
    }

    fn transaction_open(&self) -> bool {
        self.0
            .lock()
            .map(|s| s.history.transaction_open())
            .unwrap_or(false)
    }

    fn validate_render_plan_at_playhead(&self, width: u32, height: u32) -> Result<String, String> {
        let state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        let plan = miniter_render_plan::render_graph::plan_frame(
            &state.project.timeline,
            state.playhead,
            width,
            height,
            state.project.export_profile.subtitle_mode,
        );
        let violations = miniter_render_plan::validate::validate_frame_plan(&plan);
        serde_json::to_string(&violations).map_err(|e| e.to_string())
    }

    fn playhead_us(&self) -> i64 {
        self.0.lock().map(|s| s.playhead.as_micros()).unwrap_or(0)
    }

    fn set_playhead_us(&self, us: i64) {
        if let Ok(mut s) = self.0.lock() {
            s.playhead = miniter_domain::time::Timestamp::from_micros(us.max(0));
        }
    }

    fn render_plan_at_playhead(&self, width: u32, height: u32) -> Result<String, String> {
        let state = self.0.lock().map_err(|_| "Lock poisoned".to_string())?;
        let plan = miniter_render_plan::render_graph::plan_frame(
            &state.project.timeline,
            state.playhead,
            width,
            height,
            state.project.export_profile.subtitle_mode,
        );
        serde_json::to_string(&plan).map_err(|e| e.to_string())
    }

    fn duration_us(&self) -> i64 {
        self.0
            .lock()
            .map(|s| s.project.timeline.duration_end().as_micros())
            .unwrap_or(0)
    }
}

pub mod preview_text;

#[cfg(not(target_arch = "wasm32"))]
mod native_ffi {
    use super::*;

    /// WASM installs console_log; native builds had no logger at all, so every
    /// engine `log::warn!`/`log::info!` was dropped. WARN+ goes to stderr,
    /// which is visible when the desktop app is started from a terminal.
    fn init_native_logging() {
        struct StderrLogger;

        impl log::Log for StderrLogger {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.level() <= log::Level::Warn
            }

            fn log(&self, record: &log::Record) {
                if self.enabled(record.metadata()) {
                    eprintln!("[miniter/{}] {}", record.level(), record.args());
                }
            }

            fn flush(&self) {}
        }

        static LOGGER: StderrLogger = StderrLogger;
        let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(log::LevelFilter::Warn));
    }

    #[derive(uniffi::Object)]
    pub struct EditorHandle(EditorStateHandle);

    #[uniffi::export]
    impl EditorHandle {
        #[uniffi::constructor]
        pub fn new(name: String) -> Self {
            init_native_logging();
            Self(EditorStateHandle::new(name))
        }

        #[uniffi::constructor]
        pub fn from_json(json: String) -> Result<Self, MiniterError> {
            EditorStateHandle::from_json(&json)
                .map(Self)
                .map_err(|e| MiniterError::Parse { detail: e })
        }

        pub fn to_json(&self) -> Result<String, MiniterError> {
            self.0
                .to_json()
                .map_err(|e| MiniterError::Serialize { detail: e })
        }

        pub fn dispatch(&self, command_json: String) -> Result<bool, MiniterError> {
            self.0
                .dispatch(&command_json)
                .map_err(|e| MiniterError::Parse { detail: e })
        }

        pub fn dispatch_with_label(
            &self,
            command_json: String,
            label: String,
        ) -> Result<bool, MiniterError> {
            self.0
                .dispatch_with_label(&command_json, &label)
                .map_err(|e| MiniterError::Parse { detail: e })
        }

        pub fn begin_edit(&self, label: String) -> Result<(), MiniterError> {
            self.0
                .begin_edit(&label)
                .map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn dispatch_open(&self, command_json: String) -> Result<bool, MiniterError> {
            self.0
                .dispatch_open(&command_json)
                .map_err(|e| MiniterError::Parse { detail: e })
        }

        pub fn commit_edit(&self) -> Result<(), MiniterError> {
            self.0
                .commit_edit()
                .map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn cancel_edit(&self) -> Result<bool, MiniterError> {
            self.0
                .cancel_edit()
                .map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn undo(&self) -> Result<bool, MiniterError> {
            self.0.undo().map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn redo(&self) -> Result<bool, MiniterError> {
            self.0.redo().map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn can_undo(&self) -> bool {
            self.0.can_undo()
        }

        pub fn can_redo(&self) -> bool {
            self.0.can_redo()
        }

        pub fn undo_label(&self) -> Option<String> {
            self.0.undo_label()
        }

        pub fn redo_label(&self) -> Option<String> {
            self.0.redo_label()
        }

        pub fn undo_depth(&self) -> u32 {
            self.0.undo_depth()
        }

        pub fn redo_depth(&self) -> u32 {
            self.0.redo_depth()
        }

        pub fn history_entries(&self) -> Vec<HistoryEntry> {
            self.0
                .history_entries()
                .into_iter()
                .map(|entry| HistoryEntry {
                    label: entry.label,
                    applied: entry.applied,
                })
                .collect()
        }

        pub fn jump_to_history(&self, index: u32) -> Result<bool, MiniterError> {
            self.0
                .jump_to_history(index)
                .map_err(|e| MiniterError::Apply { detail: e })
        }

        pub fn transaction_open(&self) -> bool {
            self.0.transaction_open()
        }

        pub fn validate_render_plan_at_playhead(
            &self,
            width: u32,
            height: u32,
        ) -> Result<String, MiniterError> {
            self.0
                .validate_render_plan_at_playhead(width, height)
                .map_err(|e| MiniterError::Serialize { detail: e })
        }

        pub fn playhead_us(&self) -> i64 {
            self.0.playhead_us()
        }

        pub fn set_playhead_us(&self, us: i64) {
            self.0.set_playhead_us(us)
        }

        pub fn render_plan_at_playhead(
            &self,
            width: u32,
            height: u32,
        ) -> Result<String, MiniterError> {
            self.0
                .render_plan_at_playhead(width, height)
                .map_err(|e| MiniterError::Serialize { detail: e })
        }

        pub fn render_preview_frame(
            &self,
            timestamp_us: i64,
            width: u32,
            height: u32,
            hardware_acceleration: bool,
            ignore_crop_clip_id: Option<String>,
        ) -> Result<FrameData, MiniterError> {
            let state = self.0.0.lock().map_err(|_| MiniterError::LockPoisoned)?;
            let rgba = miniter_media_native::export::render_preview_frame(
                &state.project,
                miniter_domain::time::Timestamp::from_micros(timestamp_us.max(0)),
                width,
                height,
                miniter_domain::export::SubtitleMode::Hard,
                hardware_acceleration,
                ignore_crop_clip_id.as_deref(),
            )
            .map_err(|e| MiniterError::from_export_error(&e))?;
            Ok(FrameData {
                width,
                height,
                rgba,
                pts_us: timestamp_us.max(0),
            })
        }

        pub fn predicted_speed_curve_duration_us(
            &self,
            clip_id: String,
            keyframes_json: String,
        ) -> Result<i64, MiniterError> {
            let keyframes: Vec<Keyframe> = serde_json::from_str(&keyframes_json)
                .map_err(|e| MiniterError::Parse { detail: e.to_string() })?;
            let id = uuid::Uuid::parse_str(clip_id.trim())
                .map_err(|e| MiniterError::Parse { detail: e.to_string() })?;
            let state = self.0.0.lock().map_err(|_| MiniterError::LockPoisoned)?;
            let clip_id = ClipId(id);
            let clip = state
                .project
                .timeline
                .track_of_clip(clip_id)
                .and_then(|track| track.clip_by_id(clip_id))
                .ok_or_else(|| MiniterError::Apply {
                    detail: format!("clip {} not found", clip_id.0),
                })?;
            let duration = reducer::timeline_duration_for_speed_keyframes(
                clip,
                &keyframes,
                clip.source_start,
                clip.source_end,
            )
            .map_err(|e| MiniterError::Apply { detail: e.to_string() })?;
            Ok(duration.as_micros())
        }

        pub fn duration_us(&self) -> i64 {
            self.0.duration_us()
        }
    }

    #[derive(uniffi::Record)]
    pub struct VideoProbeResult {
        pub duration_us: i64,
        pub width: u32,
        pub height: u32,
        pub frame_rate: f64,
        pub video_codec: String,
        pub has_audio: bool,
        pub audio_sample_rate: u32,
        pub audio_channels: u32,
        pub video_bitrate: u32,
        pub video_decoder_available: bool,
        pub hardware_acceleration_required: bool,
    }

    #[derive(uniffi::Record)]
    pub struct FrameData {
        pub width: u32,
        pub height: u32,
        pub rgba: Vec<u8>,
        pub pts_us: i64,
    }

    #[derive(uniffi::Record)]
    pub struct ProxyStatus {
        pub ready: bool,
        pub path: String,
        pub width: u32,
        pub height: u32,
        pub bytes: u64,
        pub frames: u32,
    }

    #[derive(uniffi::Record)]
    pub struct HistoryEntry {
        pub label: String,
        pub applied: bool,
    }

    #[uniffi::export]
    pub fn probe_audio(path: String) -> Result<String, MiniterError> {
        let meta = miniter_audio::probe::probe_audio(std::path::Path::new(&path)).map_err(|e| {
            MiniterError::Media {
                detail: e.to_string(),
            }
        })?;
        Ok(format!("{meta:?}"))
    }

    /// Register raw font bytes for overlay shaping, under a family alias the
    /// preview can address. Returns the alias, or None when the bytes are not a
    /// usable font.
    #[uniffi::export]
    pub fn register_preview_font(bytes: Vec<u8>) -> Option<String> {
        preview_text::register_font(&bytes)
    }

    /// Shape preview overlay text into outline commands: `[min_x f32][min_y f32]
    /// [max_x f32][max_y f32][count u32]` then `[tag u8][f32 x][f32 y]` per
    /// command, y-down, px, origin at the first line's baseline start. `align` is
    /// 0 left, 1 centre, 2 right.
    #[uniffi::export]
    pub fn shape_preview_text(
        text: String,
        family: Option<String>,
        size: f32,
        bold: bool,
        italic: bool,
        align: u8,
    ) -> Vec<u8> {
        preview_text::shape_text(
            &text,
            family.as_deref(),
            size,
            bold,
            italic,
            preview_text::PreviewTextAlign::from_code(align),
        )
    }

    #[uniffi::export]
    pub fn extract_waveform(path: String, buckets: u32) -> Result<String, MiniterError> {
        let data = miniter_audio::waveform::extract_waveform(
            std::path::Path::new(&path),
            buckets as usize,
        )
        .map_err(|e| MiniterError::Media {
            detail: e.to_string(),
        })?;
        let json: Vec<[f32; 2]> = data.peaks.iter().map(|(lo, hi)| [*lo, *hi]).collect();
        serde_json::to_string(&json).map_err(|e| MiniterError::Serialize {
            detail: e.to_string(),
        })
    }

    #[derive(uniffi::Record)]
    pub struct BeatTrackResult {
        /// Onset positions in milliseconds, ascending, debounced.
        pub onsets_ms: Vec<u64>,
        /// Per-window mean-square energy, for UI visualization.
        pub window_energy: Vec<f32>,
        pub window_ms: u32,
    }

    /// Energy-based onset detection: 20 ms RMS windows vs a ~1 s moving
    /// average, 1.4x threshold, local-max check, 200 ms debounce. Used
    /// for beat snapping and beat-aligned edits.
    #[uniffi::export]
    pub fn detect_beats(path: String) -> Result<BeatTrackResult, MiniterError> {
        let track =
            miniter_audio::beats::detect_beats(std::path::Path::new(&path)).map_err(|e| {
                MiniterError::Media {
                    detail: e.to_string(),
                }
            })?;
        Ok(BeatTrackResult {
            onsets_ms: track.onsets_ms,
            window_energy: track.window_energy,
            window_ms: track.window_ms,
        })
    }

    #[uniffi::export]
    pub fn probe_video(path: String) -> Result<VideoProbeResult, MiniterError> {
        let info =
            miniter_media_native::probe::probe_media(std::path::Path::new(&path)).map_err(|e| {
                MiniterError::Media {
                    detail: e.to_string(),
                }
            })?;

        let vs = info.video_streams.first();
        let aus = info.audio_streams.first();

        Ok(VideoProbeResult {
            duration_us: info.duration_us.unwrap_or(0),
            width: vs.map(|v| v.width).unwrap_or(0),
            height: vs.map(|v| v.height).unwrap_or(0),
            frame_rate: vs.map(|v| v.frame_rate).unwrap_or(30.0),
            video_codec: vs.map(|v| v.codec.clone()).unwrap_or_default(),
            has_audio: !info.audio_streams.is_empty(),
            audio_sample_rate: aus.map(|a| a.sample_rate).unwrap_or(0),
            audio_channels: aus.map(|a| a.channels).unwrap_or(0),
            video_bitrate: vs.map(|v| v.bitrate).unwrap_or(0),
            video_decoder_available: vs.map(|v| v.decoder_available).unwrap_or(true),
            hardware_acceleration_required: vs
                .map(|v| v.hardware_acceleration_required)
                .unwrap_or(false),
        })
    }

    #[uniffi::export]
    pub fn cancel_proxy_generation() {
        miniter_media_native::proxy::cancel_generation();
    }

    #[uniffi::export]
    pub fn set_proxy_cache_root(path: String) -> Result<(), MiniterError> {
        miniter_media_native::proxy::set_cache_root(std::path::PathBuf::from(path)).map_err(|e| {
            MiniterError::Media {
                detail: e.to_string(),
            }
        })
    }

    #[uniffi::export]
    pub fn ensure_proxy(
        path: String,
        hardware_acceleration: bool,
    ) -> Result<ProxyStatus, MiniterError> {
        use miniter_media_native::proxy::{self, ProxyOptions};

        let source = std::path::Path::new(&path);

        let not_ready = || ProxyStatus {
            ready: false,
            path: String::new(),
            width: 0,
            height: 0,
            bytes: 0,
            frames: 0,
        };

        // A usable proxy already on disk short-circuits before the probe, which
        // would otherwise re-read the container on every preview load.
        let Some(cached) = proxy::cache_path_for(source) else {
            return Ok(not_ready());
        };

        if proxy::is_proxy_fresh(source, &cached) {
            return Ok(ProxyStatus {
                ready: true,
                path: cached.to_string_lossy().into_owned(),
                width: 0,
                height: 0,
                bytes: std::fs::metadata(&cached).map(|m| m.len()).unwrap_or(0),
                frames: 0,
            });
        }

        // Sources already at or below the proxy limit gain nothing, and
        // attempting one would fail on the even-dimension check. Report
        // "no proxy" rather than raising, so callers can treat this as a
        // normal outcome and carry on with the original.
        let warrants_proxy = miniter_media_native::probe::probe_media(source)
            .ok()
            .and_then(|info| info.video_streams.first().cloned())
            .and_then(|v| {
                proxy::proxy_target_size(v.width, v.height, ProxyOptions::default().max_dimension)
            })
            .is_some();

        if !warrants_proxy {
            return Ok(not_ready());
        }

        let stats = proxy::generate_proxy(
            source,
            &cached,
            &ProxyOptions::default(),
            hardware_acceleration,
        )
        .map_err(|e| MiniterError::Media {
            detail: e.to_string(),
        })?;

        Ok(ProxyStatus {
            ready: true,
            path: cached.to_string_lossy().into_owned(),
            width: stats.width,
            height: stats.height,
            bytes: stats.bytes,
            frames: stats.frames,
        })
    }

    /// Apply the enabled masks of a clip to a finished RGBA frame, the same
    /// pass the export renderer runs. Used by the preview so masks are visible
    /// while they are edited.
    #[uniffi::export]
    pub fn apply_masks(
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        masks_json: String,
    ) -> Result<Vec<u8>, MiniterError> {
        let masks: Vec<miniter_domain::mask::MaskEffect> = serde_json::from_str(&masks_json)
            .map_err(|e| MiniterError::Parse {
                detail: format!("Invalid masks JSON: {e}"),
            })?;
        let mut pixels = rgba;
        miniter_media_native::export_shared::apply_masks_to_frame(
            &mut pixels,
            width,
            height,
            &masks,
        );
        Ok(pixels)
    }

    #[uniffi::export]
    pub fn extract_thumbnail(
        path: String,
        target_us: i64,
        hardware_acceleration: bool,
        width: u32,
        height: u32,
    ) -> Result<FrameData, MiniterError> {
        let frame = miniter_media_native::thumbnailer::extract_thumbnail_sized(
            &miniter_media_native::proxy::playback_source_for(std::path::Path::new(&path)),
            target_us,
            hardware_acceleration,
            width,
            height,
        )
        .map_err(MiniterError::from_decode_error)?;

        Ok(FrameData {
            width: frame.width,
            height: frame.height,
            rgba: frame.data,
            pts_us: frame.pts_us,
        })
    }

    #[uniffi::export]
    pub fn extract_thumbnails(
        path: String,
        count: u32,
        duration_us: i64,
        hardware_acceleration: bool,
        width: u32,
        height: u32,
    ) -> Result<Vec<FrameData>, MiniterError> {
        let frames = miniter_media_native::proxy::decode_thumbnails_for_playback_sized(
            std::path::Path::new(&path),
            count as usize,
            duration_us,
            hardware_acceleration,
            width,
            height,
        )
        .map_err(MiniterError::from_decode_error)?;

        Ok(frames
            .into_iter()
            .map(|f| FrameData {
                width: f.width,
                height: f.height,
                rgba: f.data,
                pts_us: f.pts_us,
            })
            .collect())
    }

    #[uniffi::export]
    pub fn export_project_json(
        project_json: String,
        output_path: String,
    ) -> Result<bool, MiniterError> {
        init_native_logging();
        EXPORT_CANCELLED.store(false, Ordering::SeqCst);
        EXPORT_PROGRESS.store(0, Ordering::SeqCst);

        let mut project = Project::from_json(&project_json).map_err(|e| MiniterError::Parse {
            detail: e.to_string(),
        })?;
        project.export_profile.output_path = output_path.clone();

        match miniter_media_native::export::export_project(
            &project,
            std::path::Path::new(&output_path),
            || EXPORT_CANCELLED.load(Ordering::SeqCst),
            |pct| EXPORT_PROGRESS.store(pct, Ordering::SeqCst),
        ) {
            Ok(()) => match std::fs::metadata(&output_path) {
                Ok(meta) if meta.len() > 0 => Ok(true),
                Ok(_) => Err(MiniterError::with_code(
                    miniter_audio::loudness::ErrorCode::EncodeFailed,
                    "Export produced an empty file (encoder emitted no data)",
                )),
                Err(e) => Err(MiniterError::with_code(
                    miniter_audio::loudness::ErrorCode::OutputWriteFailed,
                    format!("Export finished but output is missing: {e}"),
                )),
            },
            Err(miniter_media_native::export::ExportError::Cancelled) => {
                // The muxer was dropped without a finalise call, so whatever is
                // at the output path is a truncated file with no index. Leaving
                // it there looks to the user like a successful export.
                let _ = std::fs::remove_file(&output_path);
                Err(MiniterError::Cancelled)
            }
            Err(e) => Err(MiniterError::from_export_error(&e)),
        }
    }

    #[uniffi::export]
    pub fn hardware_probe_status() -> String {
        miniter_media_native::hardware_probe()
            .map(|(status, _)| status)
            .unwrap_or_default()
    }

    #[uniffi::export]
    pub fn hardware_probe_codecs() -> Vec<String> {
        miniter_media_native::hardware_probe()
            .map(|(_, codecs)| codecs)
            .unwrap_or_default()
    }

    /// Hardware video counters so far: frames/sessions the platform decoder and
    /// encoder handled, streams it declined, and mid-stream fallbacks. Empty
    /// before anything ran on hardware.
    #[uniffi::export]
    pub fn hardware_stats() -> String {
        miniter_media_native::hw_stats::stats()
            .summary()
            .unwrap_or_default()
    }

    #[uniffi::export]
    pub fn export_progress() -> u32 {
        EXPORT_PROGRESS.load(Ordering::SeqCst)
    }

    #[uniffi::export]
    pub fn cancel_export() {
        EXPORT_CANCELLED.store(true, Ordering::SeqCst);
    }

    #[uniffi::export]
    pub fn clear_export_preview() {
        miniter_media_native::export::clear_export_preview();
    }

    #[uniffi::export]
    pub fn was_export_hardware_accelerated() -> bool {
        !miniter_media_native::was_hardware_fallback()
    }

    #[uniffi::export]
    pub fn subtitle_text_at(path: String, timestamp_us: i64) -> Option<String> {
        miniter_media_native::export_shared::subtitle_text_at(&path, timestamp_us)
    }

    #[uniffi::export]
    pub fn export_preview_frame() -> Option<FrameData> {
        let (width, height, rgba) = miniter_media_native::export::peek_export_preview()?;
        Some(FrameData {
            width,
            height,
            rgba,
            pts_us: 0,
        })
    }
}

#[cfg(target_arch = "wasm32")]
mod web_ffi {
    use super::*;
    use base64::Engine as _;
    use js_sys::{Array, Uint8Array};
    use miniter_media_native::frame::RgbaFrame;
    use serde::{Deserialize, Serialize};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io::Cursor;
    use std::sync::LazyLock;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::*;
    use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, Url};

    #[wasm_bindgen(start)]
    pub fn init() {
        console_error_panic_hook::set_once();
        let _ = console_log::init_with_level(log::Level::Warn);
    }

    #[derive(Clone)]
    struct RegisteredFile {
        bytes: Vec<u8>,
        extension_hint: Option<String>,
    }

    static REGISTERED_FILES: LazyLock<Mutex<HashMap<String, RegisteredFile>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn get_registered_file(path: &str) -> Option<RegisteredFile> {
        REGISTERED_FILES
            .lock()
            .ok()
            .and_then(|files| files.get(path).cloned())
    }

    #[wasm_bindgen(js_name = registerFile)]
    pub fn register_file(path: String, bytes_base64: String, extension: Option<String>) -> bool {
        let decoded = match base64::engine::general_purpose::STANDARD.decode(bytes_base64) {
            Ok(bytes) => bytes,
            Err(_) => return false,
        };
        if let Ok(mut files) = REGISTERED_FILES.lock() {
            files.insert(
                path,
                RegisteredFile {
                    bytes: decoded,
                    extension_hint: extension
                        .map(|e| e.trim().trim_start_matches('.').to_lowercase())
                        .filter(|e| !e.is_empty()),
                },
            );
            return true;
        }
        false
    }

    #[wasm_bindgen]
    pub struct WasmEditorHandle(EditorStateHandle);

    #[wasm_bindgen]
    impl WasmEditorHandle {
        #[wasm_bindgen(constructor)]
        pub fn new(name: String) -> WasmEditorHandle {
            WasmEditorHandle(EditorStateHandle::new(name))
        }

        #[wasm_bindgen(js_name = fromJson)]
        pub fn from_json(json: String) -> Result<WasmEditorHandle, JsValue> {
            EditorStateHandle::from_json(&json)
                .map(WasmEditorHandle)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))
        }

        #[wasm_bindgen(js_name = toJson)]
        pub fn to_json(&self) -> Result<String, JsValue> {
            self.0
                .to_json()
                .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
        }

        pub fn dispatch(&self, command_json: String) -> Result<bool, JsValue> {
            self.0
                .dispatch(&command_json)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))
        }

        #[wasm_bindgen(js_name = dispatchWithLabel)]
        pub fn dispatch_with_label(
            &self,
            command_json: String,
            label: String,
        ) -> Result<bool, JsValue> {
            self.0
                .dispatch_with_label(&command_json, &label)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))
        }

        #[wasm_bindgen(js_name = beginEdit)]
        pub fn begin_edit(&self, label: String) -> Result<(), JsValue> {
            self.0
                .begin_edit(&label)
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        #[wasm_bindgen(js_name = dispatchOpen)]
        pub fn dispatch_open(&self, command_json: String) -> Result<bool, JsValue> {
            self.0
                .dispatch_open(&command_json)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))
        }

        #[wasm_bindgen(js_name = commitEdit)]
        pub fn commit_edit(&self) -> Result<(), JsValue> {
            self.0
                .commit_edit()
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        #[wasm_bindgen(js_name = cancelEdit)]
        pub fn cancel_edit(&self) -> Result<bool, JsValue> {
            self.0
                .cancel_edit()
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        pub fn undo(&self) -> Result<bool, JsValue> {
            self.0
                .undo()
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        pub fn redo(&self) -> Result<bool, JsValue> {
            self.0
                .redo()
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        #[wasm_bindgen(js_name = canUndo)]
        pub fn can_undo(&self) -> bool {
            self.0.can_undo()
        }

        #[wasm_bindgen(js_name = canRedo)]
        pub fn can_redo(&self) -> bool {
            self.0.can_redo()
        }

        #[wasm_bindgen(js_name = undoLabel)]
        pub fn undo_label(&self) -> Option<String> {
            self.0.undo_label()
        }

        #[wasm_bindgen(js_name = redoLabel)]
        pub fn redo_label(&self) -> Option<String> {
            self.0.redo_label()
        }

        #[wasm_bindgen(js_name = undoDepth)]
        pub fn undo_depth(&self) -> u32 {
            self.0.undo_depth()
        }

        #[wasm_bindgen(js_name = redoDepth)]
        pub fn redo_depth(&self) -> u32 {
            self.0.redo_depth()
        }

        #[wasm_bindgen(js_name = historyEntries)]
        pub fn history_entries(&self) -> Result<String, JsValue> {
            serde_json::to_string(&self.0.history_entries())
                .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
        }

        #[wasm_bindgen(js_name = jumpToHistory)]
        pub fn jump_to_history(&self, index: u32) -> Result<bool, JsValue> {
            self.0
                .jump_to_history(index)
                .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))
        }

        #[wasm_bindgen(js_name = transactionOpen)]
        pub fn transaction_open(&self) -> bool {
            self.0.transaction_open()
        }

        #[wasm_bindgen(js_name = validateRenderPlanAtPlayhead)]
        pub fn validate_render_plan_at_playhead(
            &self,
            width: u32,
            height: u32,
        ) -> Result<String, JsValue> {
            self.0
                .validate_render_plan_at_playhead(width, height)
                .map_err(|e| JsValue::from_str(&format!("Serialize error: {e}")))
        }

        #[wasm_bindgen(js_name = playheadUs)]
        pub fn playhead_us(&self) -> f64 {
            self.0.playhead_us() as f64
        }

        #[wasm_bindgen(js_name = setPlayheadUs)]
        pub fn set_playhead_us(&self, us: f64) {
            self.0.set_playhead_us(us as i64)
        }

        #[wasm_bindgen(js_name = renderPlanAtPlayhead)]
        pub fn render_plan_at_playhead(&self, width: u32, height: u32) -> Result<String, JsValue> {
            self.0
                .render_plan_at_playhead(width, height)
                .map_err(|e| JsValue::from_str(&format!("Serialize error: {e}")))
        }

        /// Frame bytes: `[width u32 LE][height u32 LE][rgba]`. The base64 JSON
        /// envelope costs 4/3 the pixels and a JSON parse per preview frame, so
        /// this is the transport the Kotlin side uses.
        #[wasm_bindgen(js_name = renderPreviewFrameBytes)]
        pub fn render_preview_frame_bytes(
            &self,
            timestamp_us: f64,
            width: u32,
            height: u32,
            hardware_acceleration: bool,
            ignore_crop_clip_id: Option<String>,
        ) -> Result<Uint8Array, JsValue> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&width.to_le_bytes());
            bytes.extend_from_slice(&height.to_le_bytes());
            bytes.extend_from_slice(&self.render_preview_frame_rgba(
                timestamp_us,
                width,
                height,
                hardware_acceleration,
                ignore_crop_clip_id,
            )?);
            Ok(Uint8Array::from(&bytes[..]))
        }

        /// The same frame in the base64 JSON envelope, for callers that want it.
        #[wasm_bindgen(js_name = renderPreviewFrame)]
        pub fn render_preview_frame(
            &self,
            timestamp_us: f64,
            width: u32,
            height: u32,
            hardware_acceleration: bool,
            ignore_crop_clip_id: Option<String>,
        ) -> Result<String, JsValue> {
            let rgba = self.render_preview_frame_rgba(
                timestamp_us,
                width,
                height,
                hardware_acceleration,
                ignore_crop_clip_id,
            )?;
            let frame = WasmFrameData {
                width,
                height,
                rgba_base64: base64::engine::general_purpose::STANDARD.encode(rgba),
                pts_us: timestamp_us as i64,
            };
            serde_json::to_string(&frame)
                .map_err(|e| JsValue::from_str(&format!("Serialize error: {e}")))
        }

        fn render_preview_frame_rgba(
            &self,
            timestamp_us: f64,
            width: u32,
            height: u32,
            hardware_acceleration: bool,
            ignore_crop_clip_id: Option<String>,
        ) -> Result<Vec<u8>, JsValue> {
            let state = self.0.0.lock().map_err(|_| JsValue::from_str("Lock poisoned"))?;
            let ignore_crop_clip_id = ignore_crop_clip_id.filter(|id| !id.is_empty());
            miniter_media_native::wasm_export::render_preview_frame(
                &state.project,
                timestamp_us as i64,
                width,
                height,
                hardware_acceleration,
                ignore_crop_clip_id.as_deref(),
                &mut registered_file_content,
            )
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))
        }

        /// Register raw font bytes for overlay shaping (see the native twin).
        /// Font bytes arrive base64, the convention every other byte-carrying
        /// wasm entry point here uses.
        #[wasm_bindgen(js_name = registerPreviewFont)]
        pub fn register_preview_font(&self, bytes_base64: String) -> Option<String> {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(bytes_base64)
                .ok()?;
            preview_text::register_font(&bytes)
        }

        /// Shape preview overlay text into outline commands (see the native twin).
        /// Shaping cannot fail: an unusable input yields an empty stream, so the
        /// return is the bytes themselves rather than a Result the host must
        /// distinguish from an error.
        #[wasm_bindgen(js_name = shapePreviewText)]
        pub fn shape_preview_text(
            &self,
            text: String,
            family: Option<String>,
            size: f64,
            bold: bool,
            italic: bool,
            align: u8,
        ) -> Uint8Array {
            let stream = preview_text::shape_text(
                &text,
                family.as_deref(),
                size as f32,
                bold,
                italic,
                preview_text::PreviewTextAlign::from_code(align),
            );
            Uint8Array::from(&stream[..])
        }

        #[wasm_bindgen(js_name = predictedSpeedCurveDurationUs)]
        pub fn predicted_speed_curve_duration_us(
            &self,
            clip_id: String,
            keyframes_json: String,
        ) -> Result<f64, JsValue> {
            let keyframes: Vec<Keyframe> = serde_json::from_str(&keyframes_json)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))?;
            let id = uuid::Uuid::parse_str(clip_id.trim())
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))?;
            let state = self.0.0.lock().map_err(|_| JsValue::from_str("Lock poisoned"))?;
            let clip_id = ClipId(id);
            let clip = state
                .project
                .timeline
                .track_of_clip(clip_id)
                .and_then(|track| track.clip_by_id(clip_id))
                .ok_or_else(|| JsValue::from_str(&format!("Clip {} not found", clip_id.0)))?;
            let duration = reducer::timeline_duration_for_speed_keyframes(
                clip,
                &keyframes,
                clip.source_start,
                clip.source_end,
            )
            .map_err(|e| JsValue::from_str(&format!("Apply error: {e}")))?;
            Ok(duration.as_micros() as f64)
        }

        #[wasm_bindgen(js_name = durationUs)]
        pub fn duration_us(&self) -> f64 {
            self.0.duration_us() as f64
        }
    }

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WasmVideoProbeResult {
        duration_us: i64,
        width: u32,
        height: u32,
        frame_rate: f64,
        video_codec: String,
        has_audio: bool,
        audio_sample_rate: u32,
        audio_channels: u32,
        video_bitrate: u32,
        video_decoder_available: bool,
        hardware_acceleration_required: bool,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WasmFrameData {
        width: u32,
        height: u32,
        rgba_base64: String,
        pts_us: i64,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct WasmBeatTrackResult {
        onsets_ms: Vec<u64>,
        window_energy: Vec<f32>,
        window_ms: u32,
    }

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]

    struct WasmExportPayload {
        ok: bool,
        bytes_base64: String,
        file_name: String,
        mime_type: String,
    }

    fn encode_frame(frame: RgbaFrame) -> WasmFrameData {
        WasmFrameData {
            width: frame.width,
            height: frame.height,
            rgba_base64: base64::engine::general_purpose::STANDARD.encode(frame.data),
            pts_us: frame.pts_us,
        }
    }

    #[wasm_bindgen(js_name = probeAudio)]
    pub fn probe_audio(path: String) -> Result<String, JsValue> {
        let meta = if let Some(file) = get_registered_file(&path) {
            miniter_audio::probe::probe_audio_bytes(&file.bytes, file.extension_hint.as_deref())
        } else {
            miniter_audio::probe::probe_audio(std::path::Path::new(&path))
        }
        .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;

        serde_json::to_string(&serde_json::json!({
            "codec": meta.codec,
            "sampleRate": meta.sample_rate,
            "channels": meta.channels,
            "durationUs": meta.duration_us,
        }))
        .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    #[wasm_bindgen(js_name = extractWaveform)]
    pub fn extract_waveform(path: String, buckets: u32) -> Result<String, JsValue> {
        let data = if let Some(file) = get_registered_file(&path) {
            miniter_audio::waveform::extract_waveform_bytes(
                &file.bytes,
                buckets as usize,
                file.extension_hint.as_deref(),
            )
        } else {
            miniter_audio::waveform::extract_waveform(std::path::Path::new(&path), buckets as usize)
        }
        .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;

        let json: Vec<[f32; 2]> = data.peaks.iter().map(|(lo, hi)| [*lo, *hi]).collect();
        serde_json::to_string(&json)
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    /// WASM twin of the native `detect_beats`: onset detection over a
    /// registered in-memory file (browser picks have no fs path).
    #[wasm_bindgen(js_name = detectBeats)]
    pub fn detect_beats(path: String) -> Result<String, JsValue> {
        let track = if let Some(file) = get_registered_file(&path) {
            miniter_audio::beats::detect_beats_bytes(&file.bytes, file.extension_hint.as_deref())
        } else {
            miniter_audio::beats::detect_beats(std::path::Path::new(&path))
        }
        .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;

        let payload = WasmBeatTrackResult {
            onsets_ms: track.onsets_ms,
            window_energy: track.window_energy,
            window_ms: track.window_ms,
        };
        serde_json::to_string(&payload)
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    #[wasm_bindgen(js_name = probeVideo)]
    pub fn probe_video(path: String) -> Result<String, JsValue> {
        if let Some(file) = get_registered_file(&path) {
            probe_video_bytes(&file.bytes, file.extension_hint.as_deref())
        } else {
            probe_video_path(std::path::Path::new(&path))
        }
    }

    fn probe_video_path(path: &std::path::Path) -> Result<String, JsValue> {
        let info = miniter_media_native::probe::probe_media(path)
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;
        serde_json::to_string(&to_wasm_probe_result(&info))
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    fn probe_video_bytes(bytes: &[u8], ext_hint: Option<&str>) -> Result<String, JsValue> {
        let info = miniter_media_native::probe::probe_media_bytes(bytes, ext_hint)
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;
        serde_json::to_string(&to_wasm_probe_result(&info))
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    fn to_wasm_probe_result(info: &miniter_media_native::MediaInfo) -> WasmVideoProbeResult {
        let vs = info.video_streams.first();
        let aus = info.audio_streams.first();
        WasmVideoProbeResult {
            duration_us: info.duration_us.unwrap_or(0),
            width: vs.map(|v| v.width).unwrap_or(0),
            height: vs.map(|v| v.height).unwrap_or(0),
            frame_rate: vs.map(|v| v.frame_rate).unwrap_or(30.0),
            video_codec: vs.map(|v| v.codec.clone()).unwrap_or_default(),
            has_audio: !info.audio_streams.is_empty(),
            audio_sample_rate: aus.map(|a| a.sample_rate).unwrap_or(0),
            audio_channels: aus.map(|a| a.channels).unwrap_or(0),
            video_bitrate: vs.map(|v| v.bitrate).unwrap_or(0),
            video_decoder_available: vs.map(|v| v.decoder_available).unwrap_or(true),
            hardware_acceleration_required: vs
                .map(|v| v.hardware_acceleration_required)
                .unwrap_or(false),
        }
    }

    async fn yield_to_js() {
        let has_window = web_sys::window().is_some();
        if !has_window {
            // Not in a browser -> skip yielding.
            return;
        }
        if let Err(e) = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::new(
            &mut |resolve: js_sys::Function, _reject: js_sys::Function| {
                let _ = web_sys::window().and_then(|w| {
                    w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 0)
                        .ok()
                });
            },
        ))
        .await
        {
            let msg = format!("yield_to_js failed: {e:?}");
            log::warn!("{msg}");
        }
    }

    #[wasm_bindgen(js_name = applyMasks)]
    pub fn apply_masks(
        rgba_base64: String,
        width: u32,
        height: u32,
        masks_json: String,
    ) -> Result<String, JsValue> {
        use base64::Engine as _;
        let mut pixels = base64::engine::general_purpose::STANDARD
            .decode(rgba_base64)
            .map_err(|e| JsValue::from_str(&format!("Invalid base64: {e}")))?;
        let masks: Vec<miniter_domain::mask::MaskEffect> = serde_json::from_str(&masks_json)
            .map_err(|e| JsValue::from_str(&format!("Invalid masks JSON: {e}")))?;
        miniter_media_native::export_shared::apply_masks_to_frame(
            &mut pixels,
            width,
            height,
            &masks,
        );
        Ok(base64::engine::general_purpose::STANDARD.encode(&pixels))
    }

    #[wasm_bindgen(js_name = extractThumbnail)]
    pub async fn extract_thumbnail(
        path: String,
        target_us: f64,
        hardware_acceleration: bool,
        width: f64,
        height: f64,
    ) -> Result<String, JsValue> {
        let frame = match extract_thumbnail_inner(&path, target_us, hardware_acceleration).await {
            Ok(f) => f,
            Err(_) if hardware_acceleration => {
                miniter_media_native::HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
                extract_thumbnail_inner(&path, target_us, false).await?
            }
            Err(e) => return Err(e),
        };
        let frame = miniter_media_native::thumbnailer::downscale_to_fit(
            &frame,
            width.max(0.0) as u32,
            height.max(0.0) as u32,
        );

        serde_json::to_string(&encode_frame(frame))
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    async fn extract_thumbnail_inner(
        path: &str,
        target_us: f64,
        hardware_acceleration: bool,
    ) -> Result<RgbaFrame, JsValue> {
        if let Some(file) = get_registered_file(path) {
            if miniter_audio::util::is_image_extension(file.extension_hint.as_deref()) {
                return miniter_media_native::thumbnailer::load_image_bytes_as_frame(&file.bytes)
                    .map_err(|e| JsValue::from_str(&format!("Media error: {e}")));
            }
            let size = file.bytes.len() as u64;
            let reader = Cursor::new(file.bytes);
            let mut session = miniter_media_native::decoder::VideoDecodeSession::from_reader(
                reader,
                size,
                hardware_acceleration,
            )
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;
            let mut last_frame: Option<RgbaFrame> = None;
            loop {
                yield_to_js().await;
                match session
                    .next_frame()
                    .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?
                {
                    Some(frame) => {
                        if frame.pts_us >= target_us as i64 {
                            return Ok(frame);
                        }
                        last_frame = Some(frame);
                    }
                    None if session.is_eos() => {
                        return last_frame
                            .ok_or_else(|| JsValue::from_str("Media error: No video stream"));
                    }
                    None => {
                        // Decoder not ready yet; yield and retry.
                    }
                }
            }
        } else {
            miniter_media_native::thumbnailer::extract_thumbnail(
                std::path::Path::new(path),
                target_us as i64,
                hardware_acceleration,
            )
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))
        }
    }

    #[wasm_bindgen(js_name = extractThumbnails)]
    pub async fn extract_thumbnails(
        path: String,
        count: u32,
        duration_us: f64,
        hardware_acceleration: bool,
        width: f64,
        height: f64,
    ) -> Result<String, JsValue> {
        let frames = match extract_thumbnails_inner(
            &path,
            count,
            duration_us,
            hardware_acceleration,
        )
        .await
        {
            Ok(f) => f,
            Err(_) if hardware_acceleration => {
                miniter_media_native::HARDWARE_FALLBACK_OCCURRED.store(true, Ordering::SeqCst);
                extract_thumbnails_inner(&path, count, duration_us, false).await?
            }
            Err(e) => return Err(e),
        };

        let max_w = width.max(0.0) as u32;
        let max_h = height.max(0.0) as u32;
        let mapped: Vec<WasmFrameData> = frames
            .iter()
            .map(|f| miniter_media_native::thumbnailer::downscale_to_fit(f, max_w, max_h))
            .map(|f| encode_frame(f))
            .collect();
        serde_json::to_string(&mapped)
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    async fn extract_thumbnails_inner(
        path: &str,
        count: u32,
        duration_us: f64,
        hardware_acceleration: bool,
    ) -> Result<Vec<RgbaFrame>, JsValue> {
        if let Some(file) = get_registered_file(path) {
            let count_usize = count as usize;
            let duration_i64 = duration_us as i64;
            let targets =
                miniter_media_native::thumbnailer::thumbnail_targets(count_usize, duration_i64);
            if targets.is_empty() {
                return Ok(Vec::new());
            }
            if miniter_audio::util::is_image_extension(file.extension_hint.as_deref()) {
                let frame =
                    miniter_media_native::thumbnailer::load_image_bytes_as_frame(&file.bytes)
                        .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;
                return Ok(vec![frame; count_usize.max(1)]);
            }
            let size = file.bytes.len() as u64;
            let reader = Cursor::new(file.bytes);
            let mut session = miniter_media_native::decoder::VideoDecodeSession::from_reader(
                reader,
                size,
                hardware_acceleration,
            )
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?;

            let mut results = Vec::with_capacity(count as usize);
            let mut target_idx = 0usize;
            let mut last_frame: Option<RgbaFrame> = None;

            loop {
                if target_idx >= targets.len() {
                    break;
                }
                yield_to_js().await;
                match session
                    .next_frame()
                    .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))?
                {
                    Some(frame) => {
                        while target_idx < targets.len() && frame.pts_us >= targets[target_idx] {
                            results.push(frame.clone());
                            target_idx += 1;
                        }
                        last_frame = Some(frame);
                    }
                    None if session.is_eos() => {
                        if let Some(ref f) = last_frame {
                            while results.len() < count as usize {
                                results.push(f.clone());
                            }
                        }
                        break;
                    }
                    None => {}
                }
            }
            Ok(results)
        } else {
            miniter_media_native::thumbnailer::extract_thumbnails(
                std::path::Path::new(path),
                count as usize,
                duration_us as i64,
                hardware_acceleration,
            )
            .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))
        }
    }

    fn run_wasm_export(
        project_json: String,
        output_path: String,
    ) -> Result<miniter_media_native::wasm_export::WasmExportArtifact, JsValue> {
        EXPORT_CANCELLED.store(false, Ordering::SeqCst);
        EXPORT_PROGRESS.store(0, Ordering::SeqCst);

        let mut project = Project::from_json(&project_json)
            .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))?;
        project.export_profile.output_path = output_path.clone();

        let files_map: HashMap<String, Vec<u8>> = REGISTERED_FILES
            .lock()
            .map_err(|_| JsValue::from_str("Lock poisoned"))?
            .iter()
            .map(|(path, file)| (path.clone(), file.bytes.clone()))
            .collect();

        miniter_media_native::wasm_export::export_project_to_bytes(
            &project,
            &output_path,
            &files_map,
            || EXPORT_CANCELLED.load(Ordering::Relaxed),
            |pct| EXPORT_PROGRESS.store(pct, Ordering::SeqCst),
        )
        .map_err(|e| JsValue::from_str(&format!("Media error: {e}")))
    }

    fn trigger_download(blob_url: &str, file_name: &str) -> Result<(), JsValue> {
        let window = web_sys::window().ok_or_else(|| JsValue::from_str("Missing window"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("Missing document"))?;
        let body = document
            .body()
            .ok_or_else(|| JsValue::from_str("Missing body"))?;

        let a = document.create_element("a")?;
        let a = a.dyn_into::<HtmlAnchorElement>()?;
        a.set_href(blob_url);
        a.set_download(file_name);
        a.style().set_property("display", "none")?;
        body.append_child(&a)?;
        a.click();
        body.remove_child(&a)?;
        Ok(())
    }

    #[wasm_bindgen(js_name = exportProjectJson)]
    pub fn export_project_json(project_json: String, output_path: String) -> Result<bool, JsValue> {
        let artifact = run_wasm_export(project_json, output_path)?;
        let data = Uint8Array::from(artifact.bytes.as_slice());
        let parts = Array::new();
        parts.push(&data);
        let bag = BlobPropertyBag::new();
        bag.set_type(&artifact.mime_type);
        let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag)?;
        let url = Url::create_object_url_with_blob(&blob)?;
        trigger_download(&url, &artifact.file_name)?;
        Url::revoke_object_url(&url)?;
        Ok(true)
    }

    #[wasm_bindgen(js_name = exportProjectBlob)]
    pub fn export_project_blob(
        project_json: String,
        output_path: String,
    ) -> Result<String, JsValue> {
        let artifact = run_wasm_export(project_json, output_path)?;
        let payload = WasmExportPayload {
            ok: true,
            bytes_base64: base64::engine::general_purpose::STANDARD.encode(&artifact.bytes),
            file_name: artifact.file_name,
            mime_type: artifact.mime_type,
        };
        serde_json::to_string(&payload)
            .map_err(|e| JsValue::from_str(&format!("Serialization error: {e}")))
    }

    #[wasm_bindgen(js_name = exportProgress)]
    pub fn export_progress() -> u32 {
        EXPORT_PROGRESS.load(Ordering::SeqCst)
    }

    #[wasm_bindgen(js_name = cancelExport)]
    pub fn cancel_export() {
        EXPORT_CANCELLED.store(true, Ordering::SeqCst);
    }

    #[wasm_bindgen(js_name = clearExportPreview)]
    pub fn clear_export_preview() {
        miniter_media_native::wasm_export::clear_wasm_export_preview();
    }

    #[wasm_bindgen(js_name = exportPreviewFrame)]
    pub fn export_preview_frame() -> String {
        let Some((width, height, rgba)) =
            miniter_media_native::wasm_export::peek_wasm_export_preview()
        else {
            return "null".to_string();
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&rgba);
        serde_json::json!({
            "width": width,
            "height": height,
            "rgbaBase64": encoded,
        })
        .to_string()
    }

    fn registered_file_content(path: &str) -> Option<Vec<u8>> {
        REGISTERED_FILES
            .lock()
            .ok()
            .and_then(|files| files.get(path).cloned())
            .map(|f| f.bytes)
    }

    #[wasm_bindgen(js_name = subtitleTextAt)]
    pub fn subtitle_text_at(path: String, timestamp_us: f64) -> Option<String> {
        let path = std::path::Path::new(&path);
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        let bytes = registered_file_content(path.to_str()?)?;
        let content = String::from_utf8(bytes).ok()?;
        match ext.as_str() {
            "srt" => miniter_media_native::export_shared::subtitle_text_at_from_srt(
                &content,
                timestamp_us as i64,
            ),
            "ass" | "ssa" => miniter_media_native::export_shared::subtitle_text_at_from_ass(
                &content,
                timestamp_us as i64,
            ),
            _ => None,
        }
    }

    fn registered_file_to_blob_url(path: &str) -> Result<String, JsValue> {
        let files = REGISTERED_FILES
            .lock()
            .map_err(|_| JsValue::from_str("Lock poisoned"))?;
        let Some(file) = files.get(path) else {
            return Err(JsValue::from_str("File not registered"));
        };
        let data = Uint8Array::from(file.bytes.as_slice());
        let parts = Array::new();
        parts.push(&data);
        let mime = file
            .extension_hint
            .as_deref()
            .map(guess_mime_type_from_extension)
            .unwrap_or("application/octet-stream");
        let bag = BlobPropertyBag::new();
        bag.set_type(mime);
        let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag)?;
        Url::create_object_url_with_blob(&blob)
    }

    fn guess_mime_type_from_extension(ext: &str) -> &'static str {
        match ext
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "mp4" => "video/mp4",
            "mov" => "video/quicktime",
            "webm" => "video/webm",
            "mkv" => "video/x-matroska",
            "m4v" => "video/x-m4v",
            "avi" => "video/x-msvideo",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "ogg" => "audio/ogg",
            "flac" => "audio/flac",
            "aac" => "audio/aac",
            "m4a" => "audio/mp4",
            _ => "application/octet-stream",
        }
    }

    #[wasm_bindgen(js_name = mediaBlobUrl)]
    pub fn media_blob_url(path: String) -> Result<String, JsValue> {
        registered_file_to_blob_url(&path)
    }

    #[wasm_bindgen(js_name = revokeBlobUrl)]
    pub fn revoke_blob_url(url: String) -> Result<(), JsValue> {
        Url::revoke_object_url(&url)
    }

    /// Probes whether the browser's WebCodecs VideoDecoder can use
    /// `hardwareAcceleration: "prefer-hardware"` for common codecs.
    #[wasm_bindgen(js_name = isWebCodecsHardwareAccelerated)]
    pub async fn is_web_codecs_hardware_accelerated() -> bool {
        use baabaabaabaabababbababbaa::platform::wasm::WebCodecsHost;
        use baabaabaabaabababbababbaa::types::{
            Dimensions, VideoCodecId, VideoDecoderConfig, VideoOutputMode,
        };

        let host = WebCodecsHost::new();
        let candidates = [
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::H264 {
                        profile: None,
                        level: None,
                    },
                    resolution: Some(Dimensions::new(1280, 720)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(true),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                true,
            ),
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::Hevc,
                    resolution: Some(Dimensions::new(1920, 1080)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(true),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                true,
            ),
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::Hevc,
                    resolution: Some(Dimensions::new(1920, 1080)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(false),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                false,
            ),
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::Vp8,
                    resolution: Some(Dimensions::new(640, 480)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(true),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                true,
            ),
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::Vp9,
                    resolution: Some(Dimensions::new(1280, 720)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(true),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                true,
            ),
            (
                VideoDecoderConfig {
                    codec: VideoCodecId::Av1,
                    resolution: Some(Dimensions::new(1280, 720)),
                    description: None,
                    description_format: None,
                    hardware_acceleration: Some(true),
                    output_mode: VideoOutputMode::Cpu,
                    color: None,
                    latency_optimized: None,
                },
                true,
            ),
        ];
        let mut any_hw = false;
        for (cfg, is_hw) in &candidates {
            if host.is_video_decoder_supported(cfg).await.unwrap_or(false) {
                if *is_hw {
                    any_hw = true;
                }
                // Keep probing to collect more info; HEVC HW may fail but SW works.
            }
        }
        any_hw
    }

    /// Reports whether the most recent WASM export used hardware acceleration
    #[wasm_bindgen(js_name = wasExportHardwareAccelerated)]
    pub fn was_export_hardware_accelerated() -> bool {
        !miniter_media_native::was_hardware_fallback()
    }

    #[wasm_bindgen]
    pub struct WasmExportSession {
        inner: RefCell<Option<miniter_media_native::wasm_export::WasmExportChunker>>,
        result: RefCell<Option<miniter_media_native::wasm_export::WasmExportArtifact>>,
        project_json: String,
        output_path: String,
        hw_fallback_tried: std::cell::Cell<bool>,
    }

    #[wasm_bindgen]
    impl WasmExportSession {
        #[wasm_bindgen(constructor)]
        pub fn new(
            project_json: String,
            output_path: String,
        ) -> Result<WasmExportSession, JsValue> {
            EXPORT_CANCELLED.store(false, Ordering::SeqCst);
            EXPORT_PROGRESS.store(0, Ordering::SeqCst);

            let project = Project::from_json(&project_json)
                .map_err(|e| JsValue::from_str(&format!("Parse error: {e}")))?;

            let files_map: HashMap<String, Vec<u8>> = REGISTERED_FILES
                .lock()
                .map_err(|_| JsValue::from_str("Lock poisoned"))?
                .iter()
                .map(|(path, file)| (path.clone(), file.bytes.clone()))
                .collect();

            let chunker = miniter_media_native::wasm_export::WasmExportChunker::new(
                &project,
                &output_path,
                files_map,
            )
            .map_err(|e| JsValue::from_str(&format!("Export init failed: {e}")))?;

            Ok(WasmExportSession {
                inner: RefCell::new(Some(chunker)),
                result: RefCell::new(None),
                project_json,
                output_path,
                hw_fallback_tried: std::cell::Cell::new(false),
            })
        }

        /// Process one batch of frames. Returns JSON:
        /// `{"ok":true,"done":false,"progress":50000}` or
        /// `{"ok":true,"done":true,"payload":{"ok":true,"bytesBase64":"...","fileName":"...","mimeType":"..."}}` or
        /// `{"ok":false,"error":"..."}`
        #[wasm_bindgen(js_name = processChunk)]
        pub async fn process_chunk(&self) -> JsValue {
            yield_to_js().await;

            // Check cancellation set by cancel() (avoids reentrant &mut self)
            if EXPORT_CANCELLED.load(Ordering::SeqCst) {
                *self.inner.borrow_mut() = None;
                return Self::json_string(&serde_json::json!({
                    "ok": false,
                    "error": "Export cancelled",
                }));
            }

            // This must happen after yield_to_js() so the error callback has a chance to fire.
            if !self.hw_fallback_tried.get() {
                let needs_fallback = {
                    let inner = self.inner.borrow();
                    inner
                        .as_ref()
                        .is_some_and(|c| c.check_hw_encoder_error().is_err())
                };
                if needs_fallback {
                    self.hw_fallback_tried.set(true);
                    log::warn!("HW encoder async init failed, falling back to SW");
                    miniter_media_native::HARDWARE_FALLBACK_OCCURRED
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    *self.inner.borrow_mut() = None;
                    // Directly modify project JSON to disable HW
                    let sw_project_json =
                        match serde_json::from_str::<serde_json::Value>(&self.project_json)
                            .and_then(|mut v| {
                                if let Some(profile) = v.get_mut("export_profile")
                                    && let Some(hw) = profile.get_mut("hardware_acceleration")
                                {
                                    *hw = serde_json::Value::Bool(false);
                                }
                                serde_json::to_string(&v)
                            }) {
                            Ok(json) => json,
                            Err(e) => {
                                return Self::json_string(&serde_json::json!({
                                    "ok": false,
                                    "error": format!("Failed to modify project JSON: {e}"),
                                }));
                            }
                        };
                    let project = match Project::from_json(&sw_project_json) {
                        Ok(p) => p,
                        Err(e) => {
                            return Self::json_string(&serde_json::json!({
                                "ok": false,
                                "error": format!("Parse error: {e}"),
                            }));
                        }
                    };
                    let files_map: HashMap<String, Vec<u8>> = match REGISTERED_FILES.lock() {
                        Ok(files) => files
                            .iter()
                            .map(|(path, file)| (path.clone(), file.bytes.clone()))
                            .collect(),
                        Err(_) => {
                            return Self::json_string(&serde_json::json!({
                                "ok": false,
                                "error": "Lock poisoned",
                            }));
                        }
                    };
                    match miniter_media_native::wasm_export::WasmExportChunker::new(
                        &project,
                        &self.output_path,
                        files_map,
                    ) {
                        Ok(chunker) => {
                            *self.inner.borrow_mut() = Some(chunker);
                        }
                        Err(e) => {
                            return Self::json_string(&serde_json::json!({
                                "ok": false,
                                "error": format!("SW export init failed: {e}"),
                            }));
                        }
                    }
                }
            }

            // Return cached result if already finished
            if let Some(ref art) = *self.result.borrow() {
                let payload = WasmExportPayload {
                    ok: true,
                    bytes_base64: base64::engine::general_purpose::STANDARD.encode(&art.bytes),
                    file_name: art.file_name.clone(),
                    mime_type: art.mime_type.clone(),
                };
                return Self::json_string(&serde_json::json!({
                    "ok": true,
                    "done": true,
                    "progress": 100_000,
                    "hardwareFallback": miniter_media_native::was_hardware_fallback(),
                    "payload": payload,
                }));
            }

            // Process 1 frame
            let mut inner = self.inner.borrow_mut();
            let Some(ref mut chunker) = *inner else {
                return Self::json_string(&serde_json::json!({
                    "ok": false,
                    "error": "No active export session",
                }));
            };

            match chunker.process_chunk(1) {
                Ok(Some(progress)) => {
                    EXPORT_PROGRESS.store(progress, Ordering::SeqCst);
                    Self::json_string(&serde_json::json!({
                        "ok": true,
                        "done": false,
                        "progress": progress,
                        "hardwareFallback": miniter_media_native::was_hardware_fallback(),
                    }))
                }
                Ok(None) => {
                    // Await the encoder flush completion so all buffered frames
                    // arrive in the output channel before finish() drains them.
                    #[cfg(target_arch = "wasm32")]
                    {
                        let flush_promise = inner.as_mut().and_then(|c| c.take_flush_promise());
                        if let Some(p) = flush_promise {
                            let _ = wasm_bindgen_futures::JsFuture::from(p).await;
                        }
                    }
                    let chunker = inner.take().unwrap_throw();
                    drop(inner);
                    // Yield once more for output callbacks to fire.
                    yield_to_js().await;
                    EXPORT_PROGRESS.store(100_000, Ordering::SeqCst);
                    match chunker.finish() {
                        Ok(artifact) => {
                            let payload = WasmExportPayload {
                                ok: true,
                                bytes_base64: base64::engine::general_purpose::STANDARD
                                    .encode(&artifact.bytes),
                                file_name: artifact.file_name.clone(),
                                mime_type: artifact.mime_type.clone(),
                            };
                            let json = Self::json_string(&serde_json::json!({
                                "ok": true,
                                "done": true,
                                "progress": 100_000,
                                "hardwareFallback": miniter_media_native::was_hardware_fallback(),
                                "payload": payload,
                            }));
                            *self.result.borrow_mut() = Some(artifact);
                            json
                        }
                        Err(e) => Self::json_string(&serde_json::json!({
                            "ok": false,
                            "error": e,
                        })),
                    }
                }
                Err(e) => Self::json_string(&serde_json::json!({
                    "ok": false,
                    "error": e,
                })),
            }
        }

        fn json_string(value: &serde_json::Value) -> JsValue {
            serde_json::to_string(value)
                .map(|s| JsValue::from_str(&s))
                .unwrap_or_else(|_| {
                    JsValue::from_str(r#"{"ok":false,"error":"JSON serialization failed"}"#)
                })
        }

        pub fn cancel(&self) {
            EXPORT_CANCELLED.store(true, Ordering::SeqCst);
        }

        #[wasm_bindgen(js_name = getProgress)]
        pub fn progress(&self) -> u32 {
            if self.result.borrow().is_some() {
                100_000
            } else if let Some(ref chunker) = *self.inner.borrow() {
                chunker.progress()
            } else {
                0
            }
        }

        #[wasm_bindgen(js_name = isDone)]
        pub fn is_done(&self) -> bool {
            self.result.borrow().is_some()
                || self.inner.borrow().as_ref().is_none_or(|c| c.is_done())
        }
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MiniterError {
    #[error("Parse error: {detail}")]
    Parse { detail: String },

    #[error("Serialization error: {detail}")]
    Serialize { detail: String },

    #[error("Apply error: {detail}")]
    Apply { detail: String },

    #[error("Media error: {detail}")]
    Media { detail: String },

    #[error("[{code}] {detail}")]
    Coded { code: String, detail: String },

    #[error("Export cancelled")]
    Cancelled,

    #[error("Lock poisoned")]
    LockPoisoned,
}

impl MiniterError {
    /// Attach a stable [`miniter_audio::loudness::ErrorCode`] so Kotlin can
    /// show a short code plus telemetry without parsing prose. Keeps the
    /// original detail string untouched.
    pub fn with_code(code: miniter_audio::loudness::ErrorCode, detail: impl Into<String>) -> Self {
        Self::Coded {
            code: code.code().to_string(),
            detail: detail.into(),
        }
    }

    /// Map a decoder failure to the closest stable code without parsing
    /// display strings: typed variants map directly, and only the untyped
    /// `Other` fallback uses the old substring ladder.
    pub fn from_decode_error(e: miniter_media_native::decoder::DecodeError) -> Self {
        use miniter_audio::loudness::ErrorCode as Code;
        use miniter_media_native::decoder::DecodeError as D;
        let msg = e.to_string();
        let code = match &e {
            D::NoVideoStream => Code::NoDecodableStream,
            D::UnsupportedCodec => Code::UnsupportedCodec,
            D::DecoderNotAvailable(_) => Code::UnsupportedCodec,
            D::Other(_) | D::Videoson(_) | D::Demux(_) | D::Io(_) => {
                let lower = msg.to_lowercase();
                if lower.contains("no video stream")
                    || lower.contains("no audio track")
                    || lower.contains("no decodable")
                {
                    Code::NoDecodableStream
                } else if lower.contains("unsupported")
                    || lower.contains("no decoder")
                    || lower.contains("not yet available")
                {
                    Code::UnsupportedCodec
                } else if lower.contains("truncat")
                    || lower.contains("corrupt")
                    || lower.contains("invalid data")
                {
                    Code::CorruptMedia
                } else if lower.contains("io:")
                    || lower.contains("permission")
                    || lower.contains("no such file")
                {
                    Code::SourceUnreadable
                } else {
                    Code::EncodeFailed
                }
            }
        };
        Self::with_code(code, msg)
    }

    /// Map a native export failure to the closest stable code.
    /// Heuristic on purpose: the string match is a fallback ladder, and the
    /// raw message is always preserved in `detail`.
    /// Native only: `miniter_media_native::export` is not compiled on WASM.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_export_error(e: &miniter_media_native::export::ExportError) -> Self {
        use miniter_audio::loudness::ErrorCode as Code;
        use miniter_media_native::export::ExportError as E;
        let msg = e.to_string();
        let lower = msg.to_lowercase();
        let code = if matches!(e, E::Cancelled) {
            return Self::Cancelled;
        } else if lower.contains("no video stream")
            || lower.contains("no audio track")
            || lower.contains("no decodable")
        {
            Code::NoDecodableStream
        } else if lower.contains("unsupported")
            || lower.contains("no decoder")
            || lower.contains("not yet available")
        {
            Code::UnsupportedCodec
        } else if lower.contains("truncat")
            || lower.contains("corrupt")
            || lower.contains("invalid data")
        {
            Code::CorruptMedia
        } else if lower.contains("font") {
            Code::FontLoadFailed
        } else if lower.contains("io:")
            || lower.contains("permission")
            || lower.contains("no such file")
        {
            Code::SourceUnreadable
        } else {
            Code::EncodeFailed
        };
        Self::with_code(code, msg)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native_ffi::*;
