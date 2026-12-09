use crate::decoders::DecodeError;
use crate::demux::{DecodeBackendError, VideoDecoderBackend};
use crate::frame::{ColorInfo, ColorRange, RgbaFrame};
use std::collections::VecDeque;
use videoson::{
    CodecType, NalFormat, Packet as VideoPacket, PixelFormat, VideoCodecParams, VideoDecoder,
    VideoDecoderOptions, VideoOutputFormat,
};

pub struct VideosonBackend {
    inner: Box<dyn VideoDecoder>,
    queued: VecDeque<RgbaFrame>,
    eos_sent: bool,
    backend_name: &'static str,
    allowed_fourccs: Vec<u32>,
    /// Colour parsed from the container's parameter sets, used when the
    /// bitstream's own report is absent.
    fallback_color: Option<ColorInfo>,
    /// Buffer of recent PTS values used to derive frame duration from the
    /// minimum positive delta between sorted PTS values (display order).
    pts_buffer: Vec<i64>,
    /// Used to derive the true frame_duration_us for POC-based PTS correction.
    min_pts_delta_us: i64,
    /// Number of non-zero PTS values seen.  Once >= 2 the minimum delta
    /// gives a reliable frame duration and POC correction is activated.
    non_zero_pts_seen: u64,
    /// Cached duration derived from min_pts_delta_us.
    frame_duration_us: u64,
    skip_before_pts_us: i64,
    skipped_predecessor: Option<videoson::VideoFrame>,
}

impl VideosonBackend {
    fn new_impl(
        decoder: Box<dyn VideoDecoder>,
        backend_name: &'static str,
        allowed_fourccs: Vec<u32>,
    ) -> Self {
        Self {
            inner: decoder,
            queued: VecDeque::new(),
            eos_sent: false,
            backend_name,
            allowed_fourccs,
            fallback_color: None,
            pts_buffer: Vec::new(),
            min_pts_delta_us: i64::MAX,
            non_zero_pts_seen: 0,
            frame_duration_us: 0,
            skip_before_pts_us: i64::MIN,
            skipped_predecessor: None,
        }
    }

    #[cfg(feature = "videoson")]
    pub fn new_h264(width: u32, height: u32) -> Result<Self, DecodeError> {
        let params = VideoCodecParams {
            codec: CodecType::H264,
            coded_width: width,
            coded_height: height,
            extradata: Vec::new(),
            nal_format: Some(NalFormat::AnnexB),
        };
        let opts = VideoDecoderOptions {
            output_format: VideoOutputFormat::Nv12,
            ..Default::default()
        };
        let decoder = videoson::codec_h264::H264Decoder::try_new(&params, &opts)
            .map_err(|e| DecodeError::Videoson(format!("{:?}", e)))?;
        Ok(Self::new_impl(
            Box::new(decoder),
            "videoson (H.264)",
            vec![crate::decoders::H264_FOURCC],
        ))
    }

    #[cfg(any(feature = "videoson", feature = "videoson-h265"))]
    pub fn new_h265(width: u32, height: u32) -> Result<Self, DecodeError> {
        let params = VideoCodecParams {
            codec: CodecType::H265,
            coded_width: width,
            coded_height: height,
            extradata: Vec::new(),
            nal_format: Some(NalFormat::AnnexB),
        };
        let opts = VideoDecoderOptions {
            output_format: VideoOutputFormat::Nv12,
            ..Default::default()
        };
        let decoder = videoson::codec_h265::H265Decoder::try_new(&params, &opts)
            .map_err(|e| DecodeError::Videoson(format!("{:?}", e)))?;
        Ok(Self::new_impl(
            Box::new(decoder),
            "videoson (H.265)",
            vec![crate::decoders::H265_FOURCC],
        ))
    }

    #[cfg(any(feature = "videoson", feature = "videoson-vp8"))]
    pub fn new_vp8(width: u32, height: u32) -> Result<Self, DecodeError> {
        let params = VideoCodecParams {
            codec: CodecType::VP8,
            coded_width: width,
            coded_height: height,
            extradata: Vec::new(),
            nal_format: None,
        };
        let opts = VideoDecoderOptions {
            output_format: VideoOutputFormat::Nv12,
            ..Default::default()
        };
        let decoder = videoson::codec_vp8::Vp8Decoder::try_new(&params, &opts)
            .map_err(|e| DecodeError::Videoson(format!("{:?}", e)))?;
        Ok(Self::new_impl(
            Box::new(decoder),
            "videoson (VP8)",
            vec![crate::decoders::VP8_FOURCC],
        ))
    }

    #[cfg(any(feature = "videoson", feature = "videoson-vp9"))]
    pub fn new_vp9(width: u32, height: u32) -> Result<Self, DecodeError> {
        let params = VideoCodecParams {
            codec: CodecType::VP9,
            coded_width: width,
            coded_height: height,
            extradata: Vec::new(),
            nal_format: None,
        };
        let opts = VideoDecoderOptions {
            output_format: VideoOutputFormat::Nv12,
            ..Default::default()
        };
        let decoder = videoson::codec_vp9::Vp9Decoder::try_new(&params, &opts)
            .map_err(|e| DecodeError::Videoson(format!("{:?}", e)))?;
        Ok(Self::new_impl(
            Box::new(decoder),
            "videoson (VP9)",
            vec![crate::decoders::VP9_FOURCC],
        ))
    }

    #[cfg(feature = "av1")]
    pub fn new_av1(width: u32, height: u32) -> Result<Self, DecodeError> {
        let params = VideoCodecParams {
            codec: CodecType::AV1,
            coded_width: width,
            coded_height: height,
            extradata: Vec::new(),
            nal_format: None,
        };
        let opts = VideoDecoderOptions {
            output_format: VideoOutputFormat::Nv12,
            ..Default::default()
        };
        let decoder = videoson::codec_rav1d::Rav1dSafeDecoder::try_new(&params, &opts)
            .map_err(|e| DecodeError::Videoson(format!("{:?}", e)))?;
        Ok(Self::new_impl(
            Box::new(decoder),
            "videoson (AV1)",
            vec![crate::decoders::AV1_FOURCC, crate::decoders::AV1_IVF_FOURCC],
        ))
    }

    /// The software decoder does not see the container's codec description, so
    /// the caller supplies the colour parsed from it.
    pub fn set_fallback_color(&mut self, color: Option<ColorInfo>) {
        self.fallback_color = color;
    }

    fn drain_ready_frames(&mut self, fallback_pts_us: i64) -> Result<(), DecodeBackendError> {
        while let Some(frame) = self
            .inner
            .receive_frame()
            .map_err(|e| DecodeBackendError::Other(format!("videoson recv: {:?}", e)))?
        {
            if frame.pts.is_some_and(|p| p / 1000 < self.skip_before_pts_us) {
                self.skipped_predecessor = Some(frame);
                continue;
            }
            if let Some(prev) = self.skipped_predecessor.take() {
                let converted = self.convert_frame(&prev, fallback_pts_us)?;
                self.queued.push_back(converted);
            }
            let converted = self.convert_frame(&frame, fallback_pts_us)?;
            self.queued.push_back(converted);
        }
        Ok(())
    }

    fn convert_frame(
        &self,
        frame: &videoson::VideoFrame,
        fallback_pts_us: i64,
    ) -> Result<RgbaFrame, DecodeBackendError> {
            let (w, h) = (frame.width as usize, frame.height as usize);

            let color_info = map_videoson_color(&frame.color_info, h as u32, self.fallback_color);

            let rgba = match frame.pixfmt {
                PixelFormat::Nv12 => {
                    let y = match &frame.plane_data[0].data {
                        videoson::PlaneData::U8(v) => v.as_slice(),
                        _ => {
                            return Err(DecodeBackendError::Other(
                                "videoson: unsupported bit depth".into(),
                            ));
                        }
                    };
                    let uv = match &frame.plane_data[1].data {
                        videoson::PlaneData::U8(v) => v.as_slice(),
                        _ => {
                            return Err(DecodeBackendError::Other(
                                "videoson: unsupported bit depth".into(),
                            ));
                        }
                    };
                    let y_stride = frame.plane_data[0].stride;
                    let uv_stride = frame.plane_data[1].stride;
                    diag_trace(
                        self.backend_name,
                        "Nv12",
                        w,
                        h,
                        &format!(
                            "ystride={y_stride} ylen={} uvstride={uv_stride} uvlen={} yrows[0]={:x} yrows[100]={:x} yrows[200]={:x} yrows[539]={:x} yrows[1079]={:x}",
                            y.len(),
                            uv.len(),
                            diag_row_hash(y, y_stride, 0, w),
                            diag_row_hash(y, y_stride, 100, w),
                            diag_row_hash(y, y_stride, 200, w),
                            diag_row_hash(y, y_stride, 539, w),
                            diag_row_hash(y, y_stride, 1079, w),
                        ),
                        frame.pts.map(|p| p / 1000).unwrap_or(fallback_pts_us),
                    );
                    crate::yuv::nv12_to_rgba_separate(y, uv, w, h, y_stride, uv_stride, color_info)
                }
                PixelFormat::Yuv420 | PixelFormat::Yuv422 | PixelFormat::Yuv444 => {
                    let shift = frame.bit_depth.saturating_sub(8);
                    let (cw, ch) = match frame.pixfmt {
                        PixelFormat::Yuv422 => (w.div_ceil(2), h),
                        PixelFormat::Yuv444 => (w, h),
                        _ => (w.div_ceil(2), h.div_ceil(2)),
                    };
                    let y_data = plane_u8(&frame.plane_data[0], w, h, shift);
                    let u_data = frame
                        .plane_data
                        .get(1)
                        .map(|p| plane_u8(p, cw, ch, shift))
                        .unwrap_or_default();
                    let v_data = frame
                        .plane_data
                        .get(2)
                        .map(|p| plane_u8(p, cw, ch, shift))
                        .unwrap_or_default();
                    diag_trace(
                        self.backend_name,
                        match frame.pixfmt {
                            PixelFormat::Yuv422 => "Yuv422",
                            PixelFormat::Yuv444 => "Yuv444",
                            _ => "Yuv420",
                        },
                        w,
                        h,
                        &format!(
                            "depth={} ylen={} ulen={} vlen={} yrows[0]={:x} yrows[100]={:x} yrows[200]={:x} yrows[539]={:x} yrows[1079]={:x}",
                            frame.bit_depth,
                            y_data.len(),
                            u_data.len(),
                            v_data.len(),
                            diag_row_hash(&y_data, w, 0, w),
                            diag_row_hash(&y_data, w, 100, w),
                            diag_row_hash(&y_data, w, 200, w),
                            diag_row_hash(&y_data, w, 539, w),
                            diag_row_hash(&y_data, w, 1079, w),
                        ),
                        frame.pts.map(|p| p / 1000).unwrap_or(fallback_pts_us),
                    );
                    match frame.pixfmt {
                        PixelFormat::Yuv422 => crate::yuv::yuv422_to_rgba(
                            &y_data, &u_data, &v_data, w, h, w, cw, cw, color_info,
                        ),
                        PixelFormat::Yuv444 => crate::yuv::yuv444_to_rgba(
                            &y_data, &u_data, &v_data, w, h, w, cw, cw, color_info,
                        ),
                        _ => crate::yuv::yuv420_to_rgba(
                            &y_data, &u_data, &v_data, w, h, w, cw, cw, color_info,
                        ),
                    }
                }
                PixelFormat::Gray => {
                    let y_data = match &frame.plane_data[0].data {
                        videoson::PlaneData::U8(v) => v.as_slice(),
                        _ => {
                            return Err(DecodeBackendError::Other(
                                "videoson: unsupported bit depth".into(),
                            ));
                        }
                    };
                    let y_stride = frame.plane_data[0].stride;
                    let mut rgba = vec![0u8; w * h * 4];
                    for row in 0..h {
                        for col in 0..w {
                            let v = y_data[row * y_stride + col];
                            let base = (row * w + col) * 4;
                            rgba[base] = v;
                            rgba[base + 1] = v;
                            rgba[base + 2] = v;
                            rgba[base + 3] = 255;
                        }
                    }
                    rgba
                }
                _ => {
                    return Err(DecodeBackendError::Other("unsupported pixel format".into()));
                }
            };

            let pts_from_frame = frame.pts.map(|p| p / 1000).unwrap_or(fallback_pts_us);

            Ok(RgbaFrame {
                width: w as u32,
                height: h as u32,
                data: rgba,
                pts_us: if frame.pts.is_some() {
                    pts_from_frame
                } else {
                    fallback_pts_us
                },
                color_info,
            })
    }
}

/// FNV-1a hash of one plane row (diagnostic: detects stale rows across frames).
fn diag_row_hash(data: &[u8], stride: usize, row: usize, width: usize) -> u64 {
    let start = row.saturating_mul(stride);
    if start >= data.len() {
        return u64::MAX;
    }
    let end = start.saturating_add(width).min(data.len());
    let mut h: u64 = 0xcbf29ce484222325;
    for b in &data[start..end] {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

static DIAG_N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Emit a one-line plane-integrity trace for SW-decoded frames (throttled).
/// Temporary diagnostic for the AV1 top-band investigation.
fn diag_trace(name: &str, fmt: &str, w: usize, h: usize, extra: &str, pts: i64) {
    use std::sync::atomic::Ordering;
    let n = DIAG_N.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n.is_multiple_of(50) {
        log::warn!("SWDEC n={n} {name} {fmt} {w}x{h} {extra} pts={pts}");
    }
}

/// Plane samples normalized to tightly packed 8-bit; above-8-bit sources are
/// shifted down by their stream's depth.
fn plane_u8(plane: &videoson::VideoPlane, width: usize, height: usize, shift: u8) -> Vec<u8> {
    let mut out = vec![0u8; width * height];
    for row in 0..height {
        let src = row * plane.stride;
        let dst = row * width;
        match &plane.data {
            videoson::PlaneData::U8(s) => {
                for col in 0..width {
                    out[dst + col] = s.get(src + col).copied().unwrap_or(0);
                }
            }
            videoson::PlaneData::U16(s) => {
                for col in 0..width {
                    out[dst + col] = (s.get(src + col).copied().unwrap_or(0) >> shift) as u8;
                }
            }
        }
    }
    out
}

fn map_videoson_color(
    reported: &videoson::ColorInfo,
    height: u32,
    fallback: Option<ColorInfo>,
) -> ColorInfo {
    if !reported.signalled {
        return fallback.unwrap_or_else(|| ColorInfo::infer(height));
    }
    let mut info = ColorInfo::infer(height);
    info.range = if reported.full_range {
        ColorRange::Full
    } else {
        ColorRange::Limited
    };
    info.matrix = ColorInfo::matrix_from_cicp(reported.matrix).unwrap_or(info.matrix);
    info
}

impl VideoDecoderBackend for VideosonBackend {
    fn name(&self) -> &'static str {
        self.backend_name
    }

    fn is_supported(&self, fourcc: u32) -> bool {
        self.allowed_fourccs.contains(&fourcc)
    }

    fn decode_frame(
        &mut self,
        data: &[u8],
        pts_us: i64,
        is_sync: bool,
    ) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        // We use minimum delta rather because µs-precision PTS values
        // have truncation noise (e.g. 33333.333 becomes 33333)
        if pts_us > 0 {
            self.pts_buffer.push(pts_us);
            self.non_zero_pts_seen += 1;
        }
        if self.non_zero_pts_seen >= 2 && self.pts_buffer.len() >= 2 {
            let mut sorted = self.pts_buffer.clone();
            sorted.sort_unstable();
            let mut min_delta = i64::MAX;
            for pair in sorted.windows(2) {
                let d = pair[1] - pair[0];
                if d > 0 && d < min_delta {
                    min_delta = d;
                }
            }
            if min_delta >= 1000 && min_delta < self.min_pts_delta_us {
                self.min_pts_delta_us = min_delta;
                let new_fd = min_delta as u64;
                if new_fd != self.frame_duration_us {
                    self.frame_duration_us = new_fd;
                    self.inner.set_frame_duration_micros(new_fd);
                }
            }
        }

        let packet = VideoPacket {
            track_id: 0,
            pts: Some(pts_us * 1000),
            dts: None,
            duration: None,
            is_sync,
            data: data.to_vec(),
        };
        self.inner
            .send_packet(&packet)
            .map_err(|e| DecodeBackendError::Other(format!("videoson send: {:?}", e)))?;

        self.drain_ready_frames(pts_us)?;
        Ok(self.queued.pop_front())
    }

    fn finish(&mut self) -> Result<Option<RgbaFrame>, DecodeBackendError> {
        if !self.eos_sent {
            self.inner
                .send_eos()
                .map_err(|e| DecodeBackendError::Other(format!("videoson eos: {:?}", e)))?;
            self.eos_sent = true;
        }
        self.drain_ready_frames(0)?;
        if self.queued.is_empty()
            && let Some(prev) = self.skipped_predecessor.take()
        {
            let converted = self.convert_frame(&prev, 0)?;
            self.queued.push_back(converted);
        }
        Ok(self.queued.pop_front())
    }

    fn set_skip_before_pts_us(&mut self, pts_us: i64) {
        self.skip_before_pts_us = pts_us;
    }

    fn reset(&mut self) {
        let _ = self.inner.reset();
        self.skipped_predecessor = None;
        self.skip_before_pts_us = i64::MIN;
        self.queued.clear();
        self.eos_sent = false;
        self.pts_buffer.clear();
        self.min_pts_delta_us = i64::MAX;
        self.non_zero_pts_seen = 0;
        self.frame_duration_us = 0;
    }
}
