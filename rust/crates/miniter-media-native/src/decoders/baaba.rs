use std::collections::VecDeque;
use web_time::Duration;

use crate::decoders::DecodeError;
use crate::demux::{DecodeBackendError, VideoDecoderBackend};
use crate::frame::{ColorInfo, ColorRange, MatrixCoeffs, RgbaFrame};

use baabaabaabaabababbababbaa::VideoDecoderInput as _;
#[cfg(not(target_arch = "wasm32"))]
use baabaabaabaabababbababbaa::VideoDecoderOutput as _;
use baabaabaabaabababbababbaa::{
    Dimensions, EncodedVideoPacket, PixelFormat, VideoColorInfo, VideoDecoderConfig,
    VideoDescriptionFormat, VideoFrame as BaabaFrame, VideoOutputMode, VideoPlanes,
};
use bytes::Bytes;

#[cfg(target_os = "linux")]
use baabaabaabaabababbababbaa::platform::linux::{
    CrosCodecsHost as PlatformHost, CrosVideoDecoderInput as PlatformVideoDecoderInput,
    CrosVideoDecoderOutput as PlatformVideoDecoderOutput,
};

#[cfg(target_os = "android")]
use baabaabaabaabababbababbaa::platform::android::{
    AndroidVideoDecoderInput as PlatformVideoDecoderInput,
    AndroidVideoDecoderOutput as PlatformVideoDecoderOutput, MediaCodecHost as PlatformHost,
};

#[cfg(target_arch = "wasm32")]
use baabaabaabaabababbababbaa::platform::wasm::{
    WasmVideoDecoderInput as PlatformVideoDecoderInput,
    WasmVideoDecoderOutput as PlatformVideoDecoderOutput, WebCodecsHost as PlatformHost,
};

#[cfg(target_os = "macos")]
use baabaabaabaabababbababbaa::platform::apple::{
    AppleVideoDecoderInput as PlatformVideoDecoderInput,
    AppleVideoDecoderOutput as PlatformVideoDecoderOutput, VideoToolboxHost as PlatformHost,
};

#[cfg(target_os = "windows")]
use baabaabaabaabababbababbaa::platform::windows::{
    MediaFoundationHost as PlatformHost, WindowsVideoDecoderInput as PlatformVideoDecoderInput,
    WindowsVideoDecoderOutput as PlatformVideoDecoderOutput,
};

#[cfg(not(target_arch = "wasm32"))]
use tokio::runtime::Runtime;

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local;

#[cfg(target_arch = "wasm32")]
struct PendingFrame {
    data: Vec<u8>,
    width: u32,
    height: u32,
    format: PixelFormat,
    pts_us: i64,
}

/// Cap on packets fed to the decoder but not yet returned as frames
/// (queued in the codec + waiting in `frame_buffer`). The baaba Android
/// input channel is unbounded and its decode thread races ahead of the
/// caller; without this cap it converts hundreds of full frames ahead of
/// consumption (gigabytes of RGBA retained in `frame_buffer` on long
/// files). Fed packets stay compressed in `pending` instead.
const MAX_INFLIGHT: u32 = 8;
const MAX_PENDING_BYTES: usize = 64 << 20;

pub struct BaabaBackend {
    input: PlatformVideoDecoderInput,
    output: PlatformVideoDecoderOutput,
    pending: VecDeque<EncodedVideoPacket>,
    pending_bytes: usize,
    #[cfg(not(target_arch = "wasm32"))]
    rt: Runtime,
    allowed_fourccs: Vec<u32>,
    frame_buffer: VecDeque<RgbaFrame>,
    flushed: bool,
    reorder_depth: usize,
    skip_before_pts_us: i64,
    #[cfg(not(target_arch = "wasm32"))]
    skipped_predecessor: Option<BaabaFrame>,
    #[cfg(target_arch = "wasm32")]
    skipped_predecessor: Option<PendingFrame>,
    /// VP9 carries its colour in the stream, not in a container description
    /// the hardware decoder is handed, so it is read from the first keyframe.
    inband_vp9: bool,
    sniffed_color: Option<ColorInfo>,
    #[cfg(target_arch = "wasm32")]
    copy_rx: tokio::sync::mpsc::UnboundedReceiver<PendingFrame>,
    #[cfg(target_arch = "wasm32")]
    copy_tx: tokio::sync::mpsc::UnboundedSender<PendingFrame>,
}

impl BaabaBackend {
    pub fn new(
        width: u32,
        height: u32,
        mime: &str,
        description: &[u8],
        hardware_acceleration: bool,
    ) -> Result<Self, DecodeError> {
        // WebCodecs contract:
        //   - description present → expects AVC format (length-prefixed NALUs + avcC/hvcC blob)
        //   - description absent  → expects Annex-B (start codes, SPS/PPS in-band on keyframes)
        // The demux always converts to Annex-B and prepends SPS/PPS to the first keyframe,
        // so on WASM we must set description=None to match the Annex-B data being sent.
        // `description` from the demuxer is always Annex-B config NALs (see
        // symphonia_demux parse_avcc/parse_hvcc), never the raw avcC/hvcC
        // record: declare it as such so backends convert instead of guessing.
        let (description, description_format) = if cfg!(target_arch = "wasm32") {
            (None, None)
        } else if description.is_empty() {
            (None, None)
        } else {
            (
                Some(Bytes::copy_from_slice(description)),
                Some(VideoDescriptionFormat::AnnexB),
            )
        };

        // Hardware decoders report no colour of their own, so read the CICP
        // codes out of the parameter sets here and hand them down. WASM gets
        // `description = None` above, so there is nothing to parse and the
        // height heuristic applies as before.
        let color = description
            .as_deref()
            .and_then(|d| super::stream_color(mime, d))
            .map(|c| VideoColorInfo {
                primaries: c.primaries,
                transfer: c.transfer,
                matrix: c.matrix,
                full_range: c.full_range,
                signalled: true,
            });

        let config = VideoDecoderConfig {
            codec: mime.into(),
            resolution: Some(Dimensions::new(width, height)),
            description,
            description_format,
            hardware_acceleration: Some(hardware_acceleration),
            output_mode: VideoOutputMode::Cpu,
            color,
            latency_optimized: None,
        };
        let host = PlatformHost::new();
        let (input, output) = host
            .create_video_decoder(config)
            .map_err(|e| DecodeError::Other(format!("BaabaError: {:?}", e)))?;

        #[cfg(not(target_arch = "wasm32"))]
        let rt = Runtime::new().map_err(|e| DecodeError::Other(format!("tokio: {e}")))?;

        #[cfg(target_arch = "wasm32")]
        let (copy_tx, copy_rx) = tokio::sync::mpsc::unbounded_channel();

        // On WASM, WebCodecs handles internal reordering; we don't need to buffer.
        // On native, HEVC may need a deeper buffer for B-frame reordering.
        let reorder_depth = if cfg!(target_arch = "wasm32") {
            1
        } else if mime.contains("hevc") || mime.contains("hev1") || mime.contains("265") {
            16
        } else {
            1
        };

        Ok(Self {
            input,
            output,
            pending: VecDeque::new(),
            pending_bytes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            rt,
            allowed_fourccs: Vec::new(),
            frame_buffer: VecDeque::new(),
            flushed: false,
            reorder_depth,
            skip_before_pts_us: i64::MIN,
            skipped_predecessor: None,
            inband_vp9: mime == "video/vp9",
            sniffed_color: None,
            #[cfg(target_arch = "wasm32")]
            copy_rx,
            #[cfg(target_arch = "wasm32")]
            copy_tx,
        })
    }

    fn drain_available(&mut self) -> Result<(), DecodeBackendError> {
        #[cfg(not(target_arch = "wasm32"))]
        loop {
            match self.output.try_frame() {
                Ok(Some(frame)) => {
                    let ts_us = frame.timestamp.as_micros().min(i64::MAX as u128) as i64;
                    if ts_us >= self.skip_before_pts_us {
                        if let Some(prev) = self.skipped_predecessor.take() {
                            self.frame_buffer
                                .push_back(convert_baaba_frame(prev, self.sniffed_color)?);
                        }
                        self.frame_buffer
                            .push_back(convert_baaba_frame(frame, self.sniffed_color)?);
                    } else {
                        self.skipped_predecessor = Some(frame);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    return Err(DecodeBackendError::Other(format!("baaba try_frame: {e}")));
                }
            }
        }

        #[cfg(target_arch = "wasm32")]
        drain_raw_frames(
            &mut self.output,
            &self.copy_tx,
            &mut self.copy_rx,
            &mut self.frame_buffer,
            self.sniffed_color,
            self.skip_before_pts_us,
            &mut self.skipped_predecessor,
        )?;

        Ok(())
    }

    fn flush_skipped_predecessor(&mut self) -> Result<(), DecodeBackendError> {
        if self.frame_buffer.is_empty()
            && let Some(prev) = self.skipped_predecessor.take()
        {
            #[cfg(not(target_arch = "wasm32"))]
            self.frame_buffer
                .push_back(convert_baaba_frame(prev, self.sniffed_color)?);
            #[cfg(target_arch = "wasm32")]
            if let Some(converted) = convert_pending_frame(prev, self.sniffed_color)? {
                self.frame_buffer.push_back(converted);
            }
        }
        Ok(())
    }

    fn feed_pending(&mut self) -> Result<(), DecodeBackendError> {
        while self.input.queue_size() + (self.frame_buffer.len() as u32) < MAX_INFLIGHT {
            let Some(front) = self.pending.front() else {
                break;
            };
            let packet = EncodedVideoPacket {
                payload: front.payload.clone(),
                timestamp: front.timestamp,
                keyframe: front.keyframe,
            };
            match self.input.decode(packet) {
                Ok(()) => {
                    let fed = self.pending.pop_front().expect("front checked above");
                    self.pending_bytes = self.pending_bytes.saturating_sub(fed.payload.len());
                }
                Err(baabaabaabaabababbababbaa::Error::WouldBlock) => {
                    // Upstream queue bound reached: retry this packet on the
                    // next call instead of failing it into SW fallback.
                    break;
                }
                Err(e) => {
                    return Err(DecodeBackendError::Other(format!("baaba decode: {e}")));
                }
            }
        }
        Ok(())
    }

    fn pop_frame(&mut self) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        self.drain_available()?;

        if self.frame_buffer.len() >= self.reorder_depth || self.flushed {
            Ok(self.frame_buffer.pop_front())
        } else {
            Ok(None)
        }
    }
}

/// VP9 signals colour in every keyframe's uncompressed header (ITU-T H.273
/// codes once mapped as ffmpeg maps them) and the hardware decoder reports
/// none of it.
fn sniff_vp9_color(data: &[u8]) -> Option<ColorInfo> {
    use nuxodecs::codec::vp9::parser::{ColorRange as Vp9Range, ColorSpace as Vp9Space, Parser};
    let mut parser = Parser::default();
    let frame = parser.parse_frame(data, 0, data.len()).ok()?;
    let header = frame.header;
    let matrix = match header.color_space {
        Vp9Space::Bt601 => 5,     // BT.470BG
        Vp9Space::Bt709 => 1,     // BT.709
        Vp9Space::Smpte170 => 6,  // SMPTE 170M
        Vp9Space::Smpte240 => 7,  // SMPTE 240M
        Vp9Space::Bt2020 => 9,    // BT.2020 non-constant luminance
        Vp9Space::CsSrgb => 0,    // identity (R'G'B')
        Vp9Space::Unknown | Vp9Space::Reserved2 => return None,
    };
    let mut info = ColorInfo::infer(header.height);
    if let Some(mapped) = ColorInfo::matrix_from_cicp(matrix) {
        info.matrix = mapped;
    }
    info.range = match header.color_range {
        Vp9Range::FullSwing => ColorRange::Full,
        Vp9Range::StudioSwing => ColorRange::Limited,
    };
    Some(info)
}

/// ITU-T H.273 matrix_coeffs code to the enum used by the YUV→RGB path.
///
/// §E.3.1 leaves an absent or unrecognised code unspecified; the height
/// heuristic in [`ColorInfo::infer`] covers that case, so unknown codes land
/// there too rather than being silently treated as BT.601.
fn map_matrix(matrix: u8, height: u32) -> MatrixCoeffs {
    ColorInfo::matrix_from_cicp(matrix).unwrap_or_else(|| ColorInfo::infer(height).matrix)
}

fn convert_baaba_frame(
    frame: BaabaFrame,
    fallback: Option<ColorInfo>,
) -> Result<RgbaFrame, DecodeBackendError> {
    let pts_us = frame.timestamp.as_micros().min(i64::MAX as u128) as i64;
    let w = frame.dimensions.width as usize;
    let h = frame.dimensions.height as usize;
    let color_info = match frame.color {
        Some(reported) => {
            let mut info = ColorInfo::infer(frame.dimensions.height);
            info.matrix = map_matrix(reported.matrix, frame.dimensions.height);
            info.range = if reported.full_range {
                ColorRange::Full
            } else {
                ColorRange::Limited
            };
            info
        }
        None => fallback.unwrap_or_else(|| ColorInfo::infer(frame.dimensions.height)),
    };

    match frame.planes {
        VideoPlanes::Cpu(data) => match frame.format {
            PixelFormat::Yuv420p => {
                let luma = w * h;
                let cw = w.div_ceil(2);
                let ch = h.div_ceil(2);
                let chroma = cw * ch;
                if data.len() >= luma + 2 * chroma {
                    let (y, rest) = data.split_at(luma);
                    let (u, v) = rest.split_at(chroma);
                    let rgba = crate::yuv::yuv420_to_rgba(y, u, v, w, h, w, cw, cw, color_info);
                    Ok(RgbaFrame {
                        width: frame.dimensions.width,
                        height: frame.dimensions.height,
                        data: rgba,
                        pts_us,
                        color_info,
                    })
                } else {
                    Err(DecodeBackendError::Other(
                        "Invalid Yuv420p plane data".into(),
                    ))
                }
            }
            PixelFormat::Nv12 => {
                let expected = w * h + w * h.div_ceil(2);
                if data.len() < expected {
                    return Err(DecodeBackendError::Other(format!(
                        "NV12 plane data too small: got {} expected {}",
                        data.len(),
                        expected
                    )));
                }
                let rgba = crate::yuv::nv12_to_rgba(&data, w, h, color_info);
                Ok(RgbaFrame {
                    width: frame.dimensions.width,
                    height: frame.dimensions.height,
                    data: rgba,
                    pts_us,
                    color_info,
                })
            }
            PixelFormat::Rgba8 => {
                let expected = w * h * 4;
                if data.len() < expected {
                    return Err(DecodeBackendError::Other(format!(
                        "Rgba8 data too small: got {} expected {}",
                        data.len(),
                        expected
                    )));
                }
                Ok(RgbaFrame {
                    width: frame.dimensions.width,
                    height: frame.dimensions.height,
                    data: data[..expected].to_vec(),
                    pts_us,
                    color_info,
                })
            }
            PixelFormat::Bgra8 => {
                let expected = w * h * 4;
                if data.len() < expected {
                    return Err(DecodeBackendError::Other(format!(
                        "Bgra8 data too small: got {} expected {}",
                        data.len(),
                        expected
                    )));
                }
                let mut rgba = Vec::with_capacity(expected);
                for bgra in data[..expected].as_chunks::<4>().0 {
                    rgba.push(bgra[2]); // R
                    rgba.push(bgra[1]); // G
                    rgba.push(bgra[0]); // B
                    rgba.push(bgra[3]); // A
                }
                Ok(RgbaFrame {
                    width: frame.dimensions.width,
                    height: frame.dimensions.height,
                    data: rgba,
                    pts_us,
                    color_info,
                })
            }
            _ => Err(DecodeBackendError::Other(format!(
                "Unsupported pixel format: {:?}",
                frame.format
            ))),
        },
        VideoPlanes::Hardware(_) => Err(DecodeBackendError::Other(
            "Hardware frames not supported".into(),
        )),
    }
}

#[cfg(target_arch = "wasm32")]
fn wc_pixel_format_to_baaba(fmt: web_sys::VideoPixelFormat) -> PixelFormat {
    use web_sys::VideoPixelFormat;
    match fmt {
        VideoPixelFormat::I420 | VideoPixelFormat::I420a => PixelFormat::Yuv420p,
        VideoPixelFormat::Nv12 => PixelFormat::Nv12,
        VideoPixelFormat::Rgba | VideoPixelFormat::Rgbx => PixelFormat::Rgba8,
        VideoPixelFormat::Bgra | VideoPixelFormat::Bgrx => PixelFormat::Bgra8,
        _ => {
            log::warn!(
                "unhandled WebCodecs pixel format {:?}, defaulting to Nv12",
                fmt
            );
            PixelFormat::Nv12
        }
    }
}

/// Collect raw frames from the WebCodecs output channel, schedule async
/// copy-to-CPU via `spawn_local`, and check for previously completed copies.
#[cfg(target_arch = "wasm32")]
fn drain_raw_frames(
    output: &mut PlatformVideoDecoderOutput,
    copy_tx: &tokio::sync::mpsc::UnboundedSender<PendingFrame>,
    copy_rx: &mut tokio::sync::mpsc::UnboundedReceiver<PendingFrame>,
    frame_buffer: &mut VecDeque<RgbaFrame>,
    color: Option<ColorInfo>,
    skip_before_pts_us: i64,
    predecessor: &mut Option<PendingFrame>,
) -> Result<(), DecodeBackendError> {
    while let Some(raw_frame) = output
        .try_frame_raw()
        .map_err(|e| DecodeBackendError::Other(format!("baaba try_frame_raw: {e}")))?
    {
        let (width, height) = raw_frame
            .visible_rect()
            .map(|r| (r.width() as u32, r.height() as u32))
            .unwrap_or_else(|| (raw_frame.display_width(), raw_frame.display_height()));
        let width = width.max(1);
        let height = height.max(1);
        let ts = raw_frame.timestamp();
        let fmt = raw_frame
            .format()
            .map(wc_pixel_format_to_baaba)
            .unwrap_or_else(|| {
                log::warn!("drain_raw_frames: frame format() returned None, defaulting to Nv12");
                PixelFormat::Nv12
            });
        let pts_us = ts.as_micros().min(i64::MAX as u128) as i64;

        let tx = copy_tx.clone();
        spawn_local(async move {
            match raw_frame.copy_to_cpu().await {
                Ok(data) => {
                    let _ = tx.send(PendingFrame {
                        data,
                        width,
                        height,
                        format: fmt,
                        pts_us,
                    });
                }
                Err(e) => {
                    log::error!("copy_to_cpu failed: {e:?}");
                }
            }
        });
    }

    while let Ok(pending) = copy_rx.try_recv() {
        if pending.pts_us < skip_before_pts_us {
            *predecessor = Some(pending);
            continue;
        }
        if let Some(prev) = predecessor.take()
            && let Some(converted) = convert_pending_frame(prev, color)?
        {
            frame_buffer.push_back(converted);
        }
        if let Some(converted) = convert_pending_frame(pending, color)? {
            frame_buffer.push_back(converted);
        }
    }

    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn convert_pending_frame(
    pending: PendingFrame,
    color: Option<ColorInfo>,
) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        let expected_size = match pending.format {
            PixelFormat::Yuv420p | PixelFormat::Nv12 => {
                (pending.width as usize) * (pending.height as usize)
                    + (pending.width as usize) * ((pending.height as usize + 1) / 2)
            }
            PixelFormat::Rgba8 | PixelFormat::Bgra8 => {
                (pending.width * pending.height * 4) as usize
            }
            _ => pending.data.len(),
        };
        if pending.data.len() < expected_size {
            log::warn!(
                "copy_rx: size mismatch for {}x{} fmt={:?}: got {} expected at least {}",
                pending.width,
                pending.height,
                pending.format,
                pending.data.len(),
                expected_size,
            );
            return Ok(None);
        }
        let mut data = pending.data;
        data.truncate(expected_size);
        let baaba_frame = BaabaFrame {
            dimensions: Dimensions::new(pending.width, pending.height),
            format: pending.format,
            timestamp: Duration::from_micros(pending.pts_us as u64),
            color: None,
            planes: VideoPlanes::Cpu(data),
        };
        Ok(Some(convert_baaba_frame(baaba_frame, color)?))
}

impl VideoDecoderBackend for BaabaBackend {
    fn name(&self) -> &'static str {
        "baaba (HW)"
    }

    fn is_supported(&self, fourcc: u32) -> bool {
        if self.allowed_fourccs.is_empty() {
            true
        } else {
            self.allowed_fourccs.contains(&fourcc)
        }
    }

    fn decode_frame(
        &mut self,
        data: &[u8],
        pts_us: i64,
        is_sync: bool,
    ) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        let pts_clamped = pts_us.max(0) as u64;

        if self.inband_vp9 && self.sniffed_color.is_none() && is_sync {
            self.sniffed_color = sniff_vp9_color(data);
        }

        let packet = EncodedVideoPacket {
            payload: data.to_vec().into(),
            timestamp: Duration::from_micros(pts_clamped),
            keyframe: is_sync,
        };
        self.pending_bytes += packet.payload.len();
        if self.pending_bytes > MAX_PENDING_BYTES {
            return Err(DecodeBackendError::Other(
                "baaba pending queue full".to_string(),
            ));
        }
        self.pending.push_back(packet);
        self.feed_pending()?;

        self.pop_frame()
    }

    fn finish(&mut self) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        while !self.pending.is_empty() {
            self.feed_pending()?;
            if self.pending.is_empty() {
                break;
            }
            let before = self.frame_buffer.len();
            self.drain_available()?;
            if self.frame_buffer.len() == before {
                break;
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.drain_available()?;
            self.flush_skipped_predecessor()?;
            return Ok(self.frame_buffer.pop_front());
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.flushed && self.pending.is_empty() {
                self.flush_skipped_predecessor()?;
                return Ok(self.frame_buffer.pop_front());
            }
            self.flushed = true;
            self.rt
                .block_on(self.input.flush())
                .map_err(|e| DecodeBackendError::Other(format!("baaba flush error: {e:?}")))?;
            self.drain_available()?;
            self.flush_skipped_predecessor()?;
            Ok(self.frame_buffer.pop_front())
        }
    }

    fn set_skip_before_pts_us(&mut self, pts_us: i64) {
        self.skip_before_pts_us = pts_us;
    }

    fn reset(&mut self) {
        self.skip_before_pts_us = i64::MIN;
        self.skipped_predecessor = None;
        self.frame_buffer.clear();
        self.pending.clear();
        self.pending_bytes = 0;
        self.flushed = false;

        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Err(e) = self.rt.block_on(self.input.flush()) {
                log::warn!("BaabaBackend::reset flush error: {e:?}");
            }
            loop {
                match self.output.try_frame() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(e) => {
                        log::warn!("BaabaBackend::reset drain error: {e}");
                        break;
                    }
                }
            }
        }

        #[cfg(target_arch = "wasm32")]
        {
            while self
                .output
                .try_frame_raw()
                .map(|f| f.is_some())
                .unwrap_or(false)
            {}
            while self.copy_rx.try_recv().is_ok() {}
        }
    }
}
